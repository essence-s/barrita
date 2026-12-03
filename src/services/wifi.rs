//! WiFi por NetworkManager.
//!
//! Una sola lectura (`read`) devuelve el panorama que dibuja la página: si
//! hay radio, si está encendida, la red activa y los puntos de acceso
//! agrupados por SSID. Las acciones (activar una red, apagar la radio,
//! reescanear) son bloqueantes —`ActivateConnection` puede tardar segundos—
//! y por eso viven en el hilo de comandos del controller, nunca en la UI.

use dbus::arg::{RefArg, Variant};
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::thread;
use std::time::Duration;

use super::network::{
    ACTIVE_CONN_IFACE, DBUS_TIMEOUT, DEVICE_IFACE, NM_DEVICE_TYPE_WIFI, NM_IFACE, NM_PATH,
    NM_SERVICE,
};

const WIFI_DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const AP_IFACE: &str = "org.freedesktop.NetworkManager.AccessPoint";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
const SETTINGS_CONN_IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// `ActiveConnection.State` en NM.
const ACTIVE_STATE_ACTIVATED: u32 = 2;
const ACTIVE_STATE_DEACTIVATED: u32 = 4;

type Props = HashMap<String, Variant<Box<dyn RefArg>>>;
type Settings = HashMap<String, HashMap<String, Variant<Box<dyn RefArg>>>>;

/// Una red tal como la dibuja la página (el AP más fuerte de cada SSID).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WifiNetwork {
    pub ssid: String,
    /// 0-100 (`Strength` del AP más fuerte).
    pub signal: i32,
    pub secured: bool,
    /// Hay un perfil guardado en NM: conectar no pide contraseña.
    pub saved: bool,
    pub active: bool,
    /// El AP solo acepta WPA3 (SAE): el perfil tiene que usar `key-mgmt=sae`.
    pub sae: bool,
    /// Ruta del dispositivo WiFi y del AP por el que se activa.
    pub device: String,
    pub ap: String,
}

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct WifiSnapshot {
    /// Hay algún `DeviceType == 2`.
    pub available: bool,
    /// `WirelessEnabled` de NM (la radio, no la conexión).
    pub enabled: bool,
    /// SSID de la red activa; "" si no hay ninguna.
    pub ssid: String,
    pub networks: Vec<WifiNetwork>,
}

fn variant<T: RefArg + 'static>(value: T) -> Variant<Box<dyn RefArg>> {
    Variant(Box::new(value))
}

/// Lee `a{sv}` de una propiedad/AP de golpe: una llamada en vez de una por
/// propiedad (`GetManagedObjects` no existe del lado de NM).
fn all_props(conn: &Connection, path: &str, iface: &str) -> Props {
    let proxy = conn.with_proxy(NM_SERVICE, path, DBUS_TIMEOUT);
    let res: Result<(Props,), dbus::Error> = proxy.method_call(PROPS_IFACE, "GetAll", (iface,));
    match res {
        Ok((props,)) => props,
        Err(e) => {
            log::debug!("[wifi] cannot read {iface} at {path}: {e}");
            Props::new()
        }
    }
}

/// Un `ay` de D-Bus (SSID, clave) como bytes.
fn arg_bytes(arg: &dyn RefArg) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for byte in arg.as_iter()? {
        out.push(u8::try_from(byte.as_i64()?).ok()?);
    }
    Some(out)
}

/// `Ssids` (plural) desde NM 1.14; `Ssid` queda como fallback de versiones
/// viejas. Los SSID ocultos (bytes vacíos) no se listan.
fn ssid_of(props: &Props) -> Option<String> {
    if let Some(list) = props.get("Ssids").and_then(|v| v.0.as_iter()) {
        for ssid in list {
            if let Some(text) = arg_bytes(ssid).and_then(|bytes| String::from_utf8(bytes).ok())
                && !text.is_empty()
            {
                return Some(text);
            }
        }
    }
    props
        .get("Ssid")
        .and_then(|v| arg_bytes(v.0.as_ref()))
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|text| !text.is_empty())
}

fn int_prop(props: &Props, name: &str) -> i64 {
    props.get(name).and_then(|v| v.0.as_i64()).unwrap_or(0)
}

