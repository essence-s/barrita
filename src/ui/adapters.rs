use crate::app::battery::BatteryController;
use crate::app::bluetooth::BluetoothController;
use crate::app::clock::ClockController;
use crate::app::dock::DockController;
use crate::app::colorize::ColorizeController;
use crate::app::control_center::{CalendarController, ControlCenterController};
use crate::app::media::MediaController;
use crate::app::network::NetworkController;
use crate::app::nightlight::NightlightController;
use crate::app::notification::NotificationController;
use crate::app::osd::OsdController;
use crate::app::record::RecordController;
use crate::app::tray::TrayController;
use crate::app::wifi::WifiController;
use crate::app::workspaces::WorkspacesController;
use crate::shell::Ios;
use slint::ComponentHandle;

pub fn connect_all(ios: &Ios) {
    // Ancho configurado en todas las ventanas de ancho completo: los globals
    // de Slint son por-window.
    let width = ios.config.display.width as f32;
    ios.bar.global::<crate::ScreenInfo>().set_width(width);
    ios.dock.global::<crate::ScreenInfo>().set_width(width);
    ios.hotspot.global::<crate::ScreenInfo>().set_width(width);
    if let Some(window) = ios.cc_backdrop.ui.upgrade() {
        window.global::<crate::ScreenInfo>().set_width(width);
    }
    if let Some(window) = ios.backdrop.ui.upgrade() {
        window.global::<crate::ScreenInfo>().set_width(width);
    }

    BatteryController::connect(ios.bar);
    // El controller de Bluetooth publica en la ventana de la barra (la página
    // de dispositivos vive ahí) y devuelve el canal de acciones al panel.
    let bluetooth = BluetoothController::connect(ios.bar, ios.bar.as_weak());
    // WiFi publica solo en la página del panel: la barra ya dibuja su estado
    // desde NetworkAdapter (internet real, no radio).
    let wifi = WifiController::connect(ios.bar.as_weak(), ios.bar_handle.clone());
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
        ios.bar_handle.clone(),
        ios.cc_backdrop.handle.clone(),
        ios.cc_backdrop.ui.clone(),
        bluetooth,
        wifi,
    );
    // Calendario del dashboard: ahora vive en la misma ventana que la barra.
    CalendarController::connect(ios.bar.as_weak());
    // La barra y el reproductor del panel son la misma ventana y comparten el
    // global de media (carátula y controles).
    MediaController::connect(ios.bar);
    NetworkController::connect(ios.bar);
    // Filtro de luz cálida: solo estado + toggle, sin página propia.
    NightlightController::connect(ios.bar);
    NotificationController::connect(ios.notif.handle.clone(), ios.notif.ui.clone());
    OsdController::connect(ios.osd.handle.clone(), ios.osd.ui.clone(), ios.config.clone());
    RecordController::connect(
        ios.bar,
        ios.record_popup.handle.clone(),
        ios.record_popup.ui.clone(),
        ios.record_backdrop.handle.clone(),
        ios.record_backdrop.ui.clone(),
    );
    TrayController::connect(
        ios.bar,
        ios.tray.handle.clone(),
        ios.tray.ui.clone(),
        ios.backdrop.handle.clone(),
        ios.backdrop.ui.clone(),
    );
    WorkspacesController::connect(ios.bar, ios.config.clone());
}
