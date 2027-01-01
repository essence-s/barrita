//! Icono de la barra y página de dispositivos del control center.
//!
//! Un hilo de estado mantiene la única conexión D-Bus de lectura (señales de
//! `/org/bluez` + relectura de `GetManagedObjects`) y publica un snapshot a
//! las dos ventanas. Las acciones (conectar, encender, buscar) van por `mpsc`
//! a un hilo de comandos: nunca se hace D-Bus bloqueante en un callback de la
//! UI, y el hilo de estado no se queda esperando una orden.

use crate::services::bluetooth::{self, DeviceRow, Snapshot};
use crate::services::publisher::Publisher;
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::arg::AppendAll;
use slint::ComponentHandle;
use slint::Model;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const RECONNECT_DELAY: Duration = Duration::from_secs(10);
/// Relectura periódica en reposo (cubre reinicios de bluetoothd sin señales).
const RESYNC_INTERVAL: Duration = Duration::from_secs(30);
/// Mientras descubre, los beacons despiertan el canal sin parar: se relee
/// como mucho una vez por segundo.
const SCAN_POLL: Duration = Duration::from_secs(1);
/// Suelo entre dos lecturas seguidas aunque lleguen ráfagas de señales.
const MIN_READ_GAP: Duration = Duration::from_millis(200);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const PAIR_TIMEOUT: Duration = Duration::from_secs(40);
const ERROR_VISIBLE: Duration = Duration::from_secs(4);
const AGENT_PATH: &str = "/org/barrita/agent";
const AGENT_IFACE: &str = "org.bluez.Agent1";
const AGENT_MANAGER_IFACE: &str = "org.bluez.AgentManager1";

#[derive(Debug)]
pub enum Action {
    Connect(String),
    Disconnect(String),
    SetScan(bool),
    SetPower(bool),
}

/// Enviador de acciones al hilo de comandos.
#[derive(Clone)]
pub struct BluetoothHandle {
    tx: mpsc::Sender<Action>,
}

impl BluetoothHandle {
    pub fn set_scan(&self, on: bool) {
        let _ = self.tx.send(Action::SetScan(on));
    }
}

thread_local! {
    /// Se crea y se toca solo desde el hilo de UI (los `VecModel` no son Send).
    static DEVICE_MODEL: RefCell<Option<Rc<slint::VecModel<crate::BluetoothDevice>>>> =
        const { RefCell::new(None) };
    static ERROR_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

pub struct BluetoothController;

impl BluetoothController {
    pub fn connect(
        window: &crate::StatusBarWindow,
        ctrl: slint::Weak<crate::StatusBarWindow>,
    ) -> BluetoothHandle {
        let adapter = window.global::<crate::BluetoothAdapter>();
        adapter.on_bluetooth_clicked(|| {
            log::info!("[bluetooth] clicked");
        });

        let (tx, rx) = mpsc::channel();
        let adapter_path = Arc::new(Mutex::new(None::<String>));

        // Los callbacks de la página los dispara el panel: se registran en la
        // instancia de esa ventana, no en la de la barra.
        if let Some(ctrl) = ctrl.upgrade() {
            let devices = ctrl.global::<crate::BluetoothDevicesAdapter>();

            let tx_connect = tx.clone();
            devices.on_connect(move |path: slint::SharedString| {
                let _ = tx_connect.send(Action::Connect(path.to_string()));
            });

            let tx_disconnect = tx.clone();
            devices.on_disconnect(move |path: slint::SharedString| {
                let _ = tx_disconnect.send(Action::Disconnect(path.to_string()));
            });

            let tx_scan = tx.clone();
            devices.on_set_scan(move |on: bool| {
                let _ = tx_scan.send(Action::SetScan(on));
            });

            let tx_power = tx.clone();
            devices.on_set_power(move |on: bool| {
                let _ = tx_power.send(Action::SetPower(on));
            });

            let weak = ctrl.as_weak();
            devices.on_close(move || {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<crate::ControlCenterAdapter>()
                        .invoke_close_picker();
                }
            });
        }

        let publisher = {
            let bar = window.as_weak();
            let ctrl = ctrl.clone();
            Publisher::new(move |snapshot: Snapshot| apply(&bar, &ctrl, &snapshot))
        };
        let state_path = adapter_path.clone();
        thread::spawn(move || state_loop(publisher, state_path));

        thread::spawn(move || action_loop(rx, ctrl, adapter_path));

        BluetoothHandle { tx }
    }
}

