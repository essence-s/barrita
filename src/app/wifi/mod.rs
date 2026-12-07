//! Página de WiFi del control center.
//!
//! Un hilo de estado lee NetworkManager (señales de `/org/freedesktop/
//! NetworkManager` + relectura periódica) y publica un `WifiSnapshot`; las
//! acciones (conectar, desconectar, apagar la radio, reescanear) van por
//! `mpsc` a un hilo de comandos: `ActivateConnection` puede tardar segundos y
//! nunca se hace D-Bus bloqueante en un callback de la UI.
//!
//! El editor de contraseña pide foco de teclado al surface (`grab_focus`):
//! una layer surface arranca con `KeyboardInteractivity::None` y sin eso el
//! `TextInput` no recibe ni una tecla.

use crate::services::publisher::Publisher;
use crate::services::wifi::{self, WifiNetwork, WifiSnapshot};
use dbus::blocking::Connection;
use slint::ComponentHandle;
use slint::Model;
use slint_layer_shell::wayland_adapter::WinHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const RECONNECT_DELAY: Duration = Duration::from_secs(10);
/// Relectura en reposo (cubre reinicios de NM sin señales).
const RESYNC_INTERVAL: Duration = Duration::from_secs(30);
/// Un escaneo emite `AccessPointAdded`/`PropertiesChanged` en ráfagas: se
/// relee como mucho dos veces por segundo.
const MIN_READ_GAP: Duration = Duration::from_millis(500);
const ERROR_VISIBLE: Duration = Duration::from_secs(4);

enum Action {
    Connect { ssid: String, password: String },
    Disconnect,
    SetEnabled(bool),
    Rescan,
}

/// Canal de acciones + acceso al estado del editor de contraseña.
#[derive(Clone)]
pub struct WifiHandle {
    tx: mpsc::Sender<Action>,
    ctrl: slint::Weak<crate::StatusBarWindow>,
}

impl WifiHandle {
    /// La caché de APs de NM puede estar fría (solo la red activa): al abrir
    /// la página se pide un escaneo en vez de esperar al automático.
    pub fn page_opened(&self) {
        let _ = self.tx.send(Action::Rescan);
    }

    /// Al volver al dashboard: el editor no puede quedar abierto con la
    /// contraseña escrita (y el panel deja de pedir el teclado aparte).
    pub fn cancel_editor(&self) {
        clear_editor(&self.ctrl);
    }
}

