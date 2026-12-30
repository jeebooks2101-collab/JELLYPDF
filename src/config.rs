use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const APP_NAME: &str = "Jelly Reader";
pub const APP_VERSION: &str = "1.0.0";
pub const MAX_RECENT_FILES: usize = 16;
pub const MIN_ZOOM: f32 = 0.25;
pub const MAX_ZOOM: f32 = 5.0;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("unable to resolve platform configuration directory")]
    NoConfigDir,
    #[error("failed to read configuration file {path}: {source}")]
    ReadFailed {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to write configuration file {path}: {source}")]
    WriteFailed {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse configuration file {path}: {message}")]
    ParseFailed { path: PathBuf, message: String },
    #[error("failed to serialize configuration: {0}")]
    SerializeFailed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AppearanceMode {
    Light,
    #[default]
    Dark,
}

impl AppearanceMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "Light Mode",
            Self::Dark => "Dark Mode",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ColorTheme {
    #[default]
    Classic,
    Ember,
    Indigo,
    Emerald,
}

impl ColorTheme {
    pub const ALL: [ColorTheme; 4] = [Self::Classic, Self::Ember, Self::Indigo, Self::Emerald];

    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::Ember => "Ember",
            Self::Indigo => "Indigo",
            Self::Emerald => "Emerald",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Classic => "Clean slate & blue",
            Self::Ember => "Orange logo palette",
            Self::Indigo => "Electric #635bff",
            Self::Emerald => "Calm forest green",
        }
    }

    pub fn accent_hex(self) -> &'static str {
        match self {
            Self::Classic => "#3b82f6",
            Self::Ember => "#ff4f1f",
            Self::Indigo => "#635bff",
            Self::Emerald => "#10b981",
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Ember,
            2 => Self::Indigo,
            3 => Self::Emerald,
            _ => Self::Classic,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::Classic => 0,
            Self::Ember => 1,
            Self::Indigo => 2,
            Self::Emerald => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum EngineKind {
    #[default]
    Zpdf,
    Mupdf,
    Pdfium,
}

impl EngineKind {
    pub const ALL: [EngineKind; 3] = [Self::Zpdf, Self::Mupdf, Self::Pdfium];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Zpdf => "zpdf (Default)",
            Self::Mupdf => "MuPDF",
            Self::Pdfium => "PDFium",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            Self::Zpdf => "zpdf",
            Self::Mupdf => "MuPDF",
            Self::Pdfium => "PDFium",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Zpdf => "Pure-Rust backend, zero native deps",
            Self::Mupdf => "Optional native libmupdf backend",
            Self::Pdfium => "Optional native PDFium backend",
        }
    }

    pub fn cargo_feature(self) -> &'static str {
        match self {
            Self::Zpdf => "engine-zpdf",
            Self::Mupdf => "engine-mupdf",
            Self::Pdfium => "engine-pdfium",
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Mupdf,
            2 => Self::Pdfium,
            _ => Self::Zpdf,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::Zpdf => 0,
            Self::Mupdf => 1,
            Self::Pdfium => 2,
        }
    }
}

impl fmt::Display for EngineKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.short_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryProfile {
    UltraLow,
    #[default]
    Balanced,
    Sharp,
}

impl MemoryProfile {
    pub const ALL: [MemoryProfile; 3] = [Self::UltraLow, Self::Balanced, Self::Sharp];

