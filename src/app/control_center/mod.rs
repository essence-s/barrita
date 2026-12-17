mod calendar;

pub use calendar::CalendarController;

use crate::app::bluetooth::BluetoothHandle;
use crate::app::wifi::WifiHandle;
use crate::shell::{PANEL_HEIGHT, PANEL_TOP, PANEL_WIDTH, panel_left};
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
// Igual al `animate y` de salida del .slint (130ms): sacar la placa de la
// input region cuando terminó de subir.
const HIDE_DELAY: Duration = Duration::from_millis(140);

thread_local! {
    static HIDE_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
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
    // La surface es la de la barra: barra y panel comparten vidrio y blur, y
    // también la input region (cuerpo de la barra + rectángulo de la placa).
    surface: WinHandle,
    // Último tamaño objetivo de la placa: lo manda el .slint por
    // `request-resize`, porque la placa ya no es la raíz de una ventana.
    target: Cell<(i32, i32)>,
    // Rectángulo de placa que está sumado hoy al input region de la surface.
    plate_rect: Cell<Option<(i32, i32, i32, i32)>>,
    // Backdrop que captura el click de fuera mientras hay una página abierta.
    backdrop: WinHandle,
    backdrop_visible: Cell<bool>,
    // Último hueco recortado al backdrop (rect de la placa, en coordenadas
    // de pantalla) para poder taparlo antes de abrir el nuevo.
    backdrop_hole: Cell<(i32, i32, i32, i32)>,
    weak: slint::Weak<crate::StatusBarWindow>,
    bluetooth: BluetoothHandle,
    wifi: WifiHandle,
}

impl Panel {
    /// Los globals son por-window y ahora hay una sola ventana: `is-open` va
    /// a la instancia de la barra, que es la que dibuja el panel.
    fn set_open(&self, value: bool) {
        if let Some(window) = self.weak.upgrade() {
            window
                .global::<crate::ControlCenterAdapter>()
                .set_is_open(value);
        }
    }

    /// `picker` vive en la misma ventana que la barra. Abrir o cerrar una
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

    /// Solo con el panel abierto: el backdrop va en Overlay y la barra (con el
    /// panel dentro) en Top, así el click sobre la placa llega al panel y el
    /// resto acá.
    fn show_backdrop(&self) {
        if !self.open.get() || self.backdrop_visible.replace(true) {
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

    /// La placa se achica animada dentro de su región: aquí se recorta la
    /// input region al tamaño objetivo, si no el área transparente se come
    /// los clicks. También abre el mismo hueco en el backdrop que va encima
    /// del panel.
    fn apply_input_region(&self) {
        let (width, height) = self.target.get();
        // Placa centrada en su región (`plate-x` en el .slint): misma cuenta
        // acá, si no el recorte queda corrido media placa.
        let offset_x = (PANEL_WIDTH as i32 - width) / 2;

        // Input de la surface: el cuerpo de la barra lo dejó puesto el shell
        // al arrancar; acá solo se suma o se saca el rectángulo de la placa.
        // No se vacía la región entera a propósito: cada cambio re-aplica el
        // layer state y hace commit, y el compositor lo toma como que el
        // puntero salió de la surface. Slint no re-arma el hover hasta el
        // próximo movimiento, así que vaciarla al abrir perdía el hover del
        // widget que acababa de abrir el panel y el panel se cerraba solo.
        let rect = (panel_left() + offset_x, PANEL_TOP, width, height);
        let previous = self.plate_rect.get();
        let next = if self.open.get() { Some(rect) } else { None };
        if previous != next {
            if let Some((x, y, w, h)) = previous {
                self.surface.subtract_input_region(x, y, w, h);
            }
            if let Some((x, y, w, h)) = next {
                self.surface.add_input_region(x, y, w, h);
            }
            self.plate_rect.set(next);
        }

        // El backdrop va por encima de la barra: se le recorta la placa para
        // que los clicks del panel la atraviesen y todo lo demás (barra
        // incluida) caiga en el backdrop y cierre.
        let (old_x, old_y, old_w, old_h) = self.backdrop_hole.get();
        if old_w > 0 && old_h > 0 {
            self.backdrop.add_input_region(old_x, old_y, old_w, old_h);
        }
        let hole_x = panel_left() + offset_x;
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
        self.surface.remove_focus();
        self.set_picker("");
    }

    fn open(self: &Rc<Self>) {
        if self.open.replace(true) {
            return;
        }
        stop(&HIDE_TIMER);
        stop(&HOVER_TIMER);

        // La surface ya está mapeada (es la de la barra): alcanza con sumar la
        // placa al input y encender `is-open`, que dispara la animación.
        self.apply_input_region();
        self.set_open(true);

        // El filtro de luz se puede cambiar desde un atajo de Hyprland: el
        // tile se resincroniza cada vez que se abre el panel.
        crate::app::nightlight::refresh(self.weak.clone());
    }

    fn close(self: &Rc<Self>) {
        if !self.open.replace(false) {
            return;
        }
        stop(&HOVER_TIMER);
        self.hide_backdrop();
        self.reset_picker();
        self.set_open(false);

        // Sacar la placa del input region recién cuando terminó de subir: si
        // se saca antes, el puntero que está sobre el panel queda fuera de la
        // surface y Slint pierde el hover a mitad de la animación.
        let me = self.clone();
        start(&HIDE_TIMER, HIDE_DELAY, move || {
            me.apply_input_region();
        });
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
        bar_handler: WinHandle,
        backdrop_handler: WinHandle,
        backdrop_weak: slint::Weak<crate::ControlCenterBackdrop>,
        bluetooth: BluetoothHandle,
        wifi: WifiHandle,
    ) {
        let adapter = window.global::<crate::ControlCenterAdapter>();
        let media = window.global::<crate::MediaAdapter>();

        let panel = Rc::new(Panel {
            open: Cell::new(false),
            surface: bar_handler,
            target: Cell::new((PANEL_WIDTH as i32, PANEL_HEIGHT as i32)),
            plate_rect: Cell::new(None),
            backdrop: backdrop_handler,
            backdrop_visible: Cell::new(false),
            backdrop_hole: Cell::new((0, 0, 0, 0)),
            weak: window.as_weak(),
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

        // Panel y barra son la misma ventana: los callbacks del panel se
        // registran en este mismo global.
        let p = panel.clone();
        adapter.on_panel_hover(move |inside: bool| {
            if inside {
                p.keep_open();
            } else {
                p.schedule_close();
            }
        });

        let p = panel.clone();
        adapter.on_open_picker(move |name: slint::SharedString| {
            p.set_picker(name.as_str());
            match name.as_str() {
                "bluetooth" => p.bluetooth.set_scan(true),
                // La lista de redes viene de la caché de NM: se pide un
                // escaneo fresco al entrar.
                "wifi" => p.wifi.page_opened(),
                _ => {}
            }
        });

        let p = panel.clone();
        adapter.on_close_picker(move || p.reset_picker());

        // Click en el aire que deja la placa dentro de su región (mismo
        // cierre que el backdrop).
        let p = panel.clone();
        adapter.on_dismiss(move || {
            log::debug!("[control-center] click fuera de la placa (en el panel)");
            p.close();
        });

        let p = panel.clone();
        adapter.on_request_resize(move |width: f32, height: f32| {
            p.target.set((
                width.round().max(1.0) as i32,
                height.round().max(1.0) as i32,
            ));
            p.schedule_resize();
        });
    }
}
