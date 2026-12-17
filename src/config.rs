use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    pub display: DisplayConfig,
    pub workspaces: WorkspacesConfig,
    pub dock: DockConfig,
    #[serde(default)]
    pub osd: OsdConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayConfig {
    /// Ancho del monitor en píxeles lógicos. Lo usan las surfaces de ancho
    /// completo (barra, dock, hotspot y backdrops) y la posición del panel.
    pub width: i32,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self { width: 1366 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspacesConfig {
    pub total_workspaces: i32,
    pub format: Option<Vec<String>>,
}

impl Default for WorkspacesConfig {
    fn default() -> Self {
        Self {
            total_workspaces: 8,
            format: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DockConfig {
    pub autohide: bool,
    #[serde(alias = "hide-timeout-ms")]
    pub hide_timeout_ms: u64,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            autohide: true,
            hide_timeout_ms: 800,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsdConfig {
    #[serde(alias = "timeout-ms")]
    pub timeout_ms: u64,
}

impl Default for OsdConfig {
    fn default() -> Self {
        Self { timeout_ms: 1400 }
    }
}

pub fn get_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("barrita")
}

pub fn get_config_path() -> PathBuf {
    get_config_dir().join("config.toml")
}

pub fn load_or_create_config() -> Config {
    let config_path = get_config_path();

    if config_path.exists() {
        match fs::read_to_string(&config_path) {
            Ok(content) => match toml::from_str(&content) {
                Ok(config) => {
                    log::info!("[config] cargado desde: {}", config_path.display());
                    return config;
                }
                Err(e) => {
                    log::warn!("[config] error al leer el TOML: {e}; uso valores por defecto");
                }
            },
            Err(e) => {
                log::warn!("[config] error al abrir el archivo: {e}; uso valores por defecto");
            }
        }
    } else {
        log::info!(
            "[config] no existe, creo uno por defecto en: {}",
            config_path.display()
        );
    }

    let config = Config::default();
    save_config(&config);
    config
}

pub fn save_config(config: &Config) {
    let config_dir = get_config_dir();
    let config_path = get_config_path();

    if !config_dir.exists()
        && let Err(e) = fs::create_dir_all(&config_dir)
    {
        log::error!("[config] error al crear el directorio: {e}");
        return;
    }

    match toml::to_string_pretty(config) {
        Ok(content) => {
            if let Err(e) = fs::write(&config_path, content) {
                log::error!("[config] error al escribir: {e}");
            } else {
                log::info!("[config] guardado en: {}", config_path.display());
            }
        }
        Err(e) => {
            log::error!("[config] error al serializar: {e}");
        }
    }
}