    pub fn label(self) -> &'static str {
        match self {
            Self::UltraLow => "Ultra-Low",
            Self::Balanced => "Balanced",
            Self::Sharp => "Sharp",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::UltraLow => "1× DPR, minimal buffer",
            Self::Balanced => "1.5× DPR, <200 MB target",
            Self::Sharp => "2× DPR, wider preload",
        }
    }

    pub fn dpr(self) -> f32 {
        match self {
            Self::UltraLow => 1.0,
            Self::Balanced => 1.5,
            Self::Sharp => 2.0,
        }
    }

    pub fn page_cache_budget_bytes(self) -> usize {
        match self {
            Self::UltraLow => 48 * 1024 * 1024,
            Self::Balanced => 144 * 1024 * 1024,
            Self::Sharp => 320 * 1024 * 1024,
        }
    }

    pub fn thumbnail_cache_budget_bytes(self) -> usize {
        match self {
            Self::UltraLow => 8 * 1024 * 1024,
            Self::Balanced => 24 * 1024 * 1024,
            Self::Sharp => 48 * 1024 * 1024,
        }
    }

    pub fn prefetch_radius(self) -> usize {
        match self {
            Self::UltraLow => 1,
            Self::Balanced => 2,
            Self::Sharp => 4,
        }
    }

    pub fn inactive_tab_retained_pages(self) -> usize {
        match self {
            Self::UltraLow => 0,
            Self::Balanced => 1,
            Self::Sharp => 3,
        }
    }

    pub fn max_warm_inactive_tabs(self) -> usize {
        match self {
            Self::UltraLow => 0,
            Self::Balanced => 1,
            Self::Sharp => 3,
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            0 => Self::UltraLow,
            2 => Self::Sharp,
            _ => Self::Balanced,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::UltraLow => 0,
            Self::Balanced => 1,
            Self::Sharp => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum BlueLightPreset {
    Off,
    #[default]
    Soft,
    Reading,
    Amber,
    Night,
    Custom,
}

impl BlueLightPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Soft => "Soft",
            Self::Reading => "Reading",
            Self::Amber => "Amber",
            Self::Night => "Night",
            Self::Custom => "Custom",
        }
    }

    pub fn warmth_and_brightness(self) -> Option<(f32, f32)> {
        match self {
            Self::Off => Some((0.0, 1.0)),
            Self::Soft => Some((0.20, 0.96)),
            Self::Reading => Some((0.35, 0.92)),
            Self::Amber => Some((0.60, 0.86)),
            Self::Night => Some((0.82, 0.72)),
            Self::Custom => None,
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            0 => Self::Off,
            1 => Self::Soft,
            2 => Self::Reading,
            3 => Self::Amber,
            4 => Self::Night,
            _ => Self::Custom,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::Off => 0,
            Self::Soft => 1,
            Self::Reading => 2,
            Self::Amber => 3,
            Self::Night => 4,
            Self::Custom => 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlueLightConfig {
    pub enabled: bool,
    pub preset: BlueLightPreset,
    pub warmth: f32,
    pub brightness: f32,
    pub tint_entire_window: bool,
}

impl Default for BlueLightConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            preset: BlueLightPreset::Soft,
            warmth: 0.20,
            brightness: 0.96,
            tint_entire_window: true,
        }
    }
}

impl BlueLightConfig {
    pub fn apply_preset(&mut self, preset: BlueLightPreset) {
        self.preset = preset;
        match preset {
            BlueLightPreset::Off => {
                self.enabled = false;
                self.warmth = 0.0;
                self.brightness = 1.0;
            }
            BlueLightPreset::Custom => {
                self.enabled = true;
            }
            other => {
                if let Some((warmth, brightness)) = other.warmth_and_brightness() {
                    self.enabled = true;
                    self.warmth = warmth;
                    self.brightness = brightness;
                }
            }
        }
    }

    pub fn set_warmth(&mut self, warmth: f32) {
        self.warmth = warmth.clamp(0.0, 1.0);
        self.enabled = self.warmth > 0.001 || self.brightness < 0.999;
        self.preset = self.detect_preset();
    }