/// Perfiles guardados: SSID -> ruta del perfil (para activar sin pedir
/// contraseña).
fn profiles(conn: &Connection) -> Vec<(String, dbus::Path<'static>)> {
    let mut out = Vec::new();
    let settings = conn.with_proxy(NM_SERVICE, SETTINGS_PATH, DBUS_TIMEOUT);
    let res: Result<(Vec<dbus::Path<'static>>,), dbus::Error> =
        settings.method_call(SETTINGS_IFACE, "ListConnections", ());
    let Ok((connections,)) = res else {
        return out;
    };

    for conn_path in connections {
        let path = conn_path.to_string();
        let proxy = conn.with_proxy(NM_SERVICE, path.as_str(), DBUS_TIMEOUT);
        let res: Result<(Settings,), dbus::Error> =
            proxy.method_call(SETTINGS_CONN_IFACE, "GetSettings", ());
        let Ok((settings,)) = res else { continue };
        let Some(ssid) = settings
            .get("802-11-wireless")
            .and_then(|wireless| wireless.get("ssid"))
            .and_then(|v| arg_bytes(v.0.as_ref()))
            .and_then(|bytes| String::from_utf8(bytes).ok())
        else {
            continue;
        };
        out.push((ssid, conn_path));
    }
    out
}

pub fn read(conn: &Connection) -> WifiSnapshot {
    let mut snapshot = WifiSnapshot::default();

    let root = conn.with_proxy(NM_SERVICE, NM_PATH, DBUS_TIMEOUT);
    snapshot.enabled = root
        .get::<bool>(NM_IFACE, "WirelessEnabled")
        .unwrap_or(false);
    let devices: Vec<dbus::Path<'static>> =
        root.get(NM_IFACE, "Devices").unwrap_or_else(|_| Vec::new());

    let saved: HashMap<String, dbus::Path<'static>> = profiles(conn).into_iter().collect();

    for device in devices {
        let dev_path = device.to_string();
        let dev = conn.with_proxy(NM_SERVICE, dev_path.as_str(), DBUS_TIMEOUT);
        if dev.get::<u32>(DEVICE_IFACE, "DeviceType").ok() != Some(NM_DEVICE_TYPE_WIFI) {
            continue;
        }
        snapshot.available = true;

        let active_ap = dev
            .get::<dbus::Path<'static>>(WIFI_DEVICE_IFACE, "ActiveAccessPoint")
            .map(|path| path.to_string())
            .unwrap_or_else(|_| "/".to_string());
        let aps: Vec<dbus::Path<'static>> = dev
            .get(WIFI_DEVICE_IFACE, "AccessPoints")
            .unwrap_or_else(|_| Vec::new());

        // La red activa se resuelve antes de la lista: `active` se compara
        // por SSID (un SSID puede tener varios APs).
        let active_ssid = if active_ap != "/" {
            ssid_of(&all_props(conn, &active_ap, AP_IFACE))
        } else {
            None
        };
        if let Some(ssid) = &active_ssid {
            snapshot.ssid = ssid.clone();
        }

        let mut best: HashMap<String, WifiNetwork> = HashMap::new();
        for ap in aps {
            let ap_path = ap.to_string();
            let props = all_props(conn, &ap_path, AP_IFACE);
            let Some(ssid) = ssid_of(&props) else {
                continue;
            };

            // Cuantizado a 5%: los beacons mueven la intensidad cada pocos
            // segundos y sin esto la lista se repintaría todo el rato por
            // un 67% → 68% que nadie distingue.
            let signal = (int_prop(&props, "Strength").clamp(0, 100) / 5 * 5) as i32;
            let privacy = int_prop(&props, "Flags") & 0x1 != 0;
            let wpa = int_prop(&props, "WpaFlags");
            let rsn = int_prop(&props, "RsnFlags");
            // Bits de `NM_802_11_AP_SEC_KEY_MGMT_*`: PSK (WPA2) y SAE (WPA3).
            let sae = rsn & 0x400 != 0 && rsn & 0x100 == 0;

            let candidate = WifiNetwork {
                saved: saved.contains_key(&ssid),
                secured: privacy || wpa != 0 || rsn != 0,
                active: active_ssid.as_deref() == Some(ssid.as_str()),
                signal,
                sae,
                device: dev_path.clone(),
                ap: ap_path,
                ssid: ssid.clone(),
            };

            match best.entry(ssid) {
                Entry::Vacant(slot) => {
                    slot.insert(candidate);
                }
                Entry::Occupied(mut slot) => {
                    let current = slot.get_mut();
                    // Gana el AP más fuerte; el activo manda sobre todo lo
                    // demás para que la fila no cambie de sitio al conectar.
                    if candidate.active && !current.active
                        || candidate.active == current.active && candidate.signal > current.signal
                    {
                        *current = candidate;
                    }
                }
            }
        }

        let mut networks: Vec<WifiNetwork> = best.into_values().collect();
        networks.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then(b.saved.cmp(&a.saved))
                .then(b.signal.cmp(&a.signal))
                .then_with(|| a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase()))
        });
        snapshot.networks = networks;
    }

    snapshot
}

