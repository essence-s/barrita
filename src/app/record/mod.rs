//! Botón de grabación en la barra + menú flotante para elegir qué grabar.
//!
//! Usa `gpu-screen-recorder` del sistema (CLI, sin Flatpak) y `gsr-cli` por
//! socket IPC para parar/pausar. El menú es una layer surface propia con
//! backdrop para cerrar al hacer click fuera, igual que el menú del tray.

use crate::services::publisher::Publisher;
use crate::services::record::{self, RecordTarget};
use slint::ComponentHandle;
use slint_layer_shell::wayland_adapter::WinHandle;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::thread;
use std::time::Duration;

const MENU_WIDTH: i32 = 260;
// Alto de la barra: el popup cuelga justo debajo de ella.
const POPUP_TOP: i32 = 34;
const SCREEN_GAP: i32 = 4;
const POPUP_MAX_HEIGHT: i32 = 480;
// Mismas medidas que el VerticalLayout de popup.slint. Si cambia el layout,
// cambian estas constantes (igual que en el menú del tray).
const MENU_ROW: i32 = 28;
const MENU_SEPARATOR: i32 = 1;
const MENU_SPACING: i32 = 2;
const MENU_PADDING: i32 = 4;

const ACTION_SCREEN: i32 = 1;
const ACTION_REGION: i32 = 3;
const ACTION_PORTAL: i32 = 4;
const ACTION_PAUSE: i32 = 5;
const ACTION_STOP: i32 = 6;

const POLL_INTERVAL: Duration = Duration::from_millis(800);

