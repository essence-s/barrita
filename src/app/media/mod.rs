use crate::services::publisher::Publisher;
use dbus::ffidisp::{BusType, Connection, ConnectionItem};
use mpris::{PlaybackStatus, PlayerFinder};
use slint::ComponentHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

/// Snapshot completo del player activo. Sirve para hacer diff y solo
/// tocar la UI cuando algo realmente cambió (título, artista o estado).
#[derive(Clone, PartialEq, Eq, Default)]
struct MediaState {
    has_player: bool,
    status: String,
    title: String,
    artist: String,
    art_url: String,
}

impl MediaState {
    fn empty() -> Self {
        Self {
            has_player: false,
            status: "stopped".into(),
            title: "Sin música".into(),
            artist: String::new(),
            art_url: String::new(),
        }
    }
}

/// Lee el player activo (Playing > Paused > con track > primero).
/// `find_active` ya implementa esa prioridad, que es justo lo que se
/// quiere con múltiples apps de audio (Spotify + Firefox + VLC...).
fn read_active(finder: &PlayerFinder) -> MediaState {
    let player = match finder.find_active() {
        Ok(p) => p,
        Err(_) => return MediaState::empty(),
    };

    let metadata = player.get_metadata().ok();
    let (title, artist, art_url) = match metadata.as_ref() {
        Some(m) => (
            m.title().map(|s| s.to_string()).unwrap_or_default(),
            m.artists()
                .and_then(|a| a.first().copied())
                .map(|s| s.to_string())
                .unwrap_or_default(),
            m.art_url().map(|s| s.to_string()).unwrap_or_default(),
        ),
        None => (String::new(), String::new(), String::new()),
    };

    let (has_player, status) = match player.get_playback_status() {
        Ok(PlaybackStatus::Playing) => (true, "playing"),
        Ok(PlaybackStatus::Paused) => (true, "paused"),
        _ => (true, "stopped"),
    };

    // Player existe pero sin metadata ni reproducción: mostrar estado vacío
    // en vez de strings vacíos que parpadean.
    if title.is_empty() && artist.is_empty() && status == "stopped" {
        return MediaState::empty();
    }

    MediaState {
        has_player,
        status: status.into(),
        title,
        artist,
        art_url,
    }
}

/// Decide si una señal D-Bus merece re-leer el estado.
/// - NameOwnerChanged (namespace MPRIS): aparece/desaparece un player.
/// - PropertiesChanged en Player: metadata o estado. Se filtran TrackList
///   y otras interfaces para no consultar en cambios de volumen/seek.
fn should_refresh(msg: &dbus::Message) -> bool {
    let member: String = msg.member().map(|m| m.to_string()).unwrap_or_default();
    let iface: String = msg.interface().map(|i| i.to_string()).unwrap_or_default();

    if member == "NameOwnerChanged" && iface == "org.freedesktop.DBus" {
        return true;
    }

    if member == "PropertiesChanged" && iface == "org.freedesktop.DBus.Properties" {
        // arg0 = interfaz que cambió ("org.mpris.MediaPlayer2.Player", ...)
        match msg.get1::<String>() {
            Some(changed_iface) => {
                return changed_iface == "org.mpris.MediaPlayer2.Player";
            }
            // Si no se puede parsear, refrescar por seguridad.
            None => return true,
        }
    }

    false
}

/// Refresca una vez y pushea a UI solo si cambió. Retorna el estado actual
/// para que el llamador gestione la carátula por separado.
fn refresh_if_changed(
    finder: &PlayerFinder,
    publisher: &Publisher<MediaState>,
    last: &mut MediaState,
    initialized: &mut bool,
) -> MediaState {
    let current = read_active(finder);
    if !*initialized || current != *last {
        *last = current.clone();
        *initialized = true;
        log::info!(
            "[media] {} — {} | {}",
            if current.has_player {
                current.status.as_str()
            } else {
                "sin player"
            },
            current.artist,
            current.title
        );
        publisher.publish(current.clone());
    }
    current
}

