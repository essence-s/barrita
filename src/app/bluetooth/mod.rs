use dbus::blocking::Connection;
use slint::ComponentHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

const BLUEZ_SERVICE: &str = "org.bluez";
const OBJECT_MANAGER_IFACE: &str = "org.freedesktop.DBus.ObjectManager";
const ADAPTER_IFACE: &str = "org.bluez.Adapter1";
const DEVICE_IFACE: &str = "org.bluez.Device1";

const DBUS_TIMEOUT: Duration = Duration::from_secs(5);
const RESYNC_INTERVAL: Duration = Duration::from_secs(30);
const RECONNECT_DELAY: Duration = Duration::from_secs(10);

type ManagedObjects = std::collections::HashMap<
    dbus::Path<'static>,
    std::collections::HashMap<
        String,
        std::collections::HashMap<String, dbus::arg::Variant<Box<dyn dbus::arg::RefArg>>>,
    >,
>;

#[derive(Clone, Default, PartialEq, Eq, Debug)]
struct BluetoothState {
    available: bool,
    powered: bool,
    connected: bool,
}

fn bool_prop(
    props: &std::collections::HashMap<String, dbus::arg::Variant<Box<dyn dbus::arg::RefArg>>>,
    name: &str,
) -> bool {
    props
        .get(name)
        .and_then(|v| v.0.as_i64())
        .is_some_and(|v| v != 0)
}

/// Lee el estado de BlueZ con `GetManagedObjects`: evita depender de rutas
/// concretas y funciona igual con varios adaptadores/dispositivos.
fn read_state(conn: &Connection) -> BluetoothState {
    let proxy = conn.with_proxy(BLUEZ_SERVICE, "/", DBUS_TIMEOUT);
    let objects: ManagedObjects =
        match proxy.method_call(OBJECT_MANAGER_IFACE, "GetManagedObjects", ()) {
            Ok((objects,)) => objects,
            Err(e) => {
                log::debug!("[bluetooth] cannot read BlueZ objects: {e}");
                return BluetoothState::default();
            }
        };

    let mut state = BluetoothState::default();
    for interfaces in objects.values() {
        if let Some(props) = interfaces.get(ADAPTER_IFACE) {
            state.available = true;
            state.powered |= bool_prop(props, "Powered");
        }
        if let Some(props) = interfaces.get(DEVICE_IFACE) {
            state.connected |= bool_prop(props, "Connected");
        }
    }

    // Un dispositivo conectado implica que el adaptador está encendido.
    state.powered |= state.connected;
    state
}

fn push_to_ui(window: &slint::Weak<crate::StatusBarWindow>, state: &BluetoothState) {
    if let Some(window) = window.upgrade() {
        let adapter = window.global::<crate::BluetoothAdapter>();
        adapter.set_available(state.available);
        adapter.set_powered(state.powered);
        adapter.set_connected(state.connected);
    }
}

fn push_coalesced(
    weak: &slint::Weak<crate::StatusBarWindow>,
    pending: &Arc<AtomicBool>,
    state: &BluetoothState,
) {
    if !pending.swap(true, Ordering::AcqRel) {
        let w = weak.clone();
        let p = pending.clone();
        let state = state.clone();
        let _ = slint::invoke_from_event_loop(move || {
            push_to_ui(&w, &state);
            p.store(false, Ordering::Release);
        });
    }
}

pub struct BluetoothController;

impl BluetoothController {
    pub fn connect(window: &crate::StatusBarWindow) {
        let adapter = window.global::<crate::BluetoothAdapter>();
        adapter.on_bluetooth_clicked(|| {
            log::info!("[bluetooth] clicked");
        });

        let weak = window.as_weak();
        let pending = Arc::new(AtomicBool::new(false));

        thread::spawn(move || {
            loop {
                let conn = match Connection::new_system() {
                    Ok(c) => c,
                    Err(e) => {
                        log::warn!(
                            "[bluetooth] cannot connect to D-Bus system bus: {e} — retry in 10s"
                        );
                        thread::sleep(RECONNECT_DELAY);
                        continue;
                    }
                };

                // Cualquier cambio en /org/bluez (adaptador o dispositivos)
                // sirve de señal: al despertar `read_write` se relee el estado
                // entero y se compara. NameOwnerChanged cubre el arranque o
                // reinicio de bluetoothd (sus señales dejan de llegar).
                let rules = [
                    "type='signal',sender='org.bluez',path_namespace='/org/bluez'",
                    "type='signal',sender='org.freedesktop.DBus',\
                     interface='org.freedesktop.DBus',member='NameOwnerChanged'",
                ];
                let mut rules_ok = true;
                for rule in rules {
                    if let Err(e) = conn.add_match_no_cb(rule) {
                        log::error!(
                            "[bluetooth] failed to add D-Bus match rule: {e} — retry in 10s"
                        );
                        rules_ok = false;
                        break;
                    }
                }
                if !rules_ok {
                    thread::sleep(RECONNECT_DELAY);
                    continue;
                }

                let mut last = read_state(&conn);
                log::info!(
                    "[bluetooth] initial — available={} powered={} connected={}",
                    last.available,
                    last.powered,
                    last.connected
                );
                push_coalesced(&weak, &pending, &last);

                loop {
                    match conn.channel().read_write(Some(RESYNC_INTERVAL)) {
                        Ok(_) => {}
                        Err(_) => {
                            log::warn!("[bluetooth] D-Bus disconnected — reconnecting");
                            break;
                        }
                    }

                    // Vacía las señales (BlueZ puede emitir ráfagas al
                    // descubrir dispositivos); basta con releer una vez.
                    while conn.channel().pop_message().is_some() {}

                    let current = read_state(&conn);
                    if current != last {
                        if current.powered != last.powered {
                            log::info!(
                                "[bluetooth] {}",
                                if current.powered {
                                    "adapter powered on"
                                } else {
                                    "adapter powered off"
                                }
                            );
                        }
                        if current.connected != last.connected {
                            log::info!(
                                "[bluetooth] {}",
                                if current.connected {
                                    "device connected"
                                } else {
                                    "no device connected"
                                }
                            );
                        }
                        last = current;
                        push_coalesced(&weak, &pending, &last);
                    }
                }

                thread::sleep(RECONNECT_DELAY);
            }
        });
    }
}
