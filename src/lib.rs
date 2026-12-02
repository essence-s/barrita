slint::include_modules!();
slint_layer_shell::windows![
    StatusBarWindow,
    ControlCenter,
    TrayPopup,
    TrayBackdrop,
    NotificationPopup,
    OsdPopup,
    Dock,
    DockHotspot
];

mod app;
mod config;
mod hypr;
mod ui;

use slint_layer_shell::{
    run_windows,
    layer_properties::{LayerAnchor, LayerType, WindowConf},
};

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let _cfg = config::load_or_create_config();

    // Alto del surface = cuerpo (34) + franja de las curvas cóncavas (15),
    // para que la curva no quede recortada. La zona exclusiva deja 7px de
    // aire: las ventanas arrancan ahí y la curva cae sobre su esquina
    // redondeada (transparente).
    let bar_conf = WindowConf::builder()
        .width(1366_u32)
        .height(49_u32)
        .anchor_1(LayerAnchor::TOP | LayerAnchor::LEFT | LayerAnchor::RIGHT)
        .exclusive_zone(41)
        .layer_type(LayerType::Top)
        .build()
        .unwrap();

    // Margen superior = alto de la barra (34): con margins(0,...) el surface
    // arranca en y=0, tapa la barra y su TouchArea se come el input de los
    // widgets (el de media incluido) aunque el panel esté cerrado.
    let ctrl_conf = WindowConf::builder()
        .width(800_u32)
        .height(450_u32)
        .anchor_1(LayerAnchor::TOP)
        .margins(34, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Top)
        .build()
        .unwrap();

    // Menú del tray anclado arriba-derecha: se coloca junto al icono pulsado
    // moviendo solo el margen derecho con `WinHandle::set_margins` (ver
    // TrayController). Capa Overlay: el menú tiene que quedar por encima del
    // backdrop que captura el click de fuera (ese sí va en Top, como la barra).
    // Tamaño inicial; el alto real es el del menú: TrayController llama a
    // `WinHandle::set_size` con el alto calculado de los items antes de
    // mostrarlo (ver TrayController::menu_height).
    let popup_conf = WindowConf::builder()
        .width(200_u32)
        .height(200_u32)
        .anchor_1(LayerAnchor::TOP | LayerAnchor::RIGHT)
        .margins(34, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap();

    // Backdrop del menú del tray: cubre todo menos la barra (margen superior
    // 34) y solo existe mientras el menú está abierto. Sin anclar abajo a
    // propósito: con TOP|LEFT|RIGHT el surface arranca siempre justo bajo la
    // barra y lo que sobresale de la pantalla se recorta.
    let backdrop_conf = WindowConf::builder()
        .width(1366_u32)
        .height(800_u32)
        .anchor_1(LayerAnchor::TOP | LayerAnchor::LEFT | LayerAnchor::RIGHT)
        .margins(34, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Top)
        .build()
        .unwrap();

    let notif_conf = WindowConf::builder()
        .width(300_u32)
        .height(500_u32)
        .anchor_1(LayerAnchor::TOP | LayerAnchor::RIGHT)
        .margins(38, 0, 0, 8)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap();

    // Píldora OSD: top-center debajo de la barra, sin zona exclusiva,
    // click-through (el controller vacía la input region).
    let osd_conf = WindowConf::builder()
        .width(190_u32)
        .height(72_u32)
        .anchor_1(LayerAnchor::TOP)
        .margins(42, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap();

    let dock_conf = WindowConf::builder()
        .width(1366_u32)
        .height(70_u32)
        .anchor_1(LayerAnchor::BOTTOM)
        .margins(0, 0, 6, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap();

    // Franja de 4px al borde inferior que despierta el dock.
    // Ancho de pantalla: sin input no hay hover que la despierte.
    let hotspot_conf = WindowConf::builder()
        .width(1366_u32)
        .height(4_u32)
        .anchor_1(LayerAnchor::BOTTOM)
        .margins(0, 0, 0, 0)
        .exclusive_zone(-1)
        .layer_type(LayerType::Overlay)
        .build()
        .unwrap();

    let bar = StatusBarWindowWl::spawn("barrita", bar_conf);

    // Input solo sobre el cuerpo de la barra: sin esto el surface de 49px
    // se come los clicks de los 15px de la franja cóncava sobre las ventanas.
    let bar_handler = bar.get_handler();
    bar_handler.subtract_input_region(0, 0, 1366, 49);
    bar_handler.add_input_region(0, 0, 1366, 34);
    let ctrl = ControlCenterWl::spawn("control-center", ctrl_conf);
    let popup = TrayPopupWl::spawn("tray-popup", popup_conf);
    let backdrop = TrayBackdropWl::spawn("tray-backdrop", backdrop_conf);
    let notif = NotificationPopupWl::spawn("notification-popup", notif_conf);
    let osd = OsdPopupWl::spawn("osd-popup", osd_conf);
    let dock = DockWl::spawn("dock", dock_conf);
    let hotspot = DockHotspotWl::spawn("dock-hotspot", hotspot_conf);
    ctrl.hide();
    popup.hide();
    backdrop.hide();
    notif.hide();
    osd.hide();

    // El input del dock lo recorta DockController por count
    // (apply_input_for_count): la ventana es de ancho completo.
    let dock_handler = dock.get_handler();

    let ctrl_handler = ctrl.get_handler();
    let tray_popup_handler = popup.get_handler();
    let tray_backdrop_handler = backdrop.get_handler();
    let notif_handler = notif.get_handler();
    let osd_handler = osd.get_handler();
    let hotspot_handler = hotspot.get_handler();
    ui::adapters::connect_all(
        &bar,
        &dock,
        &hotspot,
        dock_handler,
        hotspot_handler,
        ctrl_handler,
        ctrl.as_weak(),
        tray_popup_handler,
        popup.as_weak(),
        tray_backdrop_handler,
        backdrop.as_weak(),
        notif_handler,
        notif.as_weak(),
        osd_handler,
        osd.as_weak(),
    );

    run_windows!(windows: [bar, ctrl, popup, backdrop, notif, osd, dock, hotspot])
}