/// Aplica la carátula a las dos ventanas que la muestran: la barra y el
/// reproductor del panel. Corre dentro del event-loop, así el `slint::Image`
/// se construye una sola vez y se clona para cada global (una imagen 192px
/// difuminada sirve de fondo en ambas: no se decodifica dos veces).
fn apply_cover(
    bar: &slint::Weak<crate::StatusBarWindow>,
    panel: &slint::Weak<crate::ControlCenter>,
    cover: Option<crate::ui::image::Cover>,
) {
    let (sharp, blurred) = match cover {
        Some(cover) => (
            Some(crate::ui::image::rgba_to_slint_image(
                cover.sharp, cover.width, cover.height,
            )),
            Some(crate::ui::image::rgba_to_slint_image(
                cover.blurred,
                cover.width,
                cover.height,
            )),
        ),
        None => (None, None),
    };
    if let Some(window) = bar.upgrade() {
        set_cover(
            &window.global::<crate::MediaAdapter>(),
            sharp.as_ref(),
            blurred.as_ref(),
        );
    }
    if let Some(window) = panel.upgrade() {
        set_cover(
            &window.global::<crate::MediaAdapter>(),
            sharp.as_ref(),
            blurred.as_ref(),
        );
    }
}

fn set_cover(
    adapter: &crate::MediaAdapter,
    sharp: Option<&slint::Image>,
    blurred: Option<&slint::Image>,
) {
    match (sharp, blurred) {
        (Some(sharp), Some(blurred)) => {
            adapter.set_cover_sharp(sharp.clone());
            adapter.set_cover(blurred.clone());
            adapter.set_has_cover(true);
        }
        _ => adapter.set_has_cover(false),
    }
}

/// Carga la carátula en un thread aparte (red + decode + blur) y la pushea
/// solo si sigue vigente (evita races al saltar de canción rápido).
/// Solo se llama cuando cambia la URL, nunca en idle.
fn spawn_cover_load(
    bar: &slint::Weak<crate::StatusBarWindow>,
    panel: &slint::Weak<crate::ControlCenter>,
    generation: &Arc<AtomicU64>,
    url: String,
) {
    // Bumpeo siempre: invalida loaders en vuelo de la canción anterior.
    let cur = generation.fetch_add(1, Ordering::Relaxed) + 1;

    if url.is_empty() {
        let (bar, panel) = (bar.clone(), panel.clone());
        let _ = slint::invoke_from_event_loop(move || apply_cover(&bar, &panel, None));
        return;
    }

    let (bar, panel) = (bar.clone(), panel.clone());
    let g = generation.clone();
    thread::spawn(move || {
        // Píxeles crudos (`Vec` sí es `Send`); el `slint::Image` se
        // construye dentro del event-loop como hace el tray.
        let cover = crate::ui::image::load_cover(&url);
        if g.load(Ordering::Relaxed) != cur {
            return;
        }
        let _ = slint::invoke_from_event_loop(move || apply_cover(&bar, &panel, cover));
    });
}

fn control_action(action: &str) {
    let action = action.to_string();
    // D-Bus bloquea (hasta ~500ms): nunca en el hilo UI de Slint.
    thread::spawn(move || {
        let finder = match PlayerFinder::new() {
            Ok(f) => f,
            Err(e) => {
                log::warn!("[media] control {action}: sin D-Bus: {e}");
                return;
            }
        };
        let player = match finder.find_active() {
            Ok(p) => p,
            Err(_) => {
                log::debug!("[media] control {action}: sin player activo");
                return;
            }
        };
        let res = match action.as_str() {
            "play-pause" => player.play_pause(),
            "next" => player.next(),
            "previous" => player.previous(),
            _ => return,
        };
        if let Err(e) = res {
            log::warn!("[media] control {action} falló: {e}");
        }
    });
}

fn wire_player(adapter: crate::MediaAdapter) {
    adapter.on_play_pause(|| control_action("play-pause"));
    adapter.on_next(|| control_action("next"));
    adapter.on_previous(|| control_action("previous"));
}