    pub fn set_brightness(&mut self, brightness: f32) {
        self.brightness = brightness.clamp(0.20, 1.0);
        self.enabled = self.warmth > 0.001 || self.brightness < 0.999;
        self.preset = self.detect_preset();
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn warmth_percent(&self) -> u32 {
        (self.warmth * 100.0).round() as u32
    }

    pub fn brightness_percent(&self) -> u32 {
        (self.brightness * 100.0).round() as u32
    }

    pub fn clamp(&mut self) {
        self.warmth = self.warmth.clamp(0.0, 1.0);
        self.brightness = self.brightness.clamp(0.20, 1.0);
    }

    fn detect_preset(&self) -> BlueLightPreset {
        if !self.enabled {
            return BlueLightPreset::Off;
        }
        for preset in [
            BlueLightPreset::Off,
            BlueLightPreset::Soft,
            BlueLightPreset::Reading,
            BlueLightPreset::Amber,
            BlueLightPreset::Night,
        ] {
            if let Some((w, b)) = preset.warmth_and_brightness() {
                if (self.warmth - w).abs() < 0.015 && (self.brightness - b).abs() < 0.015 {
                    return preset;
                }
            }
        }
        BlueLightPreset::Custom
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum FitMode {
    Manual,
    FitPage,
    #[default]
    FitWidth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SidebarMode {
    #[default]
    Thumbnails,
    Outline,
    Pages,
    Bookmarks,
    Attachments,
}

impl SidebarMode {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Outline,
            2 => Self::Pages,
            3 => Self::Bookmarks,
            4 => Self::Attachments,
            _ => Self::Thumbnails,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::Thumbnails => 0,
            Self::Outline => 1,
            Self::Pages => 2,
            Self::Bookmarks => 3,
            Self::Attachments => 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedTabState {
    pub path: PathBuf,
    pub page: usize,
    pub scroll_y: f32,
    pub zoom: f32,
    pub rotation: u16,
    pub fit_mode: FitMode,
    pub continuous: bool,
    pub dual_page: bool,
    pub bookmarks: Vec<usize>,
}

impl Default for SavedTabState {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            page: 0,
            scroll_y: 0.0,
            zoom: 1.0,
            rotation: 0,
            fit_mode: FitMode::FitWidth,
            continuous: true,
            dual_page: false,
            bookmarks: Vec::new(),
        }
    }
}

impl SavedTabState {
    pub fn clamp(&mut self) {
        self.zoom = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.rotation = ((self.rotation / 90) * 90) % 360;
        if self.scroll_y.is_nan() || self.scroll_y < 0.0 {
            self.scroll_y = 0.0;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub appearance: AppearanceMode,
    pub color_theme: ColorTheme,
    /// Selected PDF rendering engine. Defaults to `EngineKind::Zpdf`.
    pub engine: EngineKind,
    pub memory_profile: MemoryProfile,
    pub blue_light: BlueLightConfig,
    pub continuous_scroll: bool,
    pub dual_page: bool,
    pub night_invert_pdf: bool,
    pub sidebar_visible: bool,
    pub sidebar_mode: SidebarMode,
    pub default_zoom: f32,
    pub recent_files: Vec<PathBuf>,
    pub open_tabs: Vec<SavedTabState>,
    pub active_tab_index: usize,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            appearance: AppearanceMode::Dark,
            color_theme: ColorTheme::Classic,
            engine: EngineKind::Zpdf,
            memory_profile: MemoryProfile::Balanced,
            blue_light: BlueLightConfig::default(),
            continuous_scroll: true,
            dual_page: false,
            night_invert_pdf: false,
            sidebar_visible: true,
            sidebar_mode: SidebarMode::Thumbnails,
            default_zoom: 1.0,
            recent_files: Vec::new(),
            open_tabs: Vec::new(),
            active_tab_index: 0,
        }
    }
}

impl AppConfig {
    pub fn default_config_path() -> Result<PathBuf, ConfigError> {
        let proj = ProjectDirs::from("io", "jellyreader", "JellyReader")
            .ok_or(ConfigError::NoConfigDir)?;
        Ok(proj.config_dir().join("config.json"))
    }

    pub fn load() -> Result<Self, ConfigError> {
        let path = Self::default_config_path()?;
        if !path.exists() {
            return Ok(Self::default());
        }
        Self::load_from_path(&path)
    }

    pub fn load_from_path(path: &Path) -> Result<Self, ConfigError> {
        let raw = fs::read_to_string(path).map_err(|source| ConfigError::ReadFailed {
            path: path.to_path_buf(),
            source,
        })?;

        let mut cfg: Self = match path.extension().and_then(|e| e.to_str()) {
            Some("toml") => toml::from_str(&raw).map_err(|err| ConfigError::ParseFailed {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?,
            _ => serde_json::from_str(&raw).map_err(|err| ConfigError::ParseFailed {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?,
        };
        cfg.clamp();
        Ok(cfg)
    }

    pub fn save(&self) -> Result<PathBuf, ConfigError> {
        let path = Self::default_config_path()?;
        self.save_to_path(&path)?;
        Ok(path)
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::WriteFailed {
                path: parent.to_path_buf(),
                source,
            })?;
        }

        let payload = match path.extension().and_then(|e| e.to_str()) {
            Some("toml") => toml::to_string_pretty(self)
                .map_err(|err| ConfigError::SerializeFailed(err.to_string()))?,
            _ => serde_json::to_string_pretty(self)
                .map_err(|err| ConfigError::SerializeFailed(err.to_string()))?,
        };

        let tmp_path = path.with_extension("tmp");
        fs::write(&tmp_path, payload).map_err(|source| ConfigError::WriteFailed {
            path: tmp_path.clone(),
            source,
        })?;
        fs::rename(&tmp_path, path).map_err(|source| ConfigError::WriteFailed {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(())
    }

    pub fn clamp(&mut self) {
        self.blue_light.clamp();
        self.default_zoom = self.default_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        for tab in &mut self.open_tabs {
            tab.clamp();
        }
        if self.open_tabs.is_empty() {
            self.active_tab_index = 0;
        } else if self.active_tab_index >= self.open_tabs.len() {
            self.active_tab_index = self.open_tabs.len() - 1;
        }
        if self.recent_files.len() > MAX_RECENT_FILES {
            self.recent_files.truncate(MAX_RECENT_FILES);
        }
    }

    pub fn record_recent_file(&mut self, path: PathBuf) {
        self.recent_files.retain(|existing| existing != &path);
        self.recent_files.insert(0, path);
        if self.recent_files.len() > MAX_RECENT_FILES {
            self.recent_files.truncate(MAX_RECENT_FILES);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_path(filename: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        std::env::temp_dir().join(format!("jelly_reader_test_{nanos}_{filename}"))
    }

    #[test]
    fn default_engine_is_zpdf() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.engine, EngineKind::Zpdf);
        assert_eq!(EngineKind::default(), EngineKind::Zpdf);
        assert_eq!(cfg.engine.cargo_feature(), "engine-zpdf");
    }

    #[test]
    fn default_memory_profile_is_balanced_under_200mb() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.memory_profile, MemoryProfile::Balanced);
        assert!((cfg.memory_profile.dpr() - 1.5).abs() < f32::EPSILON);
        let total = cfg.memory_profile.page_cache_budget_bytes()
            + cfg.memory_profile.thumbnail_cache_budget_bytes();
        assert!(total < 200 * 1024 * 1024);
    }

    #[test]
    fn blue_light_presets_and_reset() {
        let mut bl = BlueLightConfig::default();
        assert!(bl.enabled);
        assert_eq!(bl.preset, BlueLightPreset::Soft);
        assert_eq!(bl.warmth_percent(), 20);
        assert_eq!(bl.brightness_percent(), 96);

        bl.apply_preset(BlueLightPreset::Amber);
        assert_eq!(bl.warmth_percent(), 60);
        assert_eq!(bl.brightness_percent(), 86);

        bl.apply_preset(BlueLightPreset::Off);
        assert!(!bl.enabled);
        assert_eq!(bl.warmth_percent(), 0);

        bl.set_warmth(0.42);
        assert!(bl.enabled);
        assert_eq!(bl.preset, BlueLightPreset::Custom);

        bl.reset();
        assert_eq!(bl.preset, BlueLightPreset::Soft);
        assert_eq!(bl.warmth_percent(), 20);
        assert_eq!(bl.brightness_percent(), 96);
    }

    #[test]
    fn json_and_toml_roundtrip() {
        let mut cfg = AppConfig::default();
        cfg.appearance = AppearanceMode::Light;
        cfg.color_theme = ColorTheme::Indigo;
        cfg.engine = EngineKind::Mupdf;
        cfg.memory_profile = MemoryProfile::Sharp;
        cfg.open_tabs.push(SavedTabState {
            path: PathBuf::from("/tmp/sample.pdf"),
            page: 3,
            scroll_y: 420.5,
            zoom: 1.48,
            rotation: 90,
            fit_mode: FitMode::Manual,
            continuous: true,
            dual_page: true,
            bookmarks: vec![0, 3],
        });

        let json_path = unique_temp_path("config.json");
        cfg.save_to_path(&json_path).expect("save json");
        let loaded_json = AppConfig::load_from_path(&json_path).expect("load json");
        let _ = fs::remove_file(&json_path);
        assert_eq!(loaded_json, cfg);

        let toml_path = unique_temp_path("config.toml");
        cfg.save_to_path(&toml_path).expect("save toml");
        let loaded_toml = AppConfig::load_from_path(&toml_path).expect("load toml");
        let _ = fs::remove_file(&toml_path);
        assert_eq!(loaded_toml, cfg);
    }

    #[test]
    fn clamp_restores_safe_ranges() {
        let mut cfg = AppConfig::default();
        cfg.default_zoom = 99.0;
        cfg.blue_light.warmth = 2.5;
        cfg.blue_light.brightness = -1.0;
        cfg.active_tab_index = 5;
        cfg.open_tabs.push(SavedTabState {
            path: PathBuf::from("/tmp/a.pdf"),
            zoom: 0.01,
            rotation: 137,
            scroll_y: -50.0,
            ..SavedTabState::default()
        });

        cfg.clamp();
        assert!((cfg.default_zoom - MAX_ZOOM).abs() < f32::EPSILON);
        assert!((cfg.blue_light.warmth - 1.0).abs() < f32::EPSILON);
        assert!((cfg.blue_light.brightness - 0.20).abs() < f32::EPSILON);
        assert_eq!(cfg.active_tab_index, 0);
        assert!((cfg.open_tabs[0].zoom - MIN_ZOOM).abs() < f32::EPSILON);
        assert_eq!(cfg.open_tabs[0].rotation, 90);
        assert_eq!(cfg.open_tabs[0].scroll_y, 0.0);
    }

    #[test]
    fn recent_files_dedup_and_cap() {
        let mut cfg = AppConfig::default();
        for i in 0..(MAX_RECENT_FILES + 5) {
            cfg.record_recent_file(PathBuf::from(format!("/tmp/doc_{i}.pdf")));
        }
        assert_eq!(cfg.recent_files.len(), MAX_RECENT_FILES);

        let dup = PathBuf::from("/tmp/doc_18.pdf");
        cfg.record_recent_file(dup.clone());
        assert_eq!(cfg.recent_files[0], dup);
        assert_eq!(cfg.recent_files.iter().filter(|p| *p == &dup).count(), 1);
    }
}
