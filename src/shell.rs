//! Arranque de las surfaces layer-shell y el asa `Ios` que reciben los
//! controllers.
//!
//! Aquí vive todo lo específico de Wayland: tamaños, anclas, márgenes y
//! zonas de input. Los controllers no ven un `WinHandle` suelto por ventana,
//! ven una `Surface<T>` (weak de la ventana + handle) agrupada en `Ios`.

use crate::config::Config;
use crate::{
    ControlCenterBackdrop, Dock, DockHotspot, NotificationPopup, OsdPopup, RecordBackdrop,
    RecordPopup, StatusBarWindow, TrayBackdrop, TrayPopup,
};
use slint::ComponentHandle;
use slint_layer_shell::layer_properties::{LayerAnchor, LayerType, WindowConf};
use slint_layer_shell::wayland_adapter::WinHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

// Ancho lógico del monitor (config.display.width). Lo usan las confs de las
// surfaces, las input regions y la posición del panel; se fija una sola vez
// en `run()` antes de crear el `Shell`.
static SCREEN_WIDTH: AtomicU32 = AtomicU32::new(1366);

pub fn set_screen_width(width: i32) {
    if width > 0 {
        SCREEN_WIDTH.store(width as u32, Ordering::Relaxed);
    }
}

pub fn screen_width() -> u32 {
    SCREEN_WIDTH.load(Ordering::Relaxed)
}

slint_layer_shell::shell! {
    pub struct Shell {
        bar: StatusBarWindow = "barrita" => bar_conf(),
        cc_backdrop: ControlCenterBackdrop = "control-center-backdrop" => cc_backdrop_conf(),
        tray: TrayPopup = "tray-popup" => tray_conf(),
        backdrop: TrayBackdrop = "tray-backdrop" => backdrop_conf(),
        notif: NotificationPopup = "notification-popup" => notif_conf(),
        osd: OsdPopup = "osd-popup" => osd_conf(),
        dock: Dock = "dock" => dock_conf(),
        hotspot: DockHotspot = "dock-hotspot" => hotspot_conf(),
        record_popup: RecordPopup = "record-popup" => record_popup_conf(),
        record_backdrop: RecordBackdrop = "record-backdrop" => record_backdrop_conf(),
    }
    hidden: [tray, backdrop, cc_backdrop, notif, osd, record_popup, record_backdrop]
}

impl Shell {
    /// Input solo sobre el cuerpo de la barra: sin esto el surface se come los
    /// clicks sobre las ventanas (la franja cóncava y todo el alto donde vive
    /// el control center). ControlCenterController suma el rectángulo de la
    /// placa cuando el panel está abierto.
    pub fn apply_input_regions(&self) {
        let width = screen_width() as i32;
        self.bar
            .subtract_input_region(0, 0, width, BAR_HEIGHT + PANEL_HEIGHT as i32);
        self.bar.add_input_region(0, 0, width, BAR_HEIGHT);
    }
}

// Alto del surface = cuerpo (34) + franja de las curvas cóncavas (15) + el
// panel del control center, que vive dentro de esta misma surface para que
// las dos piezas compartan vidrio y blur. La zona exclusiva deja 7px de
// aire: las ventanas arrancan ahí y la curva cae sobre su esquina
// redondeada (transparente).
fn bar_conf() -> WindowConf {
    WindowConf::builder()
        .width(screen_width())
        .height((BAR_HEIGHT + PANEL_HEIGHT as i32) as u32)
        .anchor_1(LayerAnchor::TOP | LayerAnchor::LEFT | LayerAnchor::RIGHT)
        .exclusive_zone(41)
        .layer_type(LayerType::Top)
        .build()
        .unwrap()
}

// Alto del cuerpo de la barra. De ahí para abajo, dentro de la misma
// surface, vive el panel del control center.
pub const BAR_HEIGHT: i32 = 34;

// Tamaño de la región del panel dentro de la surface de la barra (el del
// dashboard). Las páginas de dispositivos se achican animando la placa
// *dentro* de esa región y recortando la input region
// (ControlCenterController).
pub const PANEL_WIDTH: u32 = 800;
pub const PANEL_HEIGHT: u32 = 420;

// Borde izquierdo del panel en coordenadas de pantalla (centrado): la placa
// crece y se achica desde ese borde, así el puntero que está sobre el tile
// sigue dentro cuando la página es más angosta. El backdrop recorta la placa
// en estas coordenadas.
pub fn panel_left() -> i32 {
    (screen_width() as i32 - PANEL_WIDTH as i32) / 2
}
// Distancia al borde superior: el alto de la barra.
pub const PANEL_TOP: i32 = BAR_HEIGHT;