fn apply_state(adapter: &crate::MediaAdapter, state: &MediaState) {
    adapter.set_has_player(state.has_player);
    adapter.set_status(state.status.as_str().into());
    adapter.set_title(state.title.as_str().into());
    adapter.set_artist(state.artist.as_str().into());
}

pub struct MediaController;

impl MediaController {
    pub fn connect(window: &crate::StatusBarWindow, panel: slint::Weak<crate::ControlCenter>) {
        // Los globals son por-ventana: el reproductor del panel necesita sus
        // propios callbacks; registrar solo los de la barra deja sus botones
        // sin acción.
        wire_player(window.global::<crate::MediaAdapter>());
        if let Some(panel) = panel.upgrade() {
            wire_player(panel.global::<crate::MediaAdapter>());
        }

        let bar = window.as_weak();
        let publisher = {
            let bar = bar.clone();
            let panel = panel.clone();
            Publisher::new(move |state: MediaState| {
                if let Some(window) = bar.upgrade() {
                    apply_state(&window.global::<crate::MediaAdapter>(), &state);
                }
                if let Some(window) = panel.upgrade() {
                    apply_state(&window.global::<crate::MediaAdapter>(), &state);
                }
            })
        };

        thread::spawn(move || loop {
            let conn = match Connection::get_private(BusType::Session) {
                Ok(c) => c,
                Err(e) => {
                    log::error!("[media] D-Bus connection failed: {e}");
                    thread::sleep(Duration::from_secs(5));
                    continue;
                }
            };

            if let Err(e) = conn.add_match(
                "interface='org.freedesktop.DBus',\
                 member='NameOwnerChanged',\
                 arg0namespace='org.mpris.MediaPlayer2'",
            ) {
                log::error!("[media] add_match NameOwnerChanged failed: {e}");
                thread::sleep(Duration::from_secs(5));
                continue;
            }

            if let Err(e) = conn.add_match(
                "interface='org.freedesktop.DBus.Properties',\
                 member='PropertiesChanged',\
                 path='/org/mpris/MediaPlayer2'",
            ) {
                log::error!("[media] add_match PropertiesChanged failed: {e}");
                thread::sleep(Duration::from_secs(5));
                continue;
            }

            // Segunda conexión (interna del finder) solo para queries.
            // Como ya no hay polling, su coste en idle es cero.
            let finder = match PlayerFinder::new() {
                Ok(f) => f,
                Err(e) => {
                    log::warn!("[media] D-Bus finder failed: {e}");
                    thread::sleep(Duration::from_secs(5));
                    continue;
                }
            };

            // Sync inicial: la barra muestra el estado real al arrancar.
            let mut last = MediaState::default();
            let mut initialized = false;
            let generation = Arc::new(AtomicU64::new(0));
            let mut last_art = String::new();
            let current = refresh_if_changed(&finder, &publisher, &mut last, &mut initialized);
            if current.art_url != last_art {
                last_art = current.art_url.clone();
                spawn_cover_load(&bar, &panel, &generation, current.art_url);
            }

            log::info!("[media] escuchando eventos MPRIS (sin polling)");

            // `iter(-1)` bloquea indefinido en libdbus hasta que llega
            // una señal: 0 wakeups/CPU en idle, a diferencia de `iter(1000)`
            // que despertaba cada segundo aunque no hubiera cambios.
            for item in conn.iter(-1) {
                if let ConnectionItem::Signal(msg) = &item
                    && should_refresh(msg)
                {
                    let current =
                        refresh_if_changed(&finder, &publisher, &mut last, &mut initialized);
                    if current.art_url != last_art {
                        last_art = current.art_url.clone();
                        spawn_cover_load(&bar, &panel, &generation, current.art_url);
                    }
                }
                // Nothing/MethodReturn/etc: ignorar sin consultar D-Bus.
            }

            log::info!("[media] D-Bus connection lost, reconnecting...");
            thread::sleep(Duration::from_secs(1));
        });
    }
}
