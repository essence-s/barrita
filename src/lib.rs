slint::include_modules!();

mod app;
mod config;
mod hypr;
mod services;
mod shell;
mod ui;

use std::sync::Arc;

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Se carga una sola vez: los controllers reciben `Arc<Config>` en Ios,
    // no releen el TOML cada uno.
    let config = Arc::new(config::load_or_create_config());
    // Antes de crear las surfaces: sus confs necesitan el ancho del monitor.
    shell::set_screen_width(config.display.width);

    let shell = shell::Shell::new();
    shell.apply_input_regions();
    ui::adapters::connect_all(&shell::Ios::new(&shell, config));

    shell.run()
}
