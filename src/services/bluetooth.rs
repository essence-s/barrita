//! Lectura de BlueZ: un `GetManagedObjects` da adaptador y dispositivos de
//! una sola vez, así el hilo de estado publica un snapshot sin consultas
//! extra por propiedad.

use dbus::arg::{RefArg, Variant};
use dbus::blocking::Connection;
use std::collections::HashMap;
use std::time::Duration;

pub const BLUEZ_SERVICE: &str = "org.bluez";
pub const OBJECT_MANAGER_IFACE: &str = "org.freedesktop.DBus.ObjectManager";
pub const ADAPTER_IFACE: &str = "org.bluez.Adapter1";
pub const DEVICE_IFACE: &str = "org.bluez.Device1";
pub const BATTERY_IFACE: &str = "org.bluez.Battery1";
pub const DBUS_TIMEOUT: Duration = Duration::from_secs(5);

pub type Props = HashMap<String, Variant<Box<dyn RefArg>>>;
type ManagedObjects = HashMap<dbus::Path<'static>, HashMap<String, Props>>;

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct BluetoothState {
    pub available: bool,
    pub powered: bool,
    pub connected: bool,
    pub discovering: bool,
    /// Ruta D-Bus del adaptador (el de un adaptador encendido si lo hay).
    pub adapter: Option<String>,
}

/// Lo que dibuja una fila de la página: nada que cambie en cada beacon.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DeviceRow {
    pub path: String,
    pub name: String,
    pub icon: String,
    pub connected: bool,
    pub paired: bool,
    /// Porcentaje de `org.bluez.Battery1`; -1 si no lo reporta.
    pub battery: i32,
}

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Snapshot {
    pub state: BluetoothState,
    pub devices: Vec<DeviceRow>,
}

fn bool_prop(props: &Props, name: &str) -> bool {
    props
        .get(name)
        .and_then(|v| v.0.as_i64())
        .is_some_and(|v| v != 0)
}

fn int_prop(props: &Props, name: &str) -> Option<i64> {
    props.get(name).and_then(|v| v.0.as_i64())
}

fn str_prop(props: &Props, name: &str) -> Option<String> {
    props
        .get(name)
        .and_then(|v| v.0.as_str())
        .map(str::to_owned)
}

/// BlueZ reporta su propio vocabulario (`Icon`); la UI dibuja Material
/// Symbols, así que se traduce a nombres de esa fuente.
fn icon_for(bluez_icon: &str) -> &'static str {
    match bluez_icon {
        "audio-headphones" | "audio-headset" => "headphones",
        "audio-card" | "audio-speakers" => "speaker",
        "input-keyboard" => "keyboard",
        "input-mouse" | "input-tablet" => "mouse",
        "input-gaming" => "sports_esports",
        "phone" => "smartphone",
        "computer" => "computer",
        _ => "bluetooth",
    }
}

/// Lee adaptador y dispositivos. `RSSI` se usa solo como pista de presencia
/// (un dispositivo sin anuncio y sin emparejar no está disponible); no se
/// expone a la UI porque cambia con cada beacon.
pub fn read(conn: &Connection) -> Snapshot {
    let proxy = conn.with_proxy(BLUEZ_SERVICE, "/", DBUS_TIMEOUT);
    let objects: ManagedObjects =
        match proxy.method_call(OBJECT_MANAGER_IFACE, "GetManagedObjects", ()) {
            Ok((objects,)) => objects,
            Err(e) => {
                log::debug!("[bluetooth] cannot read BlueZ objects: {e}");
                return Snapshot::default();
            }
        };

    let mut state = BluetoothState::default();
    let mut any_adapter: Option<String> = None;
    let mut powered_adapter: Option<String> = None;

    // Dos pasadas: `discovering` decide qué dispositivos cuentan como
    // presentes, así que tiene que estar resuelto antes de la lista.
    for (path, interfaces) in &objects {
        if let Some(props) = interfaces.get(ADAPTER_IFACE) {
            state.available = true;
            any_adapter.get_or_insert_with(|| path.to_string());
            if bool_prop(props, "Powered") {
                state.powered = true;
                state.discovering |= bool_prop(props, "Discovering");
                powered_adapter = Some(path.to_string());
            }
        }
    }
    state.adapter = powered_adapter.or(any_adapter);

    let mut devices = Vec::new();
    for (path, interfaces) in &objects {
        let Some(props) = interfaces.get(DEVICE_IFACE) else {
            continue;
        };

        let connected = bool_prop(props, "Connected");
        // `Bonded` es la clave guardada en disco; `Paired` sin `Bonded` se
        // pierde al apagar el adaptador. En BlueZ < 5.65 no existe `Bonded`
        // y se usa `Paired`. `Trusted` solo marca confianza.
        let paired = if props.contains_key("Bonded") {
            bool_prop(props, "Bonded")
        } else {
            bool_prop(props, "Paired")
        };
        let trusted = bool_prop(props, "Trusted");
        state.connected |= connected;

        let present = int_prop(props, "RSSI").is_some();
        if !(connected || paired || trusted || (state.discovering && present)) {
            continue;
        }

        let name = str_prop(props, "Alias")
            .or_else(|| str_prop(props, "Name"))
            .unwrap_or_else(|| "Dispositivo".to_string());
        let icon = icon_for(&str_prop(props, "Icon").unwrap_or_default());
        let battery = interfaces
            .get(BATTERY_IFACE)
            .and_then(|p| int_prop(p, "Percentage"))
            .map_or(-1, |v| v as i32);

        devices.push(DeviceRow {
            path: path.to_string(),
            name,
            icon: icon.to_string(),
            connected,
            paired,
            battery,
        });
    }

    devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.paired.cmp(&a.paired))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Snapshot { state, devices }
}
