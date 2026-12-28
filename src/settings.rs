use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::files;

pub const SETTINGS_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockSide {
    #[default]
    Right,
    Bottom,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockPresentation {
    #[default]
    Tabs,
    Sidebar,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockSidebarSide {
    #[default]
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockSettings {
    #[serde(default = "default_dock_visible")]
    pub visible: bool,
    #[serde(default)]
    pub side: DockSide,
    #[serde(default)]
    pub presentation: DockPresentation,
    #[serde(default)]
    pub sidebar_side: DockSidebarSide,
    #[serde(default = "default_dock_ratio")]
    pub dock_ratio: f32,
    #[serde(default = "default_sidebar_visible")]
    pub sidebar_visible: bool,
    #[serde(default = "default_sidebar_ratio")]
    pub sidebar_ratio: f32,
}

fn default_dock_visible() -> bool {
    false
}

fn default_sidebar_visible() -> bool {
    true
}

fn default_dock_ratio() -> f32 {
    0.32
}

fn default_sidebar_ratio() -> f32 {
    0.30
}

impl Default for DockSettings {
    fn default() -> Self {
        Self {
            visible: default_dock_visible(),
            side: DockSide::Right,
            presentation: DockPresentation::Tabs,
            sidebar_side: DockSidebarSide::Left,
            sidebar_visible: default_sidebar_visible(),
            dock_ratio: default_dock_ratio(),
            sidebar_ratio: default_sidebar_ratio(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(default = "default_format_version")]
    pub format_version: u32,
    #[serde(default)]
    pub dock: DockSettings,
}

fn default_format_version() -> u32 {
    SETTINGS_FORMAT_VERSION
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            format_version: SETTINGS_FORMAT_VERSION,
            dock: DockSettings::default(),
        }
    }
}

impl Settings {
    pub fn sanitize(mut self) -> Self {
        if !self.dock.dock_ratio.is_finite() {
            self.dock.dock_ratio = default_dock_ratio();
        }
        self.dock.dock_ratio = self.dock.dock_ratio.clamp(0.20, 0.60);
        if !self.dock.sidebar_ratio.is_finite() {
            self.dock.sidebar_ratio = default_sidebar_ratio();
        }
        self.dock.sidebar_ratio = self.dock.sidebar_ratio.clamp(0.20, 0.50);
        self
    }
}

pub fn load_settings(path: &Path) -> (Settings, Option<String>) {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (Settings::default(), None);
        }
        Err(error) => {
            return (
                Settings::default(),
                Some(format!("could not read settings: {error}")),
            );
        }
    };
    match serde_json::from_slice::<Settings>(&bytes) {
        Ok(settings) if settings.format_version == SETTINGS_FORMAT_VERSION => {
            (settings.sanitize(), None)
        }
        Ok(settings) => (
            Settings::default(),
            Some(format!(
                "unsupported settings format version {}; using defaults",
                settings.format_version
            )),
        ),
        Err(error) => (
            Settings::default(),
            Some(format!("malformed settings ({error}); using defaults")),
        ),
    }
}

pub fn save_settings(path: &Path, settings: &Settings) -> Result<(), String> {
    let sanitized = settings.clone().sanitize();
    let bytes = serde_json::to_vec_pretty(&sanitized).map_err(|error| error.to_string())?;
    files::write_atomic(path, &bytes).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_loads_defaults_without_warning() {
        let dir = tempfile::tempdir().unwrap();
        let (settings, warning) = load_settings(&dir.path().join("missing.json"));
        assert_eq!(settings, Settings::default());
        assert!(warning.is_none());
    }

    #[test]
    fn partial_file_fills_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, br#"{"dock":{"visible":true}}"#).unwrap();
        let (settings, warning) = load_settings(&path);
        assert!(settings.dock.visible);
        assert_eq!(settings.dock.side, DockSide::Right);
        assert!(warning.is_none());
    }

    #[test]
    fn corrupt_file_loads_defaults_with_warning() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, b"not json").unwrap();
        let (settings, warning) = load_settings(&path);
        assert_eq!(settings, Settings::default());
        assert!(warning.is_some());
    }

    #[test]
    fn unsupported_version_loads_defaults_with_warning() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, br#"{"format_version":99,"dock":{"visible":true}}"#).unwrap();
        let (settings, warning) = load_settings(&path);
        assert_eq!(settings, Settings::default());
        assert!(warning.is_some());
    }

    #[test]
    fn non_finite_and_out_of_range_ratios_fall_back() {
        let mut settings = Settings::default();
        settings.dock.dock_ratio = f32::NAN;
        settings.dock.sidebar_ratio = 9.0;
        let sanitized = settings.clone().sanitize();
        assert_eq!(sanitized.dock.dock_ratio, default_dock_ratio());
        assert_eq!(sanitized.dock.sidebar_ratio, 0.50);
        let mut low = Settings::default();
        low.dock.dock_ratio = 0.01;
        low.dock.sidebar_ratio = -1.0;
        let low = low.sanitize();
        assert_eq!(low.dock.dock_ratio, 0.20);
        assert_eq!(low.dock.sidebar_ratio, 0.20);
    }

    #[test]
    fn unreadable_existing_settings_warn() {
        let dir = tempfile::tempdir().unwrap();
        let (_, warning) = load_settings(dir.path());
        assert!(warning.is_some());
    }

    #[test]
    fn atomic_roundtrip_preserves_sanitized_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut settings = Settings::default();
        settings.dock.visible = true;
        settings.dock.side = DockSide::Bottom;
        settings.dock.presentation = DockPresentation::Sidebar;
        settings.dock.sidebar_side = DockSidebarSide::Right;
        settings.dock.dock_ratio = 0.42;
        settings.dock.sidebar_ratio = 0.21;
        save_settings(&path, &settings).unwrap();
        let (loaded, warning) = load_settings(&path);
        assert_eq!(loaded, settings.sanitize());
        assert!(warning.is_none());
    }
}
