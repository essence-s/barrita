//! Grabación de pantalla con `gpu-screen-recorder` (CLI del sistema, sin
//! Flatpak).
//!
//! No conoce Slint: arma los argumentos, lanza el proceso y lo controla por
//! su socket IPC con `gsr-cli`. Los binarios viven en /usr/bin o /usr/sbin y
//! el PATH de la sesión no siempre trae /usr/sbin, por eso se resuelven acá.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

#[derive(Clone, Debug)]
pub enum RecordTarget {
    Screen,
    /// Región ya calculada (`WxH+X+Y`), por ejemplo la salida de slurp.
    Region(String),
    /// Selector del sistema (xdg-desktop-portal): monitor, ventana o región.
    /// En Wayland la captura de una ventana concreta solo existe por acá:
    /// el portal entrega el buffer de la ventana elegida y la sigue aunque
    /// se cubra o se cambie a otra aplicación.
    Portal,
}

fn binary(name: &str) -> PathBuf {
    for dir in ["/usr/bin", "/usr/sbin"] {
        let candidate = Path::new(dir).join(name);
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from(name)
}

pub fn ipc_socket() -> PathBuf {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    Path::new(&runtime).join("gsr-barrita.sock")
}

/// `gsr-cli status` consulta el socket: si el archivo no existe ni se lanza.
pub fn is_recording() -> bool {
    let socket = ipc_socket();
    if !socket.exists() {
        return false;
    }
    Command::new(binary("gsr-cli"))
        .arg("-ipc")
        .arg(&socket)
        .arg("status")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Pide la región con slurp. Bloquea hasta que el usuario elige o cancela;
/// llamarlo siempre desde un hilo de fondo.
pub fn slurp_region() -> Result<String, String> {
    let out = Command::new(binary("slurp"))
        .args(["-f", "%wx%h+%x+%y"])
        .output()
        .map_err(|e| format!("slurp: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "selección cancelada".to_string()
        } else {
            err
        });
    }
    let region = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if region.is_empty() {
        return Err("selección vacía".to_string());
    }
    Ok(region)
}

fn output_dir() -> PathBuf {
    let from_cmd = Command::new(binary("xdg-user-dir"))
        .arg("VIDEOS")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(dir) = from_cmd {
        return PathBuf::from(dir);
    }
    dirs::video_dir().unwrap_or_else(|| {
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(home).join("Videos")
    })
}

fn log_path() -> PathBuf {
    let cache = std::env::var("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_default();
            PathBuf::from(home).join(".cache")
        });
    let _ = fs::create_dir_all(&cache);
    cache.join("gsr-record.log")
}

fn open_log() -> Stdio {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null())
}

fn tail_log() -> String {
    let content = fs::read_to_string(log_path()).unwrap_or_default();
    let lines: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let tail = lines
        .iter()
        .rev()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ");
    tail.chars().take(240).collect()
}

/// Arranca la grabación a la carpeta de Videos con el nombre de siempre
/// (`YYYY-MM-DD_HH-MM-SS.mp4`), 60 fps y audio de la salida por defecto.
pub fn start(target: &RecordTarget) -> Result<PathBuf, String> {
    let dir = output_dir();
    fs::create_dir_all(&dir)
        .map_err(|e| format!("no se puede crear {}: {e}", dir.display()))?;
    let filename = format!(
        "{}.mp4",
        chrono::Local::now().format("%Y-%m-%d_%H-%M-%S")
    );
    let output = dir.join(filename);
    let socket = ipc_socket();

    let mut args: Vec<String> = Vec::new();
    match target {
        RecordTarget::Screen => {
            args.push("-w".into());
            args.push("screen".into());
        }
        RecordTarget::Region(region) => {
            args.push("-w".into());
            args.push("region".into());
            args.push("-region".into());
            args.push(region.clone());
        }
        RecordTarget::Portal => {
            args.push("-w".into());
            args.push("portal".into());
        }
    }
    args.extend([
        "-f".into(),
        "60".into(),
        "-a".into(),
        "default_output".into(),
        "-o".into(),
        output.to_string_lossy().into_owned(),
        "-ipc".into(),
        socket.to_string_lossy().into_owned(),
    ]);

    let mut child = Command::new(binary("gpu-screen-recorder"))
        .args(&args)
        .stdin(Stdio::null())
        .stdout(open_log())
        .stderr(open_log())
        .spawn()
        .map_err(|e| format!("no se pudo ejecutar gpu-screen-recorder: {e}"))?;

    // Errores de argumentos/GPU salen en los primeros ms; si el proceso sigue
    // vivo, se deja reapear en un hilo para no dejar zombis.
    thread::sleep(Duration::from_millis(300));
    match child.try_wait() {
        Ok(Some(status)) => {
            let tail = tail_log();
            Err(if tail.is_empty() {
                format!("gpu-screen-recorder salió ({status})")
            } else {
                format!("gpu-screen-recorder salió ({status}): {tail}")
            })
        }
        _ => {
            thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(output)
        }
    }
}

/// Detiene la grabación y espera a que se guarde el archivo (puede tardar).
pub fn stop() -> Result<String, String> {
    let socket = ipc_socket();
    let out = Command::new(binary("gsr-cli"))
        .arg("-ipc")
        .arg(&socket)
        .arg("stop")
        .output()
        .map_err(|e| format!("gsr-cli: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("gsr-cli stop: {}", out.status)
        } else {
            err
        })
    }
}

pub fn toggle_pause() -> Result<(), String> {
    let socket = ipc_socket();
    let out = Command::new(binary("gsr-cli"))
        .arg("-ipc")
        .arg(&socket)
        .arg("toggle-pause")
        .output()
        .map_err(|e| format!("gsr-cli: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("gsr-cli toggle-pause: {}", out.status)
        } else {
            err
        })
    }
}

/// Aviso de escritorio (notify-send). Silencioso si no está instalado.
pub fn notify(title: &str, body: &str) {
    let _ = Command::new(binary("notify-send"))
        .args([title, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}
