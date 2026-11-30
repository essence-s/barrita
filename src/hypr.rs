//! Cliente IPC mínimo de Hyprland.
//!
//! La crate `hyprland` (0.4.0-beta.3) exige `id` en el `workspace` de cada
//! cliente y en `j/workspaces`. Desde Hyprland 0.57 los workspaces con nombre
//! o special solo traen `address`/`type`/`name`, así que su deserialización
//! falla entera (`missing field 'id'`) y su listener aborta al primer evento
//! que no encaja. Aquí se consulta `hyprctl -j` con structs tolerantes
//! (`serde(default)`) y se lee `socket2` sin cortar el hilo por una línea
//! desconocida, que es lo único que necesitamos.

use serde::Deserialize;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub initial_class: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, rename = "focusHistoryID")]
    pub focus_history_id: i32,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Workspace {
    /// Solo los workspaces numerados de 0.57 lo traen.
    #[serde(default)]
    pub id: Option<i32>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub windows: u16,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ActiveWorkspace {
    #[serde(default)]
    pub id: Option<i32>,
    #[serde(default)]
    pub name: String,
}

fn query<T: for<'de> Deserialize<'de>>(cmd: &str) -> Result<T, String> {
    let out = Command::new("hyprctl")
        .args([cmd, "-j"])
        .output()
        .map_err(|e| format!("hyprctl {cmd}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "hyprctl {cmd}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("hyprctl {cmd}: {e}"))
}

pub fn clients() -> Result<Vec<Client>, String> {
    query("clients")
}

pub fn workspaces() -> Result<Vec<Workspace>, String> {
    query("workspaces")
}

pub fn active_workspace() -> Result<ActiveWorkspace, String> {
    query("activeworkspace")
}

pub fn active_window_address() -> Option<String> {
    #[derive(Deserialize)]
    struct ActiveWindow {
        #[serde(default)]
        address: String,
    }
    let w: ActiveWindow = query("activewindow").ok()?;
    (!w.address.is_empty()).then_some(w.address)
}

fn socket_path() -> Option<PathBuf> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let mut bases = Vec::new();
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
        bases.push(PathBuf::from(runtime).join("hypr"));
    }
    bases.push(PathBuf::from("/tmp/hypr"));
    bases
        .into_iter()
        .map(|base| base.join(&sig).join(".socket2.sock"))
        .find(|p| p.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Forma de `hyprctl clients -j` en Hyprland 0.57: el workspace de una
    // ventana special no trae `id`. Antes esto rompía el parseo entero.
    #[test]
    fn parses_057_clients_without_workspace_id() {
        let json = r#"[{
            "address": "0x55ef338e6440",
            "workspace": { "address": "special:x", "type": "special", "name": "special:x" },
            "class": "kitty",
            "initialClass": "kitty",
            "title": "term",
            "focusHistoryID": 0
        }]"#;
        let clients: Vec<Client> = serde_json::from_str(json).unwrap();
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0].class, "kitty");
        assert_eq!(clients[0].focus_history_id, 0);
    }

    #[test]
    fn parses_057_workspaces_without_id() {
        let json = r#"[
            { "address": "special:x", "type": "special", "name": "special:x", "windows": 1 },
            { "address": "2", "id": 2, "type": "normal", "name": "2", "windows": 3 }
        ]"#;
        let workspaces: Vec<Workspace> = serde_json::from_str(json).unwrap();
        assert_eq!(workspaces[0].id, None);
        assert_eq!(workspaces[1].id, Some(2));
        assert_eq!(workspaces[1].windows, 3);
    }
}

/// Lee `socket2` en bloque y entrega cada `evento>>datos`. Nunca devuelve
/// error por un evento desconocido: el ciclo sigue.
pub fn listen<F: FnMut(&str, &str)>(mut on_event: F) -> std::io::Result<()> {
    let path = socket_path().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "socket2 de Hyprland no encontrado",
        )
    })?;
    let stream = std::os::unix::net::UnixStream::connect(path)?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if let Some((event, data)) = line.trim_end().split_once(">>") {
            on_event(event, data);
        }
    }
    Ok(())
}