thread_local! {
    /// Solo se crea y se toca desde el hilo de UI (`VecModel` no es Send).
    static NETWORK_MODEL: RefCell<Option<Rc<slint::VecModel<crate::WifiNetwork>>>> =
        const { RefCell::new(None) };
    static ERROR_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

pub struct WifiController;

impl WifiController {
    pub fn connect(ctrl: slint::Weak<crate::StatusBarWindow>, handle: WinHandle) -> WifiHandle {
        let (tx, rx) = mpsc::channel();
        let wifi_handle = WifiHandle {
            tx: tx.clone(),
            ctrl: ctrl.clone(),
        };

        let Some(window) = ctrl.upgrade() else {
            return wifi_handle;
        };
        let adapter = window.global::<crate::WifiAdapter>();

        // --- Acciones: van al hilo de comandos ---
        let tx_connect = tx.clone();
        adapter.on_connect(move |ssid: slint::SharedString| {
            let _ = tx_connect.send(Action::Connect {
                ssid: ssid.to_string(),
                password: String::new(),
            });
        });

        let tx_disconnect = tx.clone();
        adapter.on_disconnect(move || {
            let _ = tx_disconnect.send(Action::Disconnect);
        });

        let tx_enabled = tx.clone();
        adapter.on_set_enabled(move |on: bool| {
            let _ = tx_enabled.send(Action::SetEnabled(on));
        });

        let tx_rescan = tx.clone();
        adapter.on_rescan(move || {
            let _ = tx_rescan.send(Action::Rescan);
        });

        // --- Editor de contraseña: estado de UI + foco, sin D-Bus ---
        let ctrl_editor = ctrl.clone();
        let handle_editor = handle.clone();
        adapter.on_open_editor(move |ssid: slint::SharedString| {
            if let Some(window) = ctrl_editor.upgrade() {
                let adapter = window.global::<crate::WifiAdapter>();
                adapter.set_editor_ssid(ssid);
                adapter.set_password("".into());
                adapter.set_error("".into());
            }
            handle_editor.grab_focus();
        });

        let ctrl_submit = ctrl.clone();
        let handle_submit = handle.clone();
        let tx_submit = tx.clone();
        adapter.on_submit_password(move || {
            let Some(window) = ctrl_submit.upgrade() else {
                return;
            };
            let adapter = window.global::<crate::WifiAdapter>();
            let ssid = adapter.get_editor_ssid().to_string();
            let password = adapter.get_password().to_string();
            if ssid.is_empty() {
                return;
            }
            adapter.set_editor_ssid("".into());
            adapter.set_password("".into());
            handle_submit.remove_focus();
            let _ = tx_submit.send(Action::Connect { ssid, password });
        });

        let ctrl_cancel = ctrl.clone();
        let handle_cancel = handle.clone();
        adapter.on_cancel_editor(move || {
            clear_editor(&ctrl_cancel);
            handle_cancel.remove_focus();
        });

        let ctrl_close = ctrl.clone();
        adapter.on_close(move || {
            if let Some(window) = ctrl_close.upgrade() {
                window
                    .global::<crate::ControlCenterAdapter>()
                    .invoke_close_picker();
            }
        });

        // --- Estado: publisher con el `apply` en el hilo de UI ---
        let publisher = {
            let ctrl = ctrl.clone();
            Publisher::new(move |snapshot: WifiSnapshot| apply(&ctrl, &snapshot))
        };
        thread::spawn(move || state_loop(publisher));
        thread::spawn(move || action_loop(rx, ctrl));

        wifi_handle
    }
}

fn clear_editor(ctrl: &slint::Weak<crate::StatusBarWindow>) {
    if let Some(window) = ctrl.upgrade() {
        let adapter = window.global::<crate::WifiAdapter>();
        adapter.set_editor_ssid("".into());
        adapter.set_password("".into());
    }
}

fn apply(ctrl: &slint::Weak<crate::StatusBarWindow>, snapshot: &WifiSnapshot) {
    let Some(window) = ctrl.upgrade() else {
        return;
    };
    let adapter = window.global::<crate::WifiAdapter>();
    adapter.set_available(snapshot.available);
    adapter.set_enabled(snapshot.enabled);
    adapter.set_ssid(snapshot.ssid.as_str().into());
    if let Some(model) = apply_rows(&snapshot.networks) {
        adapter.set_networks(model);
    }
}

/// Diff contra el modelo vivo: con los SSID en el mismo orden solo se
/// reescriben las filas que cambiaron (no se pierde el scroll).
fn apply_rows(rows: &[WifiNetwork]) -> Option<slint::ModelRc<crate::WifiNetwork>> {
    let current: Vec<crate::WifiNetwork> = rows.iter().map(to_slint).collect();

    NETWORK_MODEL.with(|cell| {
        let mut slot = cell.borrow_mut();
        let model = slot
            .get_or_insert_with(|| Rc::new(slint::VecModel::from(Vec::new())))
            .clone();

        let count = model.row_count();
        if count == current.len()
            && current
                .iter()
                .enumerate()
                .all(|(i, row)| model.row_data(i).is_some_and(|d| d.ssid == row.ssid))
        {
            let mut changed = false;
            for (i, row) in current.into_iter().enumerate() {
                if !model.row_data(i).is_some_and(|d| same_row(&d, &row)) {
                    model.set_row_data(i, row);
                    changed = true;
                }
            }
            return changed.then(|| model.into());
        }

        let changed = count != 0 || !rows.is_empty();
        model.set_vec(current);
        changed.then(|| model.into())
    })
}

fn same_row(a: &crate::WifiNetwork, b: &crate::WifiNetwork) -> bool {
    a.ssid == b.ssid
        && a.signal == b.signal
        && a.secured == b.secured
        && a.saved == b.saved
        && a.active == b.active
}

fn to_slint(row: &WifiNetwork) -> crate::WifiNetwork {
    crate::WifiNetwork {
        ssid: row.ssid.as_str().into(),
        signal: row.signal,
        secured: row.secured,
        saved: row.saved,
        active: row.active,
    }
}

fn state_loop(publisher: Publisher<WifiSnapshot>) {
    loop {
        let conn = match Connection::new_system() {
            Ok(c) => c,
            Err(e) => {
                log::warn!("[wifi] cannot connect to D-Bus system bus: {e} — retry in 10s");
                thread::sleep(RECONNECT_DELAY);
                continue;
            }
        };

        // Cualquier señal de NetworkManager sirve: al despertar se relee el
        // snapshot entero y se compara. NameOwnerChanged cubre el reinicio
        // del servicio (sus señales dejan de llegar).
        let rules = [
            "type='signal',sender='org.freedesktop.NetworkManager'",
            "type='signal',sender='org.freedesktop.DBus',\
             interface='org.freedesktop.DBus',member='NameOwnerChanged'",
        ];
        let mut rules_ok = true;
        for rule in rules {
            if let Err(e) = conn.add_match_no_cb(rule) {
                log::error!("[wifi] failed to add D-Bus match rule: {e} — retry in 10s");
                rules_ok = false;
                break;
            }
        }
        if !rules_ok {
            thread::sleep(RECONNECT_DELAY);
            continue;
        }

        let mut last = wifi::read(&conn);
        log::info!(
            "[wifi] initial — available={} enabled={} ssid={:?} networks={} saved={}",
            last.available,
            last.enabled,
            last.ssid,
            last.networks.len(),
            last.networks.iter().filter(|n| n.saved).count()
        );
        publisher.publish(last.clone());

        let mut last_read = Instant::now();
        loop {
            match conn.channel().read_write(Some(RESYNC_INTERVAL)) {
                Ok(_) => {}
                Err(_) => {
                    log::warn!("[wifi] D-Bus disconnected — reconnecting");
                    break;
                }
            }

            while conn.channel().pop_message().is_some() {}

            let elapsed = last_read.elapsed();
            if elapsed < MIN_READ_GAP {
                thread::sleep(MIN_READ_GAP - elapsed);
            }
            last_read = Instant::now();

            let current = wifi::read(&conn);
            if current != last {
                if current.enabled != last.enabled {
                    log::info!(
                        "[wifi] radio {}",
                        if current.enabled {
                            "encendida"
                        } else {
                            "apagada"
                        }
                    );
                } else if current.ssid != last.ssid {
                    log::info!("[wifi] red activa {:?} → {:?}", last.ssid, current.ssid);
                } else if current.networks.len() != last.networks.len() {
                    log::info!("[wifi] {} redes", current.networks.len());
                } else {
                    log::debug!("[wifi] state updated");
                }
                last = current;
                publisher.publish(last.clone());
            }
        }

        thread::sleep(RECONNECT_DELAY);
    }
}

fn action_loop(rx: mpsc::Receiver<Action>, ctrl: slint::Weak<crate::StatusBarWindow>) {
    let mut conn: Option<Connection> = None;

    while let Ok(action) = rx.recv() {
        if conn.is_none() {
            match Connection::new_system() {
                Ok(c) => conn = Some(c),
                Err(e) => {
                    log::warn!("[wifi] actions: cannot connect to D-Bus: {e}");
                    set_error(&ctrl, "Sin conexión con NetworkManager");
                    continue;
                }
            }
        }
        let Some(c) = conn.as_ref() else { continue };

        match action {
            Action::Connect { ssid, password } => {
                set_error(&ctrl, "");
                set_busy(&ctrl, &ssid);
                match wifi::connect(c, &ssid, &password) {
                    Ok(()) => log::info!("[wifi] conectado a {ssid}"),
                    Err(message) => {
                        log::warn!("[wifi] connect {ssid}: {message}");
                        set_error(&ctrl, &message);
                    }
                }
                set_busy(&ctrl, "");
            }
            Action::Disconnect => {
                set_error(&ctrl, "");
                let Some(device) = wifi::wifi_device(c) else {
                    continue;
                };
                let active = wifi::read(c).ssid;
                set_busy(&ctrl, &active);
                if let Err(message) = wifi::disconnect(c, &device) {
                    log::warn!("[wifi] disconnect: {message}");
                    set_error(&ctrl, &message);
                }
                set_busy(&ctrl, "");
            }
            Action::SetEnabled(on) => {
                set_error(&ctrl, "");
                if let Err(message) = wifi::set_enabled(c, on) {
                    log::warn!("[wifi] enabled={on}: {message}");
                    set_error(&ctrl, &message);
                }
            }
            Action::Rescan => {
                if let Some(device) = wifi::wifi_device(c) {
                    log::debug!("[wifi] rescan requested");
                    wifi::rescan(c, &device);
                }
            }
        }
    }
}

fn set_busy(ctrl: &slint::Weak<crate::StatusBarWindow>, ssid: &str) {
    let ctrl = ctrl.clone();
    let ssid = ssid.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = ctrl.upgrade() {
            window
                .global::<crate::WifiAdapter>()
                .set_busy(ssid.as_str().into());
        }
    });
}

fn set_error(ctrl: &slint::Weak<crate::StatusBarWindow>, message: &str) {
    let ctrl = ctrl.clone();
    let message = message.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(window) = ctrl.upgrade() else { return };
        window
            .global::<crate::WifiAdapter>()
            .set_error(message.as_str().into());

        if message.is_empty() {
            return;
        }
        // Un solo timer vivo: cada error nuevo reinicia la cuenta atrás.
        ERROR_TIMER.with(|slot| {
            let mut slot = slot.borrow_mut();
            let timer = slint::Timer::default();
            let weak = window.as_weak();
            timer.start(slint::TimerMode::SingleShot, ERROR_VISIBLE, move || {
                if let Some(window) = weak.upgrade() {
                    window.global::<crate::WifiAdapter>().set_error("".into());
                }
            });
            *slot = Some(timer);
        });
    });
}