// Backdrop del control center con una página abierta (WiFi o Bluetooth):
// cubre **toda** la pantalla, barra incluida, y solo existe mientras la
// página está abierta. Capa Overlay para quedar por encima de la barra (que
// va en Top): si no, sus clicks no cierran el panel. Como también queda por
// encima del panel, `ControlCenterController::apply_input_region` le recorta
// en la input region el rectángulo de la placa para que los clicks del panel
// la atraviesen.
fn cc_backdrop_conf() -> WindowConf {
    WindowConf::builder()
        .width(screen_width())
        .height(800_u32)
        .anchor_1(LayerAnchor::TOP | LayerAnchor::LEFT | LayerAnchor::RIGHT)
        .margins(0, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap()
}

// Menú del tray anclado arriba-derecha: se coloca junto al icono pulsado
// moviendo solo el margen derecho con `WinHandle::set_margins` (ver
// TrayController). Capa Overlay: el menú tiene que quedar por encima del
// backdrop que captura el click de fuera (ese sí va en Top, como la barra).
// Tamaño inicial; el alto real es el del menú: TrayController llama a
// `WinHandle::set_size` con el alto calculado de los items antes de
// mostrarlo (ver TrayController::menu_height).
fn tray_conf() -> WindowConf {
    WindowConf::builder()
        .width(200_u32)
        .height(200_u32)
        .anchor_1(LayerAnchor::TOP | LayerAnchor::RIGHT)
        .margins(34, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap()
}

// Backdrop del menú del tray: cubre todo menos la barra (margen superior
// 34) y solo existe mientras el menú está abierto. Sin anclar abajo a
// propósito: con TOP|LEFT|RIGHT el surface arranca siempre justo bajo la
// barra y lo que sobresale de la pantalla se recorta.
fn backdrop_conf() -> WindowConf {
    WindowConf::builder()
        .width(screen_width())
        .height(800_u32)
        .anchor_1(LayerAnchor::TOP | LayerAnchor::LEFT | LayerAnchor::RIGHT)
        .margins(34, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Top)
        .build()
        .unwrap()
}

// Menú de grabación: el botón vive en la izquierda, así que el menú se ancla
// arriba-izquierda (x por margen izquierdo, alto por `set_size` al abrirlo).
fn record_popup_conf() -> WindowConf {
    WindowConf::builder()
        .width(260_u32)
        .height(200_u32)
        .anchor_1(LayerAnchor::TOP | LayerAnchor::LEFT)
        .margins(34, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap()
}

// Backdrop del menú de grabación: cubre todo menos la barra y solo existe
// mientras el menú está abierto (cierra con click fuera).
fn record_backdrop_conf() -> WindowConf {
    WindowConf::builder()
        .width(screen_width())
        .height(800_u32)
        .anchor_1(LayerAnchor::TOP | LayerAnchor::LEFT | LayerAnchor::RIGHT)
        .margins(34, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Top)
        .build()
        .unwrap()
}

fn notif_conf() -> WindowConf {
    WindowConf::builder()
        .width(300_u32)
        .height(500_u32)
        .anchor_1(LayerAnchor::TOP | LayerAnchor::RIGHT)
        .margins(38, 0, 0, 8)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap()
}

// Píldora OSD: top-center debajo de la barra, sin zona exclusiva,
// click-through (el controller vacía la input region).
fn osd_conf() -> WindowConf {
    WindowConf::builder()
        .width(190_u32)
        .height(72_u32)
        .anchor_1(LayerAnchor::TOP)
        .margins(42, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap()
}

fn dock_conf() -> WindowConf {
    WindowConf::builder()
        .width(screen_width())
        .height(70_u32)
        .anchor_1(LayerAnchor::BOTTOM)
        .margins(0, 0, 6, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap()
}

// Franja de 4px al borde inferior que despierta el dock.
// Ancho de pantalla: sin input no hay hover que la despierte.
fn hotspot_conf() -> WindowConf {
    WindowConf::builder()
        .width(screen_width())
        .height(4_u32)
        .anchor_1(LayerAnchor::BOTTOM)
        .margins(0, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap()
}

/// Una surface ya spawneada: su `Weak` para escribir globals desde el event
/// loop y su `WinHandle` para mostrarla, ocultarla o redimensionarla.
pub struct Surface<T: ComponentHandle> {
    pub ui: slint::Weak<T>,
    pub handle: WinHandle,
}

impl<T: ComponentHandle> Surface<T> {
    fn new<W>(window: &W, handle: WinHandle) -> Self
    where
        W: std::ops::Deref<Target = T>,
    {
        Self {
            ui: window.as_weak(),
            handle,
        }
    }
}

/// Todo lo que un controller necesita del shell, en un solo argumento:
/// ventanas para leer/escribir globals, handles para gestionar surfaces y
/// la config ya cargada (nada relee el TOML).
pub struct Ios<'a> {
    pub bar: &'a StatusBarWindow,
    /// Surface de la barra: la comparten la barra y el panel, así que su input
    /// region la gestiona ControlCenterController.
    pub bar_handle: WinHandle,
    pub dock: &'a Dock,
    pub dock_handle: WinHandle,
    pub hotspot: &'a DockHotspot,
    pub hotspot_handle: WinHandle,
    pub cc_backdrop: Surface<ControlCenterBackdrop>,
    pub tray: Surface<TrayPopup>,
    pub backdrop: Surface<TrayBackdrop>,
    pub notif: Surface<NotificationPopup>,
    pub osd: Surface<OsdPopup>,
    pub record_popup: Surface<RecordPopup>,
    pub record_backdrop: Surface<RecordBackdrop>,
    pub config: Arc<Config>,
}

impl<'a> Ios<'a> {
    pub fn new(shell: &'a Shell, config: Arc<Config>) -> Self {
        Self {
            bar: &shell.bar,
            bar_handle: shell.bar.get_handler(),
            dock: &shell.dock,
            // El input del dock lo recorta DockController por count
            // (apply_input_for_count): la ventana es de ancho completo.
            dock_handle: shell.dock.get_handler(),
            hotspot: &shell.hotspot,
            hotspot_handle: shell.hotspot.get_handler(),
            cc_backdrop: Surface::new(&shell.cc_backdrop, shell.cc_backdrop.get_handler()),
            tray: Surface::new(&shell.tray, shell.tray.get_handler()),
            backdrop: Surface::new(&shell.backdrop, shell.backdrop.get_handler()),
            notif: Surface::new(&shell.notif, shell.notif.get_handler()),
            osd: Surface::new(&shell.osd, shell.osd.get_handler()),
            record_popup: Surface::new(&shell.record_popup, shell.record_popup.get_handler()),
            record_backdrop: Surface::new(&shell.record_backdrop, shell.record_backdrop.get_handler()),
            config,
        }
    }
}
