//! Lectura de NetworkManager: estado que dibuja la barra (¿hay internet?,
//! ¿por wifi o ethernet?) y las constantes que reusan otras partes.
//!
//! `State` es la propiedad estable entre versiones de NM: 70 = GLOBAL, que
//! es lo único que garantiza ruta por defecto **e** internet real. 50/60
//! (solo LAN o portal cautivo) cuentan como sin conexión.

use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use std::time::Duration;

pub const NM_SERVICE: &str = "org.freedesktop.NetworkManager";
pub const NM_PATH: &str = "/org/freedesktop/NetworkManager";
pub const NM_IFACE: &str = "org.freedesktop.NetworkManager";
pub const ACTIVE_CONN_IFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
pub const DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
pub const DBUS_TIMEOUT: Duration = Duration::from_secs(5);

pub const NM_DEVICE_TYPE_ETHERNET: u32 = 1;
pub const NM_DEVICE_TYPE_WIFI: u32 = 2;

const NM_STATE_CONNECTED_GLOBAL: u32 = 70;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionKind {
    Wifi,
    Ethernet,
    None,
}

impl ConnectionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ConnectionKind::Wifi => "wifi",
            ConnectionKind::Ethernet => "ethernet",
            ConnectionKind::None => "none",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkInfo {
    pub connected: bool,
    pub kind: ConnectionKind,
}

impl NetworkInfo {
    /// Estado pesimista: la barra no dibuja "wifi" antes de la primera
    /// lectura de D-Bus.
    pub const UNKNOWN: Self = Self {
        connected: false,
        kind: ConnectionKind::None,
    };
}

fn kind_from_primary_type(primary_type: &str) -> Option<ConnectionKind> {
    match primary_type {
        "802-11-wireless" => Some(ConnectionKind::Wifi),
        "802-3-ethernet" => Some(ConnectionKind::Ethernet),
        _ => None,
    }
}

fn kind_from_device_type(device_type: u32) -> ConnectionKind {
    match device_type {
        NM_DEVICE_TYPE_ETHERNET => ConnectionKind::Ethernet,
        NM_DEVICE_TYPE_WIFI => ConnectionKind::Wifi,
        _ => ConnectionKind::None,
    }
}

/// Fallback: resuelve el tipo desde el primer dispositivo de la conexión
/// activa. Solo se usa cuando `PrimaryConnectionType` no es wifi/ethernet
/// conocido.
fn read_active_device_kind(conn: &Connection, active_path: &str) -> ConnectionKind {
    let proxy = conn.with_proxy(NM_SERVICE, active_path, DBUS_TIMEOUT);
    let devices: Vec<dbus::Path<'static>> = match proxy.get(ACTIVE_CONN_IFACE, "Devices") {
        Ok(d) => d,
        Err(e) => {
            log::debug!("[network] cannot read ActiveConnection devices: {e}");
            return ConnectionKind::None;
        }
    };
    let Some(first) = devices.first() else {
        return ConnectionKind::None;
    };
    let dev_path = first.to_string();
    let dev_proxy = conn.with_proxy(NM_SERVICE, dev_path.as_str(), DBUS_TIMEOUT);
    match dev_proxy.get::<u32>(DEVICE_IFACE, "DeviceType") {
        Ok(t) => kind_from_device_type(t),
        Err(e) => {
            log::debug!("[network] cannot read DeviceType: {e}");
            ConnectionKind::None
        }
    }
}

pub fn read(conn: &Connection) -> NetworkInfo {
    let proxy = conn.with_proxy(NM_SERVICE, NM_PATH, DBUS_TIMEOUT);

    let state: u32 = proxy.get(NM_IFACE, "State").unwrap_or(20);
    let connectivity: u32 = proxy.get(NM_IFACE, "Connectivity").unwrap_or(1);
    let connected = state == NM_STATE_CONNECTED_GLOBAL;

    let kind = if !connected {
        ConnectionKind::None
    } else {
        let primary_type: String = proxy
            .get(NM_IFACE, "PrimaryConnectionType")
            .unwrap_or_default();
        match kind_from_primary_type(&primary_type) {
            Some(k) => k,
            None => {
                let primary: dbus::Path<'static> = match proxy.get(NM_IFACE, "PrimaryConnection") {
                    Ok(p) => p,
                    Err(_) => {
                        return NetworkInfo {
                            connected,
                            kind: ConnectionKind::None,
                        };
                    }
                };
                let p = primary.to_string();
                if p == "/" {
                    ConnectionKind::None
                } else {
                    read_active_device_kind(conn, &p)
                }
            }
        }
    };

    log::debug!(
        "[network] state={state} connectivity={connectivity} connected={connected} kind={kind:?}"
    );
    NetworkInfo { connected, kind }
}