fn state_loop(publisher: Publisher<Snapshot>, adapter_path: Arc<Mutex<Option<String>>>) {
    loop {
        let conn = match Connection::new_system() {
            Ok(c) => c,
            Err(e) => {
                log::warn!("[bluetooth] cannot connect to D-Bus system bus: {e} — retry in 10s");
                thread::sleep(RECONNECT_DELAY);
                continue;
            }
        };

        // Cualquier cambio en /org/bluez sirve de señal: al despertar se relee
        // el snapshot entero y se compara. NameOwnerChanged cubre el arranque
        // o reinicio de bluetoothd (sus señales dejan de llegar).
        let rules = [
            "type='signal',sender='org.bluez',path_namespace='/org/bluez'",
            "type='signal',sender='org.freedesktop.DBus',\
             interface='org.freedesktop.DBus',member='NameOwnerChanged'",
        ];
        let mut rules_ok = true;
        for rule in rules {
            if let Err(e) = conn.add_match_no_cb(rule) {
                log::error!("[bluetooth] failed to add D-Bus match rule: {e} — retry in 10s");
                rules_ok = false;
                break;
            }
        }
        if !rules_ok {
            thread::sleep(RECONNECT_DELAY);
            continue;
        }

        let mut last = bluetooth::read(&conn);
        remember(&last, &adapter_path);
        log::info!(
            "[bluetooth] initial — available={} powered={} connected={} devices={}",
            last.state.available,
            last.state.powered,
            last.state.connected,
            last.devices.len()
        );
        publisher.publish(last.clone());

        let mut last_read = Instant::now();
        loop {
            let timeout = if last.state.discovering {
                SCAN_POLL
            } else {
                RESYNC_INTERVAL
            };
            match conn.channel().read_write(Some(timeout)) {
                Ok(_) => {}
                Err(_) => {
                    log::warn!("[bluetooth] D-Bus disconnected — reconnecting");
                    break;
                }
            }

            while conn.channel().pop_message().is_some() {}

            // El descubrimiento emite ráfagas (RSSI por beacon): no tiene
            // sentido releer más de una vez cada MIN_READ_GAP.
            let elapsed = last_read.elapsed();
            if elapsed < MIN_READ_GAP {
                thread::sleep(MIN_READ_GAP - elapsed);
            }
            last_read = Instant::now();

            let current = bluetooth::read(&conn);
            if current != last {
                log_transitions(&last, &current);
                remember(&current, &adapter_path);
                last = current;
                publisher.publish(last.clone());
            }
        }

        thread::sleep(RECONNECT_DELAY);
    }
}

fn remember(snapshot: &Snapshot, adapter_path: &Arc<Mutex<Option<String>>>) {
    if let Ok(mut guard) = adapter_path.lock() {
        *guard = snapshot.state.adapter.clone();
    }
}

fn log_transitions(last: &Snapshot, current: &Snapshot) {
    if current.state.powered != last.state.powered {
        log::info!(
            "[bluetooth] {}",
            if current.state.powered {
                "adapter powered on"
            } else {
                "adapter powered off"
            }
        );
    }
    if current.state.connected != last.state.connected {
        log::info!(
            "[bluetooth] {}",
            if current.state.connected {
                "device connected"
            } else {
                "no device connected"
            }
        );
    }
    if current.state.discovering != last.state.discovering {
        log::info!(
            "[bluetooth] discovery {}",
            if current.state.discovering {
                "started"
            } else {
                "stopped"
            }
        );
    }
    if current.devices.len() != last.devices.len() {
        log::info!("[bluetooth] {} devices", current.devices.len());
    }
}

