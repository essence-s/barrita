use crate::hypr;
use slint::ComponentHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

// Estado derivado de `hyprctl -j`, no de los payloads de eventos: en
// Hyprland 0.57 los eventos de workspace especial llevan address en vez
// de id, así que se usa el evento solo como señal de "algo cambió".

fn fetch_state(total: i32, fmt: &Option<Vec<String>>) -> (Vec<i32>, Option<i32>, Vec<String>) {
    let size = total.max(0) as usize + 1;
    let mut counts = vec![0i32; size];
    let workspaces = hypr::workspaces().unwrap_or_default();

    for ws in &workspaces {
        // Named/special no traen id en 0.57; el name numerado sirve igual.
        let Some(id) = ws.id.or_else(|| ws.name.parse::<i32>().ok()) else {
            continue;
        };
        if id > 0 && (id as usize) < size {
            counts[id as usize] = ws.windows as i32;
        }
    }

    let labels = match fmt {
        Some(labels) => labels.clone(),
        None => (1..=total)
            .map(|id| {
                workspaces
                    .iter()
                    .find(|ws| ws.id == Some(id))
                    .map(|ws| ws.name.clone())
                    .unwrap_or_else(|| id.to_string())
            })
            .collect(),
    };

    let active = hypr::active_workspace()
        .ok()
        .and_then(|ws| ws.id.or_else(|| ws.name.parse::<i32>().ok()));

    (counts, active, labels)
}

fn apply_occupied(adapter: &crate::WorkspacesAdapter, counts: &[i32]) {
    let occupied: Vec<bool> = counts.iter().skip(1).map(|&c| c > 0).collect();
    adapter.set_workspace_occupied(std::rc::Rc::new(slint::VecModel::from(occupied)).into());
}

fn apply_state(
    w: &slint::Weak<crate::StatusBarWindow>,
    pending: &Arc<AtomicBool>,
    active: Option<i32>,
    counts: Vec<i32>,
) {
    if pending.swap(true, Ordering::AcqRel) {
        return;
    }
    let w = w.clone();
    let p = pending.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = w.upgrade() {
            let adapter = window.global::<crate::WorkspacesAdapter>();
            if let Some(id) = active {
                adapter.set_active_workspace(id);
            }
            apply_occupied(&adapter, &counts);
        }
        p.store(false, Ordering::Release);
    });
}

pub struct WorkspacesController;

impl WorkspacesController {
    pub fn connect(
        window: &crate::StatusBarWindow,
        config: std::sync::Arc<crate::config::Config>,
    ) {
        if std::env::var("HYPRLAND_INSTANCE_SIGNATURE").is_err() {
            log::warn!("[workspaces] HYPRLAND_INSTANCE_SIGNATURE not set — Hyprland IPC disabled");
            return;
        }

        let total = config.workspaces.total_workspaces;
        let fmt = config.workspaces.format.clone();

        let adapter = window.global::<crate::WorkspacesAdapter>();
        adapter.set_total_workspaces(total);

        let (counts, active, labels) = fetch_state(total, &fmt);
        adapter.set_active_workspace(active.unwrap_or(1));
        apply_occupied(&adapter, &counts);
        let labels: Vec<slint::SharedString> =
            labels.into_iter().map(|s| s.as_str().into()).collect();
        adapter.set_workspace_format(std::rc::Rc::new(slint::VecModel::from(labels)).into());

        let pending = Arc::new(AtomicBool::new(false));
        let weak = window.as_weak();

        std::thread::spawn(move || {
            let result = hypr::listen(|event, data| {
                if !matches!(
                    event,
                    "workspace"
                        | "workspacev2"
                        | "createworkspace"
                        | "createworkspacev2"
                        | "destroyworkspace"
                        | "destroyworkspacev2"
                        | "moveworkspace"
                        | "moveworkspacev2"
                        | "renameworkspace"
                        | "activespecial"
                        | "activespecialv2"
                        | "openwindow"
                        | "openwindowv2"
                        | "closewindow"
                        | "movewindow"
                        | "movewindowv2"
                        | "focusedmon"
                        | "focusedmonv2"
                ) {
                    return;
                }
                log::debug!("[workspaces] event {event}: {data}");
                let (counts, active, _) = fetch_state(total, &fmt);
                apply_state(&weak, &pending, active, counts);
            });

            if let Err(e) = result {
                log::error!("[workspaces] hyprland listener error: {e}");
            }
        });
    }
}
