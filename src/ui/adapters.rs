use crate::app::article::ArticleController;
use crate::app::battery::BatteryController;
use crate::app::bluetooth::BluetoothController;
use crate::app::clock::ClockController;
use crate::app::dock::DockController;
use crate::app::colorize::ColorizeController;
use crate::app::control_center::{CalendarController, ControlCenterController};
use crate::app::media::MediaController;
use crate::app::network::NetworkController;
use crate::app::notification::NotificationController;
use crate::app::osd::OsdController;
use crate::app::screenshot::ScreenshotController;
use crate::app::tray::TrayController;
use crate::app::wifi::WifiController;
use crate::app::workspaces::WorkspacesController;
use crate::shell::Ios;

pub fn connect_all(ios: &Ios) {
    ArticleController::connect(ios.bar);
    BatteryController::connect(ios.bar);
    // El controller de Bluetooth publica en la ventana del panel (página de
    // dispositivos) y devuelve el canal de acciones al panel.
    let bluetooth = BluetoothController::connect(ios.bar, ios.panel.ui.clone());
    // WiFi publica solo en el panel: la barra ya dibuja su estado desde
    // NetworkAdapter (internet real, no radio).
    let wifi = WifiController::connect(ios.panel.ui.clone(), ios.panel.handle.clone());
    ClockController::connect(ios.bar);
    ColorizeController::connect(ios.bar);
    DockController::connect(
        ios.dock,
        ios.hotspot,
        ios.dock_handle.clone(),
        ios.hotspot_handle.clone(),
        ios.config.clone(),
    );
    ControlCenterController::connect(
        ios.bar,
        ios.panel.ui.clone(),
        ios.panel.handle.clone(),
        ios.cc_backdrop.handle.clone(),
        ios.cc_backdrop.ui.clone(),
        bluetooth,
        wifi,
    );
    // Calendario del dashboard: vive solo en la ventana del panel.
    CalendarController::connect(ios.panel.ui.clone());
    // La barra y el reproductor del panel comparten carátula y controles: el
    // global es por-ventana, así que el controller escribe en las dos.
    MediaController::connect(ios.bar, ios.panel.ui.clone());
    NetworkController::connect(ios.bar);
    NotificationController::connect(ios.notif.handle.clone(), ios.notif.ui.clone());
    OsdController::connect(ios.osd.handle.clone(), ios.osd.ui.clone(), ios.config.clone());
    ScreenshotController::connect(ios.bar);
    TrayController::connect(
        ios.bar,
        ios.tray.handle.clone(),
        ios.tray.ui.clone(),
        ios.backdrop.handle.clone(),
        ios.backdrop.ui.clone(),
    );
    WorkspacesController::connect(ios.bar, ios.config.clone());
}
