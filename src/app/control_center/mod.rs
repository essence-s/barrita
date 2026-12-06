mod calendar;

pub use calendar::CalendarController;

use crate::app::bluetooth::BluetoothHandle;
use crate::app::wifi::WifiHandle;
use crate::shell::{PANEL_HEIGHT, PANEL_LEFT, PANEL_TOP, PANEL_WIDTH};
use slint::ComponentHandle;
use slint_layer_shell::wayland_adapter::WinHandle;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::thread::LocalKey;
use std::time::Duration;

// Dwell antes de abrir por hover: si el puntero solo pasa de camino a otro
// widget de la barra, el panel no llega a abrirse.
const HOVER_DWELL: Duration = Duration::from_millis(120);
// Gracia al salir: el panel arranca justo debajo de la barra, así que hay
// que dar tiempo a cruzar desde el widget hasta el panel. Corta a propósito:
// al dejar el hover la reacción tiene que sentirse inmediata.
const LEAVE_GRACE: Duration = Duration::from_millis(130);
// Mostrar el surface y recién después marcar is-open: la animación arranca
// desde arriba en vez de aparecer ya abierta.
const SHOW_DELAY: Duration = Duration::from_millis(16);
// Igual al `animate y` de salida del .slint (130ms): ocultar cuando
// terminó de subir.
const HIDE_DELAY: Duration = Duration::from_millis(140);