fn apply(
    bar: &slint::Weak<crate::StatusBarWindow>,
    ctrl: &slint::Weak<crate::StatusBarWindow>,
    snapshot: &Snapshot,
) {
    // `BluetoothAdapter` es por-window: la barra dibuja el icono y la página
    // del control center lee su propia instancia.
    if let Some(window) = bar.upgrade() {
        let adapter = window.global::<crate::BluetoothAdapter>();
        adapter.set_available(snapshot.state.available);
        adapter.set_powered(snapshot.state.powered);
        adapter.set_connected(snapshot.state.connected);
    }

    let Some(window) = ctrl.upgrade() else {
        return;
    };

    let adapter = window.global::<crate::BluetoothAdapter>();
    adapter.set_available(snapshot.state.available);
    adapter.set_powered(snapshot.state.powered);
    adapter.set_connected(snapshot.state.connected);

    let devices = window.global::<crate::BluetoothDevicesAdapter>();
    devices.set_scanning(snapshot.state.discovering);
    if let Some(model) = apply_rows(&snapshot.devices) {
        devices.set_devices(model);
    }
}

/// Diff contra el modelo vivo: si los paths siguen iguales solo se reescriben
/// las filas que cambiaron (no se pierde el scroll ni se repinta la lista).
fn apply_rows(rows: &[DeviceRow]) -> Option<slint::ModelRc<crate::BluetoothDevice>> {
    let current: Vec<crate::BluetoothDevice> = rows.iter().map(to_slint).collect();

    DEVICE_MODEL.with(|cell| {
        let mut slot = cell.borrow_mut();
        let model = slot
            .get_or_insert_with(|| Rc::new(slint::VecModel::from(Vec::new())))
            .clone();

        let count = model.row_count();
        if count == current.len()
            && current
                .iter()
                .enumerate()
                .all(|(i, row)| model.row_data(i).is_some_and(|d| d.path == row.path))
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

fn same_row(a: &crate::BluetoothDevice, b: &crate::BluetoothDevice) -> bool {
    a.path == b.path
        && a.name == b.name
        && a.icon == b.icon
        && a.connected == b.connected
        && a.paired == b.paired
        && a.battery == b.battery
}

fn to_slint(row: &DeviceRow) -> crate::BluetoothDevice {
    crate::BluetoothDevice {
        path: row.path.as_str().into(),
        name: row.name.as_str().into(),
        icon: row.icon.as_str().into(),
        connected: row.connected,
        paired: row.paired,
        battery: row.battery,
    }
}

fn action_loop(
    rx: mpsc::Receiver<Action>,
    ctrl: slint::Weak<crate::StatusBarWindow>,
    adapter_path: Arc<Mutex<Option<String>>>,
) {
    let mut conn: Option<Connection> = None;

    while let Ok(action) = rx.recv() {
        if conn.is_none() {
            match Connection::new_system() {
                Ok(c) => {
                    register_agent(&c);
                    conn = Some(c);
                }
                Err(e) => {
                    log::warn!("[bluetooth] actions: cannot connect to D-Bus: {e}");
                    set_error(&ctrl, "Sin conexión con BlueZ");
                    continue;
                }
            }
        }
        let Some(c) = conn.as_ref() else { continue };

        let Some(adapter) = wait_adapter(&adapter_path) else {
            log::debug!("[bluetooth] no adapter for {action:?}");
            continue;
        };

        match action {
            Action::SetPower(on) => {
                let proxy = c.with_proxy(bluetooth::BLUEZ_SERVICE, adapter.as_str(), bluetooth::DBUS_TIMEOUT);
                if let Err(e) = proxy.set(bluetooth::ADAPTER_IFACE, "Powered", on) {
                    log::warn!("[bluetooth] set Powered={on}: {e}");
                    set_error(&ctrl, "No se pudo cambiar el estado");
                } else if on {
                    // Encender el adaptador lo deja con Pairable=false: sin
                    // eso el kernel no guarda la clave de los emparejamientos.
                    ensure_pairable(c, adapter.as_str());
                }
            }
            Action::SetScan(on) => {
                // El snapshot puede ir un paso por detrás del click: pedir
                // StopDiscovery sin descubrimiento activo da error, se ignora.
                let proxy =
                    c.with_proxy(bluetooth::BLUEZ_SERVICE, adapter.as_str(), bluetooth::DBUS_TIMEOUT);
                if on {
                    let mut filter: HashMap<String, dbus::arg::Variant<Box<dyn dbus::arg::RefArg>>> =
                        HashMap::new();
                    filter.insert(
                        "Transport".to_string(),
                        dbus::arg::Variant(Box::new("auto".to_string())
                            as Box<dyn dbus::arg::RefArg>),
                    );
                    filter.insert(
                        "DuplicateData".to_string(),
                        dbus::arg::Variant(Box::new(false) as Box<dyn dbus::arg::RefArg>),
                    );
                    let _: Result<(), dbus::Error> = proxy.method_call(
                        bluetooth::ADAPTER_IFACE,
                        "SetDiscoveryFilter",
                        (filter,),
                    );
                    let res: Result<(), dbus::Error> = proxy.method_call(
                        bluetooth::ADAPTER_IFACE,
                        "StartDiscovery",
                        (),
                    );
                    if let Err(e) = res {
                        log::debug!("[bluetooth] StartDiscovery: {e}");
                    }
                } else {
                    let _: Result<(), dbus::Error> = proxy.method_call(
                        bluetooth::ADAPTER_IFACE,
                        "StopDiscovery",
                        (),
                    );
                }
            }
            Action::Connect(path) => {
                set_busy(&ctrl, &path);
                let res = connect_device(c, &path);
                set_busy(&ctrl, "");
                if let Err(e) = res {
                    log::warn!("[bluetooth] connect {path}: {e}");
                    set_error(&ctrl, connect_error(&e));
                }
            }
            Action::Disconnect(path) => {
                set_busy(&ctrl, &path);
                let proxy = c.with_proxy(bluetooth::BLUEZ_SERVICE, path.as_str(), bluetooth::DBUS_TIMEOUT);
                let res: Result<(), dbus::Error> =
                    proxy.method_call(bluetooth::DEVICE_IFACE, "Disconnect", ());
                set_busy(&ctrl, "");
                if let Err(e) = res {
                    log::warn!("[bluetooth] disconnect {path}: {e}");
                    set_error(&ctrl, "No se pudo desconectar");
                }
            }
        }
    }
}

/// Registra el agente de emparejamiento en la conexión del hilo de acciones.
/// BlueZ usa el agente del mismo remitente D-Bus que llama a `Pair`; por eso
/// se registra aquí y no en otro hilo. Capability `NoInputNoOutput`: los
/// audífonos usan Just Works y no piden PIN ni confirmación en pantalla.
fn register_agent(conn: &Connection) {
    let proxy = conn.with_proxy(bluetooth::BLUEZ_SERVICE, "/org/bluez", bluetooth::DBUS_TIMEOUT);
    let res: Result<(), dbus::Error> = proxy.method_call(
        AGENT_MANAGER_IFACE,
        "RegisterAgent",
        (AGENT_PATH, "NoInputNoOutput"),
    );
    match res {
        Ok(()) => {
            let res: Result<(), dbus::Error> = proxy.method_call(
                AGENT_MANAGER_IFACE,
                "RequestDefaultAgent",
                (AGENT_PATH,),
            );
            if let Err(e) = res {
                log::debug!("[bluetooth] RequestDefaultAgent: {e}");
            }
            log::info!("[bluetooth] pairing agent registered");
        }
        Err(e) => log::warn!("[bluetooth] RegisterAgent: {e}"),
    }
}

/// El adaptador solo guarda la clave del emparejamiento (`Bonded`) si
/// `Pairable` está activo. Con `AlwaysPairable=false` (por defecto en BlueZ)
/// el adaptador arranca y se enciende con `Pairable=false`; el emparejamiento
/// funciona en la sesión (`Paired=true`) pero se pierde al apagar el
/// Bluetooth. Se activa antes de emparejar y al encender el adaptador.
fn ensure_pairable(conn: &Connection, adapter: &str) {
    let proxy = conn.with_proxy(bluetooth::BLUEZ_SERVICE, adapter, bluetooth::DBUS_TIMEOUT);
    if let Err(e) = proxy.set(bluetooth::ADAPTER_IFACE, "Pairable", true) {
        log::debug!("[bluetooth] set Pairable=true: {e}");
    }
}

/// Si el dispositivo no tiene el emparejamiento guardado lo empareja primero
/// y luego conecta.
fn connect_device(conn: &Connection, path: &str) -> Result<(), dbus::Error> {
    let proxy = conn.with_proxy(bluetooth::BLUEZ_SERVICE, path, bluetooth::DBUS_TIMEOUT);
    let paired: bool = proxy.get(bluetooth::DEVICE_IFACE, "Paired").unwrap_or(false);
    // BlueZ >= 5.65: `Bonded` es la clave guardada en disco; un `Paired`
    // sin `Bonded` se pierde al apagar el adaptador. En versiones viejas no
    // existe la propiedad y se usa `Paired`.
    let bonded = proxy
        .get::<bool>(bluetooth::DEVICE_IFACE, "Bonded")
        .unwrap_or(paired);

    if !bonded {
        if let Some((adapter, _)) = path.rsplit_once('/') {
            ensure_pairable(conn, adapter);
        }
        // Device1.Pair no lleva argumentos en BlueZ (sin firma); pasar un
        // diccionario de opciones devuelve "Method Pair with signature
        // a{sv} ... doesn't exist".
        match call_with_agent(conn, path, bluetooth::DEVICE_IFACE, "Pair", (), PAIR_TIMEOUT) {
            Ok(_) => {
                let paired_now: bool = proxy.get(bluetooth::DEVICE_IFACE, "Paired").unwrap_or(false);
                let bonded_now = proxy
                    .get::<bool>(bluetooth::DEVICE_IFACE, "Bonded")
                    .unwrap_or(paired_now);
                if !bonded_now {
                    log::warn!(
                        "[bluetooth] pair {path}: pairing not stored (Paired={paired_now}, Bonded={bonded_now})"
                    );
                    return Err(dbus::Error::new_custom(
                        "org.barrita.Error.NotBonded",
                        "pairing not stored",
                    ));
                }
                let _: Result<(), dbus::Error> =
                    proxy.set(bluetooth::DEVICE_IFACE, "Trusted", true);
            }
            // Ya estaba emparejado aunque la propiedad aún no se hubiera
            // actualizado: se sigue con Connect.
            Err(e) if e.name() == Some("org.bluez.Error.AlreadyExists") => {}
            Err(e) => return Err(e),
        }
    }

    call_with_agent(
        conn,
        path,
        bluetooth::DEVICE_IFACE,
        "Connect",
        (),
        CONNECT_TIMEOUT,
    )?;
    Ok(())
}

/// Llama a BlueZ sin bloquear la atención al agente: mientras espera la
/// respuesta bombea el canal y contesta los callbacks de `org.bluez.Agent1`.
/// `send_with_reply_and_block` descartaría esas llamadas entrantes y el
/// emparejamiento fallaría con "Authentication attempt without agent".
fn call_with_agent(
    conn: &Connection,
    path: &str,
    iface: &str,
    member: &str,
    args: impl AppendAll,
    timeout: Duration,
) -> Result<dbus::Message, dbus::Error> {
    let msg = dbus::Message::call_with_args(bluetooth::BLUEZ_SERVICE, path, iface, member, args);
    let serial = conn
        .channel()
        .send(msg)
        .map_err(|_| dbus::Error::new_failed("cannot send D-Bus message"))?;
    let deadline = Instant::now() + timeout;

    loop {
        while let Some(mut incoming) = conn.channel().pop_message() {
            if incoming.get_reply_serial() == Some(serial) {
                if let Err(e) = incoming.as_result() {
                    return Err(e);
                }
                return Ok(incoming);
            }
            if incoming.msg_type() == dbus::MessageType::MethodCall {
                if let Some(reply) = agent_reply(&incoming) {
                    let _ = conn.channel().send(reply);
                }
            }
        }

        if Instant::now() >= deadline {
            return Err(dbus::Error::new_custom(
                "org.freedesktop.DBus.Error.Timeout",
                "timed out waiting for BlueZ",
            ));
        }
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(100));
        if conn.channel().read_write(Some(wait)).is_err() {
            return Err(dbus::Error::new_failed("D-Bus disconnected"));
        }
    }
}

/// Respuestas del agente: acepta emparejamientos y autorizaciones sin pedir
/// interacción. Con `NoInputNoOutput` los audífonos no llaman a los métodos
/// de PIN/passkey, pero se contestan igual por si un dispositivo antiguo lo pide.
fn agent_reply(m: &dbus::Message) -> Option<dbus::Message> {
    let iface = m.interface()?;
    let member = m.member()?;
    if &*iface != AGENT_IFACE {
        return dbus::channel::default_reply(m);
    }
    Some(match &*member {
        "RequestPinCode" => m.method_return().append1(String::new()),
        "RequestPasskey" => m.method_return().append1(0u32),
        _ => m.method_return(),
    })
}

/// El hilo de estado publica la ruta del adaptador en la primera lectura: si
/// llega una acción antes (arrancar y abrir la página en el mismo instante),
/// se espera un poco en vez de perderla.
fn wait_adapter(adapter_path: &Arc<Mutex<Option<String>>>) -> Option<String> {
    for _ in 0..10 {
        if let Some(path) = adapter_path.lock().ok().and_then(|p| p.as_ref().cloned()) {
            return Some(path);
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}

fn connect_error(e: &dbus::Error) -> &'static str {
    let name = e.name().map(|n| n.to_string()).unwrap_or_default();
    match name.as_str() {
        "org.bluez.Error.AlreadyConnected" => "",
        "org.bluez.Error.AuthenticationFailed" | "org.bluez.Error.AuthenticationCanceled" => {
            "Autenticación fallida"
        }
        "org.bluez.Error.AuthenticationRejected" | "org.bluez.Error.AgentNotReady" => {
            "Emparejamiento rechazado"
        }
        "org.bluez.Error.NotAvailable" | "org.bluez.Error.NotReady" => "Dispositivo no disponible",
        "org.bluez.Error.InProgress" => "Operación en curso",
        "org.barrita.Error.NotBonded" => "Emparejamiento no guardado",
        "org.freedesktop.DBus.Error.Timeout" => "Tiempo de espera agotado",
        _ => "No se pudo conectar",
    }
}

fn set_busy(ctrl: &slint::Weak<crate::StatusBarWindow>, path: &str) {
    let ctrl = ctrl.clone();
    let path = path.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = ctrl.upgrade() {
            window
                .global::<crate::BluetoothDevicesAdapter>()
                .set_busy(path.as_str().into());
        }
    });
}

fn set_error(ctrl: &slint::Weak<crate::StatusBarWindow>, message: &str) {
    if message.is_empty() {
        return;
    }
    let ctrl = ctrl.clone();
    let message = message.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(window) = ctrl.upgrade() else { return };
        window
            .global::<crate::BluetoothDevicesAdapter>()
            .set_error(message.as_str().into());

        // Un solo timer vivo: cada error nuevo reinicia la cuenta atrás.
        ERROR_TIMER.with(|slot| {
            let mut slot = slot.borrow_mut();
            let timer = slint::Timer::default();
            let weak = window.as_weak();
            timer.start(slint::TimerMode::SingleShot, ERROR_VISIBLE, move || {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<crate::BluetoothDevicesAdapter>()
                        .set_error("".into());
                }
            });
            *slot = Some(timer);
        });
    });
}