/// Ruta del primer dispositivo WiFi: lo que necesitan las acciones que no
/// dependen de una red concreta (escanear, desconectar).
pub fn wifi_device(conn: &Connection) -> Option<String> {
    let root = conn.with_proxy(NM_SERVICE, NM_PATH, DBUS_TIMEOUT);
    let devices: Vec<dbus::Path<'static>> =
        root.get(NM_IFACE, "Devices").unwrap_or_else(|_| Vec::new());
    for device in devices {
        let path = device.to_string();
        let dev = conn.with_proxy(NM_SERVICE, path.as_str(), DBUS_TIMEOUT);
        if dev.get::<u32>(DEVICE_IFACE, "DeviceType").ok() == Some(NM_DEVICE_TYPE_WIFI) {
            return Some(path);
        }
    }
    None
}

pub fn set_enabled(conn: &Connection, on: bool) -> Result<(), String> {
    let root = conn.with_proxy(NM_SERVICE, NM_PATH, DBUS_TIMEOUT);
    root.set(NM_IFACE, "WirelessEnabled", on).map_err(|e| {
        match e.name().map(|n| n.to_string()).as_deref() {
            Some("org.freedesktop.NetworkManager.NotAuthorized") => {
                "Sin permiso para cambiar el WiFi".to_string()
            }
            _ => format!("No se pudo cambiar el WiFi: {e}"),
        }
    })
}

/// Conecta a `ssid`. Si NM ya tiene un perfil guardado lo activa tal cual;
/// si no, crea uno (`AddAndActivateConnection`) con la contraseña recibida.
pub fn connect(conn: &Connection, ssid: &str, password: &str) -> Result<(), String> {
    let snapshot = read(conn);
    let network = snapshot
        .networks
        .iter()
        .find(|network| network.ssid == ssid)
        .ok_or_else(|| "La red ya no está disponible".to_string())?;

    if network.active {
        return Ok(());
    }

    let saved: HashMap<String, dbus::Path<'static>> = profiles(conn).into_iter().collect();
    let active = match saved.get(ssid) {
        Some(profile) => activate(conn, profile, network),
        None => {
            if network.secured && password.is_empty() {
                return Err("Esta red necesita contraseña".to_string());
            }
            add_and_activate(conn, network, password)
        }
    }
    .map_err(connect_error)?;

    // `AddAndActivateConnection` responde antes de asociar: la contraseña
    // incorrecta aparece después, como `State = 4` en la conexión activa.
    wait_activated(conn, &active, network.secured)
}

fn activate(
    conn: &Connection,
    profile: &dbus::Path<'static>,
    network: &WifiNetwork,
) -> Result<dbus::Path<'static>, dbus::Error> {
    let root = conn.with_proxy(NM_SERVICE, NM_PATH, CONNECT_TIMEOUT);
    let device = dbus::Path::from(network.device.clone());
    let ap = dbus::Path::from(network.ap.clone());
    let res: Result<(dbus::Path<'static>,), dbus::Error> =
        root.method_call(NM_IFACE, "ActivateConnection", (profile, device, ap));
    res.map(|(active,)| active)
}

