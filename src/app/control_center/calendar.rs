use chrono::{Datelike, Duration, Local, NaiveDate};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::Cell;
use std::rc::Rc;

// Nombres en español a mano: chrono sin `unstable-locales` solo formatea en
// inglés y no vale la pena activar la feature por un título.
const MONTHS: [&str; 12] = [
    "Enero",
    "Febrero",
    "Marzo",
    "Abril",
    "Mayo",
    "Junio",
    "Julio",
    "Agosto",
    "Septiembre",
    "Octubre",
    "Noviembre",
    "Diciembre",
];

// 6 semanas fijas: el alto no cambia al navegar y el panel no salta.
const CELLS: i32 = 42;

pub struct CalendarController;

impl CalendarController {
    /// El calendario solo existe en la ventana del panel: los globals son
    /// por-window, así que se escribe en esa instancia y no en la barra.
    pub fn connect(panel: slint::Weak<crate::StatusBarWindow>) {
        let Some(window) = panel.upgrade() else {
            return;
        };
        let today = Local::now().date_naive();
        let current = Rc::new(Cell::new(
            NaiveDate::from_ymd_opt(today.year(), today.month(), 1).expect("fecha válida"),
        ));
        render(&window, current.get());

        let adapter = window.global::<crate::CalendarAdapter>();

        let weak = panel.clone();
        let cur = current.clone();
        adapter.on_prev_month(move || shift(&weak, &cur, -1));

        let weak = panel.clone();
        let cur = current.clone();
        adapter.on_next_month(move || shift(&weak, &cur, 1));
    }
}

fn shift(panel: &slint::Weak<crate::StatusBarWindow>, current: &Cell<NaiveDate>, delta: i32) {
    let (mut year, mut month) = (current.get().year(), current.get().month() as i32 + delta);
    while month < 1 {
        month += 12;
        year -= 1;
    }
    while month > 12 {
        month -= 12;
        year += 1;
    }
    let Some(first) = NaiveDate::from_ymd_opt(year, month as u32, 1) else {
        return;
    };
    current.set(first);
    if let Some(window) = panel.upgrade() {
        render(&window, first);
    }
}

fn render(window: &crate::StatusBarWindow, first: NaiveDate) {
    let adapter = window.global::<crate::CalendarAdapter>();
    adapter.set_month_label(
        format!("{} {}", MONTHS[(first.month() - 1) as usize], first.year()).into(),
    );
    adapter.set_cells(ModelRc::new(VecModel::from(cells(first))));
}

fn cells(first: NaiveDate) -> Vec<crate::CalendarCell> {
    let today = Local::now().date_naive();
    let lead = first.weekday().num_days_from_monday() as i32;
    let month = (first.year(), first.month());
    // Cada celda es el día 1 más un offset: así los días de los meses
    // vecinos salen con su número real sin cuentas de fin de mes.
    (0..CELLS)
        .map(|i| {
            let Some(date) = first.checked_add_signed(Duration::days((i - lead) as i64)) else {
                return crate::CalendarCell {
                    day: 0,
                    is_today: false,
                    muted: true,
                };
            };
            crate::CalendarCell {
                day: date.day() as i32,
                is_today: date == today,
                muted: (date.year(), date.month()) != month,
            }
        })
        .collect()
}