thread_local! {
    // `WinHandle` no es Send: se guarda en el hilo de UI y los closures de
    // callbacks/event-loop lo toman de acá (mismo patrón que el tray).
    static HANDLES: RefCell<Option<(WinHandle, WinHandle)>> = const { RefCell::new(None) };
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

fn hide_menu() {
    if !OPEN.with(|o| o.replace(false)) {
        return;
    }
    let handles = HANDLES.with(|h| h.borrow().clone());
    if let Some((popup, backdrop)) = handles {
        popup.hide();
        backdrop.hide();
    }
}

fn item(id: i32, label: impl Into<slint::SharedString>, enabled: bool) -> crate::RecordMenuItem {
    crate::RecordMenuItem {
        id,
        label: label.into(),
        enabled,
        is_separator: false,
        is_checked: false,
    }
}

fn separator() -> crate::RecordMenuItem {
    crate::RecordMenuItem {
        id: 0,
        label: "".into(),
        enabled: false,
        is_separator: true,
        is_checked: false,
    }
}

fn build_items(recording: bool, paused: bool) -> Vec<crate::RecordMenuItem> {
    let mut items = Vec::new();
    if recording {
        items.push(item(
            ACTION_PAUSE,
            if paused { "Reanudar" } else { "Pausar" },
            true,
        ));
        items.push(separator());
        items.push(item(ACTION_STOP, "Detener grabación", true));
        return items;
    }

    items.push(item(ACTION_SCREEN, "Pantalla completa", true));
    items.push(item(ACTION_REGION, "Región…", true));
    // En Wayland gpu-screen-recorder no acepta el ID de una ventana: el
    // portal (xdg-desktop-portal-hyprland) captura el buffer de la ventana
    // elegida y la sigue aunque la cubras o cambies de app.
    items.push(item(ACTION_PORTAL, "Ventana (portal)…", true));
    items
}

// Mismo cálculo que el VerticalLayout de popup.slint, acotado al alto máximo.
fn menu_height(items: &[crate::RecordMenuItem]) -> i32 {
    if items.is_empty() {
        return MENU_ROW + MENU_PADDING * 2;
    }
    let rows: i32 = items
        .iter()
        .map(|it| if it.is_separator { MENU_SEPARATOR } else { MENU_ROW })
        .sum();
    let gaps = MENU_SPACING * (items.len() as i32 - 1);
    (rows + gaps + MENU_PADDING * 2).clamp(MENU_ROW, POPUP_MAX_HEIGHT)
}

fn show_menu(
    weak: &slint::Weak<crate::StatusBarWindow>,
    popup_weak: &slint::Weak<crate::RecordPopup>,
    icon_x: f32,
    recording: bool,
    paused: bool,
) {
    let Some(window) = weak.upgrade() else { return };
    let Some(popup) = popup_weak.upgrade() else { return };
    let handles = HANDLES.with(|h| h.borrow().clone());
    let Some((popup_handler, backdrop_handler)) = handles else {
        return;
    };

    let items = build_items(recording, paused);
    let height = menu_height(&items);

    // Anclado TOP|LEFT: `left` es la distancia al borde izquierdo de la
    // pantalla, así el borde izquierdo del menú cae sobre el del botón
    // pulsado (el botón vive en la izquierda de la barra).
    let scale = window.window().scale_factor();
    let screen_w = (window.window().size().width as f32 / scale) as i32;
    let left = (icon_x.round() as i32).clamp(
        SCREEN_GAP,
        (screen_w - MENU_WIDTH - SCREEN_GAP).max(SCREEN_GAP),
    );
    popup_handler.set_margins(POPUP_TOP, 0, 0, left);

    let model = Rc::new(slint::VecModel::from(items));
    popup
        .global::<crate::RecordAdapter>()
        .set_menu_items(model.into());
    popup.set_menu_height(height as f32);
    popup.set_render_trigger(popup.get_render_trigger() + 1);
    popup_handler.set_size(MENU_WIDTH as u32, height as u32);

    // Primero el backdrop, si no queda un frame con el menú y sin click-fuera.
    OPEN.with(|o| o.set(true));
    backdrop_handler.show_again();
    popup_handler.show_again();
}

fn start_and_notify(target: RecordTarget) {
    match record::start(&target) {
        Ok(path) => {
            log::info!("[record] grabando en {}", path.display());
            record::notify("GPU Screen Recorder", "Grabando…");
        }
        Err(e) => {
            log::warn!("[record] start: {e}");
            record::notify("GPU Screen Recorder", &format!("No se pudo grabar: {e}"));
        }
    }
}

pub struct RecordController;

impl RecordController {
    pub fn connect(
        window: &crate::StatusBarWindow,
        popup_handler: WinHandle,
        popup_weak: slint::Weak<crate::RecordPopup>,
        backdrop_handler: WinHandle,
        backdrop_weak: slint::Weak<crate::RecordBackdrop>,
    ) {
        HANDLES.with(|h| {
            *h.borrow_mut() = Some((popup_handler.clone(), backdrop_handler.clone()));
        });

        let weak = window.as_weak();
        let adapter = window.global::<crate::RecordAdapter>();

        // Click en el botón de la barra: abre o cierra el menú.
        let w = weak.clone();
        let pw = popup_weak.clone();
        adapter.on_menu_requested(move |icon_x: f32, _icon_width: f32| {
            if OPEN.with(|o| o.get()) {
                hide_menu();
                return;
            }
            let (recording, paused) = w
                .upgrade()
                .map(|win| {
                    let a = win.global::<crate::RecordAdapter>();
                    (a.get_recording(), a.get_paused())
                })
                .unwrap_or((false, false));
            show_menu(&w, &pw, icon_x, recording, paused);
        });

        // Click fuera del menú (en el backdrop): cerrar.
        if let Some(backdrop) = backdrop_weak.upgrade() {
            backdrop
                .global::<crate::RecordBackdropAdapter>()
                .on_clicked(|| hide_menu());
        }

        // Selección de una opción: el callback vive en el global del popup.
        if let Some(popup) = popup_weak.upgrade() {
            let w = weak.clone();
            popup
                .global::<crate::RecordAdapter>()
                .on_menu_item_selected(move |id: i32| {
                    hide_menu();
                    match id {
                        ACTION_SCREEN => {
                            thread::spawn(|| start_and_notify(RecordTarget::Screen));
                        }
                        ACTION_REGION => {
                            thread::spawn(|| match record::slurp_region() {
                                Ok(region) => {
                                    start_and_notify(RecordTarget::Region(region))
                                }
                                Err(e) if e == "selección cancelada" => {
                                    log::info!("[record] región cancelada");
                                }
                                Err(e) => {
                                    log::warn!("[record] slurp: {e}");
                                    record::notify(
                                        "GPU Screen Recorder",
                                        &format!("No se pudo seleccionar la región: {e}"),
                                    );
                                }
                            });
                        }
                        ACTION_PORTAL => {
                            thread::spawn(|| start_and_notify(RecordTarget::Portal));
                        }
                        ACTION_PAUSE => {
                            let w = w.clone();
                            thread::spawn(move || match record::toggle_pause() {
                                Ok(()) => {
                                    let _ = slint::invoke_from_event_loop(move || {
                                        if let Some(win) = w.upgrade() {
                                            let a = win.global::<crate::RecordAdapter>();
                                            a.set_paused(!a.get_paused());
                                        }
                                    });
                                }
                                Err(e) => {
                                    log::warn!("[record] pausa: {e}");
                                    record::notify(
                                        "GPU Screen Recorder",
                                        &format!("No se pudo pausar: {e}"),
                                    );
                                }
                            });
                        }
                        ACTION_STOP => {
                            thread::spawn(|| match record::stop() {
                                Ok(path) if !path.is_empty() => {
                                    log::info!("[record] guardado en {path}");
                                    record::notify(
                                        "GPU Screen Recorder",
                                        &format!("Grabación guardada en {path}"),
                                    );
                                }
                                Ok(_) => {
                                    log::info!("[record] grabación detenida");
                                    record::notify(
                                        "GPU Screen Recorder",
                                        "Grabación detenida",
                                    );
                                }
                                Err(e) => {
                                    log::warn!("[record] stop: {e}");
                                    record::notify(
                                        "GPU Screen Recorder",
                                        &format!("No se pudo detener: {e}"),
                                    );
                                }
                            });
                        }
                        other => log::warn!("[record] acción desconocida {other}"),
                    }
                });
        }

        // Estado: `gsr-cli status` cada POLL_INTERVAL, publicado con el
        // Publisher (un solo aviso en vuelo). Si el socket no existe ni se
        // lanza el proceso, así en reposo el costo es mínimo.
        let publisher = Publisher::new(move |recording: bool| {
            if let Some(win) = weak.upgrade() {
                let a = win.global::<crate::RecordAdapter>();
                a.set_recording(recording);
                if !recording {
                    a.set_paused(false);
                }
            }
        });
        thread::spawn(move || {
            let mut last: Option<bool> = None;
            loop {
                let recording = record::is_recording();
                if last != Some(recording) {
                    log::info!(
                        "[record] {}",
                        if recording { "grabando" } else { "detenido" }
                    );
                    last = Some(recording);
                    publisher.publish(recording);
                }
                thread::sleep(POLL_INTERVAL);
            }
        });
    }
}