fn add_and_activate(
    conn: &Connection,
    network: &WifiNetwork,
    password: &str,
) -> Result<dbus::Path<'static>, dbus::Error> {
    let mut connection: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();
    connection.insert("id".to_string(), variant(network.ssid.clone()));
    connection.insert("type".to_string(), variant("802-11-wireless".to_string()));
    connection.insert("autoconnect".to_string(), variant(true));

    let mut wireless: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();
    wireless.insert(
        "ssid".to_string(),
        variant(network.ssid.as_bytes().to_vec()),
    );
    wireless.insert("mode".to_string(), variant("infrastructure".to_string()));

    let mut settings: Settings = HashMap::new();
    settings.insert("connection".to_string(), connection);

    if network.secured {
        wireless.insert(
            "security".to_string(),
            variant("802-11-wireless-security".to_string()),
        );
        let mut security: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();
        security.insert(
            "key-mgmt".to_string(),
            variant(if network.sae { "sae" } else { "wpa-psk" }.to_string()),
        );
        security.insert("psk".to_string(), variant(password.to_string()));
        settings.insert("802-11-wireless-security".to_string(), security);
    }
    settings.insert("802-11-wireless".to_string(), wireless);

    let root = conn.with_proxy(NM_SERVICE, NM_PATH, CONNECT_TIMEOUT);
    let device = dbus::Path::from(network.device.clone());
    let ap = dbus::Path::from(network.ap.clone());
    let res: Result<(dbus::Path<'static>, dbus::Path<'static>), dbus::Error> =
        root.method_call(NM_IFACE, "AddAndActivateConnection", (settings, device, ap));
    res.map(|(_, active)| active)
}

fn wait_activated(
    conn: &Connection,
    active: &dbus::Path<'static>,
    secured: bool,
) -> Result<(), String> {
    let path = active.to_string();
    let proxy = conn.with_proxy(NM_SERVICE, path.as_str(), DBUS_TIMEOUT);
    // ~15s: asociación + DHCP. Pasado eso el error ya no es útil para nadie.
    for _ in 0..38 {
        match proxy.get::<u32>(ACTIVE_CONN_IFACE, "State") {
            Ok(ACTIVE_STATE_ACTIVATED) => return Ok(()),
            Ok(ACTIVE_STATE_DEACTIVATED) => {
                return Err(if secured {
                    "No se pudo conectar; revisa la contraseña".to_string()
                } else {
                    "No se pudo conectar".to_string()
                });
            }
            // 1 = activating, 3 = deactivating: sigue en curso.
            _ => thread::sleep(Duration::from_millis(400)),
        }
    }
    Err("La conexión está tardando demasiado".to_string())
}

fn connect_error(e: dbus::Error) -> String {
    match e.name().map(|n| n.to_string()).as_deref() {
        Some("org.freedesktop.NetworkManager.NotAuthorized")
        | Some("org.freedesktop.NetworkManager.AccessDenied") => {
            "Sin permiso para cambiar la red".to_string()
        }
        Some("org.freedesktop.NetworkManager.UnknownConnection") => {
            "NetworkManager no conoce esa red".to_string()
        }
        Some("org.freedesktop.NetworkManager.Device.NotAvailable") => {
            "El adaptador WiFi no está disponible".to_string()
        }
        _ => format!("No se pudo conectar: {e}"),
    }
}

pub fn disconnect(conn: &Connection, device: &str) -> Result<(), String> {
    let proxy = conn.with_proxy(NM_SERVICE, device, DBUS_TIMEOUT);
    let res: Result<(), dbus::Error> = proxy.method_call(DEVICE_IFACE, "Disconnect", ());
    res.map_err(|e| format!("No se pudo desconectar: {e}"))
}

/// Pide un escaneo. NM puede rechazarlo ("Scanning not allowed immediately
/// following previous scan"); no es un error para la UI, se ignora.
pub fn rescan(conn: &Connection, device: &str) {
    let proxy = conn.with_proxy(NM_SERVICE, device, DBUS_TIMEOUT);
    let options: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();
    let res: Result<(), dbus::Error> =
        proxy.method_call(WIFI_DEVICE_IFACE, "RequestScan", (options,));
    if let Err(e) = res {
        log::debug!("[wifi] RequestScan: {e}");
    }
}
