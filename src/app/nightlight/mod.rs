use slint::ComponentHandle;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

// Temperatura al encender: la misma con la que se arranca en Hyprland
// (`hyprsunset -t 3950`).
const KELVIN: u32 = 3950;
// El daemon contesta en el acto; el timeout es solo para no dejar el hilo
// colgado si hyprsunset no responde.
const TIMEOUT: Duration = Duration::from_millis(200);

/// Misma ubicación que usa el daemon:
/// `$XDG_RUNTIME_DIR/hypr/<instancia>/.hyprsunset.sock` (o `/tmp/hypr`).
fn socket_path() -> Option<PathBuf> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let mut bases = Vec::new();
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
        bases.push(PathBuf::from(runtime).join("hypr"));
    }
    bases.push(PathBuf::from("/tmp/hypr"));
    bases
        .into_iter()
        .map(|base| base.join(&sig).join(".hyprsunset.sock"))
        .find(|path| path.exists())
}

/// Un request = un comando de texto, sin salto de línea. El daemon contesta y
/// deja la conexión abierta, así que se lee una sola vez (no se espera EOF).
fn request(command: &str) -> Option<String> {
    let mut stream = UnixStream::connect(socket_path()?).ok()?;
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    stream.write_all(command.as_bytes()).ok()?;

    let mut buffer = [0u8; 256];
    let read = stream.read(&mut buffer).unwrap_or(0);
    Some(String::from_utf8_lossy(&buffer[..read]).trim().to_string())
}

/// `identity` en `true` = matriz identidad, o sea sin filtro. `None` si no
/// hay socket (daemon apagado) o contestó algo inesperado.
fn filter_off() -> Option<bool> {
    match request("identity get")?.as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn publish(weak: slint::Weak<crate::StatusBarWindow>, enabled: bool) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = weak.upgrade() {
            window
                .global::<crate::NightlightAdapter>()
                .set_enabled(enabled);
        }
    });
}

fn toggle(weak: slint::Weak<crate::StatusBarWindow>) {
    // Socket + D-Bus no: bloquea unos milisegundos, nunca en el hilo de UI.
    thread::spawn(move || {
        let Some(off) = filter_off() else {
            log::warn!("[nightlight] hyprsunset no responde (¿está corriendo?)");
            return;
        };

        let command = if off {
            format!("temperature {KELVIN}")
        } else {
            "identity true".to_string()
        };
        match request(&command) {
            Some(reply) if reply == "ok" => {}
            other => {
                log::warn!("[nightlight] {command}: {other:?}");
                return;
            }
        }

        // Se relee el estado real en vez de asumir el opuesto: el daemon
        // valida la temperatura y puede tener perfiles horarios propios.
        if let Some(off) = filter_off() {
            log::info!(
                "[nightlight] filtro {}",
                if off { "apagado" } else { "encendido" }
            );
            publish(weak, !off);
        }
    });
}

/// Relee el estado del daemon: al arrancar y al abrir el panel, porque el
/// filtro también se puede cambiar desde un atajo de Hyprland.
pub fn refresh(weak: slint::Weak<crate::StatusBarWindow>) {
    thread::spawn(move || {
        if let Some(off) = filter_off() {
            publish(weak, !off);
        }
    });
}

pub struct NightlightController;

impl NightlightController {
    pub fn connect(window: &crate::StatusBarWindow) {
        let weak = window.as_weak();
        window
            .global::<crate::NightlightAdapter>()
            .on_toggle({
                let weak = weak.clone();
                move || toggle(weak.clone())
            });
        refresh(weak);
    }
}
