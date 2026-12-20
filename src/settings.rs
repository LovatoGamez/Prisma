//! Ajustes guardados junto al .exe (modo 100 % portable: no toca el registro ni AppData).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// 0 = oscuro, 1 = claro, 2 = cuadros (transparencia)
    pub background: u8,
    /// Ampliar imágenes pequeñas para llenar la ventana al "Ajustar".
    pub upscale_small: bool,
    /// Mostrar barra de herramientas y barra de estado.
    pub show_bars: bool,
    /// Segundos entre imágenes en la presentación.
    pub slideshow_secs: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { background: 0, upscale_small: false, show_bars: true, slideshow_secs: 3.0 }
    }
}

impl Settings {
    fn path() -> Option<PathBuf> {
        std::env::current_exe().ok()?.parent().map(|d| d.join("prisma-settings.json"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(p) = Self::path() {
            if let Ok(s) = serde_json::to_string_pretty(self) {
                let _ = std::fs::write(p, s);
            }
        }
    }
}
