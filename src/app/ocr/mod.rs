use slint::ComponentHandle;
use std::path::Path;
use std::process::{Command, Stdio};

const SCRIPT: &str = "/home/styv/.local/bin/ocr-region";

pub struct OcrController;

impl OcrController {
    pub fn connect(window: &crate::StatusBarWindow) {
        let adapter = window.global::<crate::OcrAdapter>();
        adapter.on_ocr_clicked(|| {
            log::info!("[ocr] clicked");
            std::thread::spawn(|| {
                let program = if Path::new(SCRIPT).exists() {
                    SCRIPT
                } else {
                    "ocr-region"
                };
                match Command::new(program)
                    .arg("2")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(_) => {}
                    Err(e) => log::error!("[ocr] no se pudo ejecutar {program}: {e}"),
                }
            });
        });
    }
}