thread_local! {
    static HIDE_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    static OPEN_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    static HOVER_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    static RESIZE_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

fn stop(timer: &'static LocalKey<RefCell<Option<slint::Timer>>>) {
    timer.with(|t| *t.borrow_mut() = None);
}

fn start(
    timer: &'static LocalKey<RefCell<Option<slint::Timer>>>,
    delay: Duration,
    callback: impl FnMut() + 'static,
) {
    timer.with(|t| {
        let new_timer = slint::Timer::default();
        new_timer.start(slint::TimerMode::SingleShot, delay, callback);
        *t.borrow_mut() = Some(new_timer);
    });
}

struct Panel {
    open: Cell<bool>,
    visible: Cell<bool>,
    handler: WinHandle,
    // Backdrop que captura el click de fuera mientras hay una página abierta.
    backdrop: WinHandle,
    backdrop_visible: Cell<bool>,
    // Último hueco recortado al backdrop (rect de la placa, en coordenadas
    // de pantalla) para poder taparlo antes de abrir el nuevo.
    backdrop_hole: Cell<(i32, i32, i32, i32)>,
    weak: slint::Weak<crate::ControlCenter>,
    bluetooth: BluetoothHandle,
    wifi: WifiHandle,
}

impl Panel {
    /// Los globals son por-window: `is-open` va a la instancia del panel,
    /// que es la que anima el contenido.
    fn set_open(&self, value: bool) {
        if let Some(window) = self.weak.upgrade() {
            window
                .global::<crate::ControlCenterAdapter>()
                .set_is_open(value);
        }
    }

    /// `picker` también vive en la instancia del panel. Abrir o cerrar una
    /// página enciende el backdrop del click fuera: el dashboard se sigue
    /// cerrando por hover, las páginas no.
    fn set_picker(&self, name: &str) {
        if let Some(window) = self.weak.upgrade() {
            window
                .global::<crate::ControlCenterAdapter>()
                .set_picker(name.into());
        }
        if name.is_empty() {
            self.hide_backdrop();
        } else {
            stop(&HOVER_TIMER);
            self.show_backdrop();
        }
    }

    /// Página de dispositivos abierta (WiFi o Bluetooth).
    fn page_open(&self) -> bool {
        self.weak.upgrade().is_some_and(|window| {
            !window
                .global::<crate::ControlCenterAdapter>()
                .get_picker()
                .is_empty()
        })
    }

    /// Solo con el panel visible: el backdrop va en la capa Top y el panel en
    /// Overlay, así el click sobre la placa llega al panel y el resto acá.
    fn show_backdrop(&self) {
        if !self.visible.get() || self.backdrop_visible.replace(true) {
            return;
        }
        self.backdrop.show_again();
    }

    fn hide_backdrop(&self) {
        if !self.backdrop_visible.replace(false) {
            return;
        }
        self.backdrop.hide();
    }

    /// La surface mide siempre `PANEL_WIDTH`x`PANEL_HEIGHT` (redimensionarla
    /// desmapea el buffer y el puntero pierde el hover). La placa se achica
    /// animada dentro de la surface y aquí se recorta la input region al
    /// tamaño objetivo, si no el área transparente se come los clicks.
    /// También abre el mismo hueco en el backdrop que va encima del panel.
    fn apply_input_region(&self) {
        let Some(window) = self.weak.upgrade() else {
            return;
        };
        let width = window.get_target_width().round().max(1.0) as i32;
        let height = window.get_target_height().round().max(1.0) as i32;
        // La placa va centrada en el surface (`plate-x` en el .slint): misma
        // cuenta acá, si no el recorte queda corrido media placa y los clicks
        // sobre la placa caen en el backdrop.
        let offset_x = (PANEL_WIDTH as i32 - width) / 2;
        self.handler
            .subtract_input_region(0, 0, PANEL_WIDTH as i32, PANEL_HEIGHT as i32);
        self.handler.add_input_region(offset_x, 0, width, height);

        // El backdrop va por encima del panel (Overlay y creado después): se
        // le recorta la placa para que los clicks del panel la atraviesen y
        // todo lo demás (barra incluida) caiga en el backdrop y cierre.
        let (old_x, old_y, old_w, old_h) = self.backdrop_hole.get();
        if old_w > 0 && old_h > 0 {
            self.backdrop.add_input_region(old_x, old_y, old_w, old_h);
        }
        let hole_x = PANEL_LEFT + offset_x;
        self.backdrop
            .subtract_input_region(hole_x, PANEL_TOP, width, height);
        self.backdrop_hole.set((hole_x, PANEL_TOP, width, height));
    }

    /// Abrir una página cambia el tamaño objetivo varias veces en el mismo
    /// frame (el global de la página nace con su mínimo y el `init` ya trae el
    /// real, y el escaneo puede sumar filas). Se aplica una sola vez y cuando
    /// la animación de la placa (160ms) ya terminó, así el área clickeable es
    /// la que se ve.
    fn schedule_resize(self: &Rc<Self>) {
        let me = self.clone();
        start(&RESIZE_TIMER, Duration::from_millis(180), move || {
            me.apply_input_region();
        });
    }

    /// Cerrar la página vuelve al dashboard y corta lo que no debe quedar
    /// vivo: el descubrimiento de Bluetooth (gasta batería y no termina solo)
    /// y el editor de contraseña de WiFi (texto en claro + teclado capturado).
    fn reset_picker(&self) {
        self.bluetooth.set_scan(false);
        self.wifi.cancel_editor();
        self.handler.remove_focus();
        self.set_picker("");
    }

    fn open(self: &Rc<Self>) {
        if self.open.replace(true) {
            return;
        }
        stop(&HIDE_TIMER);
        stop(&HOVER_TIMER);

        let me = self.clone();
        start(&OPEN_TIMER, SHOW_DELAY, move || {
            // Área interactiva al día antes de mapear: los datos pueden haber
            // cambiado con el panel oculto.
            me.apply_input_region();
            me.handler.show_again();
            me.visible.set(true);
            me.set_open(true);
        });
    }

    fn close(self: &Rc<Self>) {
        if !self.open.replace(false) {
            return;
        }
        stop(&HOVER_TIMER);
        stop(&OPEN_TIMER);
        self.hide_backdrop();
        self.reset_picker();
        self.set_open(false);

        // Si el show todavía no ocurrió, no hay surface que ocultar.
        if !self.visible.replace(false) {
            return;
        }
        let me = self.clone();
        start(&HIDE_TIMER, HIDE_DELAY, move || me.handler.hide());
    }

    fn toggle(self: &Rc<Self>) {
        if self.open.get() {
            self.close();
        } else {
            self.open();
        }
    }

    /// Hover sobre el widget de media: abre después del dwell.
    /// También cancela un cierre pendiente si el puntero vuelve.
    fn schedule_open(self: &Rc<Self>) {
        stop(&HOVER_TIMER);
        if self.open.get() {
            return;
        }
        let me = self.clone();
        start(&HOVER_TIMER, HOVER_DWELL, move || me.open());
    }

    /// Salida del widget o del panel: cierra con gracia. Con una página
    /// abierta no se cierra por hover (ahí se elige red y se escribe la
    /// contraseña): el cierre lo decide un click fuera, en el backdrop.
    fn schedule_close(self: &Rc<Self>) {
        stop(&HOVER_TIMER);
        if !self.open.get() || self.page_open() {
            return;
        }
        let me = self.clone();
        start(&HOVER_TIMER, LEAVE_GRACE, move || me.close());
    }

    fn keep_open(&self) {
        stop(&HOVER_TIMER);
    }
}

pub struct ControlCenterController;

impl ControlCenterController {
    pub fn connect(
        window: &crate::StatusBarWindow,
        ctrl_weak: slint::Weak<crate::ControlCenter>,
        ctrl_handler: WinHandle,
        backdrop_handler: WinHandle,
        backdrop_weak: slint::Weak<crate::ControlCenterBackdrop>,
        bluetooth: BluetoothHandle,
        wifi: WifiHandle,
    ) {
        let adapter = window.global::<crate::ControlCenterAdapter>();
        let media = window.global::<crate::MediaAdapter>();

        let panel = Rc::new(Panel {
            open: Cell::new(false),
            visible: Cell::new(false),
            handler: ctrl_handler,
            backdrop: backdrop_handler,
            backdrop_visible: Cell::new(false),
            backdrop_hole: Cell::new((0, 0, 0, 0)),
            weak: ctrl_weak.clone(),
            bluetooth,
            wifi,
        });

        // Click fuera de la placa con una página abierta: cerrar el panel.
        if let Some(backdrop) = backdrop_weak.upgrade() {
            let p = panel.clone();
            backdrop
                .global::<crate::ControlCenterBackdropAdapter>()
                .on_clicked(move || {
                    log::debug!("[control-center] click en el backdrop");
                    p.close();
                });
        }

        // Click: sigue funcionando como toggle además del hover.
        let p = panel.clone();
        adapter.on_toggle_control_center(move || p.toggle());

        let p = panel.clone();
        media.on_hover_enter(move || p.schedule_open());

        let p = panel.clone();
        media.on_hover_leave(move || p.schedule_close());

        // Los callbacks que dispara el panel se registran en la instancia del
        // panel: un global es por-window, el de la barra nunca los recibe.
        let p = panel;
        if let Some(ctrl) = ctrl_weak.upgrade() {
            let adapter = ctrl.global::<crate::ControlCenterAdapter>();

            let panel = p.clone();
            adapter.on_panel_hover(move |inside: bool| {
                if inside {
                    panel.keep_open();
                } else {
                    panel.schedule_close();
                }
            });

            let panel = p.clone();
            adapter.on_open_picker(move |name: slint::SharedString| {
                panel.set_picker(name.as_str());
                match name.as_str() {
                    "bluetooth" => panel.bluetooth.set_scan(true),
                    // La lista de redes viene de la caché de NM: se pide un
                    // escaneo fresco al entrar.
                    "wifi" => panel.wifi.page_opened(),
                    _ => {}
                }
            });

            let panel = p.clone();
            adapter.on_close_picker(move || panel.reset_picker());

            // Click en el aire que deja la placa dentro del surface (mismo
            // cierre que el backdrop).
            let panel = p.clone();
            adapter.on_dismiss(move || {
                log::debug!("[control-center] click fuera de la placa (en el panel)");
                panel.close();
            });

            let panel = p.clone();
            adapter.on_request_resize(move || panel.schedule_resize());
        }
    }
}
