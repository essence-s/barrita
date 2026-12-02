use crate::app::article::ArticleController;
use crate::app::battery::BatteryController;
use crate::app::bluetooth::BluetoothController;
use crate::app::clock::ClockController;
use crate::app::colorize::ColorizeController;
use crate::app::control_center::ControlCenterController;
use crate::app::media::MediaController;
use crate::app::network::NetworkController;
use crate::app::notification::NotificationController;
use crate::app::osd::OsdController;
use crate::app::screenshot::ScreenshotController;
use crate::app::tray::TrayController;
use crate::app::workspaces::WorkspacesController;
use crate::StatusBarWindow;
use slint_layer_shell::wayland_adapter::WinHandle;

pub fn connect_all(
    window: &StatusBarWindow,
    dock: &crate::Dock,
    hotspot: &crate::DockHotspot,
    dock_handler: WinHandle,
    hotspot_handler: WinHandle,
    ctrl_handler: WinHandle,
    ctrl_weak: slint::Weak<crate::ControlCenter>,
    tray_popup_handler: WinHandle,
    popup_weak: slint::Weak<crate::TrayPopup>,
    tray_backdrop_handler: WinHandle,
    backdrop_weak: slint::Weak<crate::TrayBackdrop>,
    notif_handler: WinHandle,
    notif_weak: slint::Weak<crate::NotificationPopup>,
    osd_handler: WinHandle,
    osd_weak: slint::Weak<crate::OsdPopup>,
) {
    ArticleController::connect(window);
    BatteryController::connect(window);
    // El controller de Bluetooth publica en la ventana del panel (página de
    // dispositivos) y devuelve el canal de acciones al panel.
    let bluetooth = BluetoothController::connect(window, ctrl_weak.clone());
    ClockController::connect(window);
    ColorizeController::connect(window);
    crate::app::dock::DockController::connect(dock, hotspot, dock_handler, hotspot_handler);
    ControlCenterController::connect(window, ctrl_weak, ctrl_handler.clone(), bluetooth);
    MediaController::connect(window);
    NetworkController::connect(window);
    NotificationController::connect(notif_handler, notif_weak);
    OsdController::connect(osd_handler, osd_weak);
    ScreenshotController::connect(window);
    TrayController::connect(
        window,
        tray_popup_handler,
        popup_weak,
        tray_backdrop_handler,
        backdrop_weak,
    );
    WorkspacesController::connect(window);
}
