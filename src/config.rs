use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub nvim: String,
    /// Empty means the system monospace font.
    pub font: String,
    pub font_size: f32,
    /// 0 turns the show off, 1 is normal, 2 is irresponsible.
    pub intensity: f32,
    pub volume: f32,
    pub music: bool,
    pub theme: String,
    pub crt: bool,
    pub shake: bool,
    pub flash: bool,
    /// Small words that fly off the keys.
    pub words: bool,
    /// Show the frame rate.
    pub fps: bool,
    /// Frame rate while nothing happens, to save power. 0 follows the display.
    pub idle_fps: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            nvim: "nvim".into(),
            font: String::new(),
            font_size: 12.0,
            intensity: 1.0,
            volume: 0.5,
            music: true,
            theme: "synthwave".into(),
            crt: false,
            shake: true,
            flash: true,
            words: true,
            fps: false,
            idle_fps: 0.0,
        }
    }
}

pub fn path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))
        .map(|p| p.join("dopavim/config.toml"))
}

impl Config {
    pub fn load() -> Result<Self> {
        let Some(path) = path().filter(|p| p.exists()) else {
            return Ok(Self::default());
        };
        toml::from_str(&std::fs::read_to_string(&path)?)
            .with_context(|| format!("invalid config {}", path.display()))
    }
}
