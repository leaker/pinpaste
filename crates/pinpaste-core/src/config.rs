use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::annotation::{AnnotationStyle, AnnotationTool};
use crate::color::Rgba8;

pub const CONFIG_SCHEMA_VERSION: u32 = 7;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to resolve platform config directory")]
    DirectoryUnavailable,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("toml decode error: {0}")]
    Decode(#[from] toml::de::Error),
    #[error("toml encode error: {0}")]
    Encode(#[from] toml::ser::Error),
}

/// Extensible BCP-47 locale identifier (`"system"`, `"zh-CN"`, `"zh-TW"`, `"en-US"`, `"ja-JP"`, ...).
/// Accepts and normalizes legacy snake_case config values (`"zh_cn"` -> `"zh-CN"`, `"en_us"` -> `"en-US"`)
/// so existing `config.toml` files remain backwards-compatible while supporting arbitrary new languages.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Locale(String);

impl Default for Locale {
    fn default() -> Self {
        Self::system()
    }
}

impl Locale {
    pub fn system() -> Self {
        Self("system".into())
    }

    pub fn zh_cn() -> Self {
        Self("zh-CN".into())
    }

    pub fn zh_tw() -> Self {
        Self("zh-TW".into())
    }

    pub fn en_us() -> Self {
        Self("en-US".into())
    }

    pub fn ja_jp() -> Self {
        Self("ja-JP".into())
    }

    pub fn from_code(raw: &str) -> Self {
        Self(Self::normalize_code(raw))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_system(&self) -> bool {
        self.0.eq_ignore_ascii_case("system")
    }

    /// Normalize raw locale codes (e.g. `zh_cn`, `zh-Hans-CN`, `en_US.UTF-8`, `ja`) into
    /// canonical BCP-47 form (`zh-CN`, `zh-TW`, `en-US`, `ja-JP`, or `<lang>-<REGION>`).
    pub fn normalize_code(raw: &str) -> String {
        let cleaned = raw
            .trim()
            .split('.')
            .next()
            .unwrap_or("")
            .split('@')
            .next()
            .unwrap_or("")
            .replace('_', "-");
        if cleaned.is_empty() || cleaned.eq_ignore_ascii_case("system") {
            return "system".into();
        }
        let lower = cleaned.to_ascii_lowercase();
        match lower.as_str() {
            "zh" => return "zh-CN".into(),
            tag if tag.starts_with("zh-") => {
                let mut parts = tag.split('-').skip(1);
                return match parts.next() {
                    Some("hant" | "tw" | "hk" | "mo") => "zh-TW",
                    _ => "zh-CN",
                }
                .into();
            }
            "ko" => return "ko-KR".into(),
            "de" => return "de-DE".into(),
            "es" => return "es-ES".into(),
            "fr" => return "fr-FR".into(),
            "it" => return "it-IT".into(),
            "pt" => return "pt-BR".into(),
            "ru" => return "ru-RU".into(),
            "en" | "en-us" | "c" | "posix" => return "en-US".into(),
            "ja" | "ja-jp" => return "ja-JP".into(),
            _ => {}
        }
        let mut parts = cleaned.split('-').filter(|p| !p.is_empty());
        let Some(lang) = parts.next() else {
            return "system".into();
        };
        let mut out = lang.to_ascii_lowercase();
        for sub in parts {
            out.push('-');
            if sub.len() == 2 {
                out.push_str(&sub.to_ascii_uppercase());
            } else if sub.len() == 4 {
                let mut chars = sub.chars();
                if let Some(first) = chars.next() {
                    out.extend(first.to_uppercase());
                    out.push_str(&chars.as_str().to_ascii_lowercase());
                }
            } else {
                out.push_str(&sub.to_ascii_lowercase());
            }
        }
        out
    }
}

impl Serialize for Locale {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Locale {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::from_code(&raw))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinDoubleClickAction {
    #[default]
    Hide,
    Close,
    CopyAndClose,
    Thumbnail,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputImageFormat {
    #[default]
    Png,
    Jpeg,
    WebP,
}

impl OutputImageFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::WebP => "webp",
        }
    }
}

/// Format an output filename from `filename_template` (e.g. `PinPaste_{yyyyMMdd}_{HHmmss}.png`)
/// at the given UTC unix timestamp (seconds), ensuring the file extension matches `format`.
pub fn format_output_filename_at(
    template: &str,
    format: OutputImageFormat,
    unix_secs: i64,
    prefix_override: Option<&str>,
) -> String {
    let (year, month, day, hour, minute, second) = civil_datetime_from_unix(unix_secs);
    let yyyy = format!("{year:04}");
    let mm = format!("{month:02}");
    let dd = format!("{day:02}");
    let hh = format!("{hour:02}");
    let min = format!("{minute:02}");
    let ss = format!("{second:02}");
    let date_compact = format!("{yyyy}{mm}{dd}");
    let time_compact = format!("{hh}{min}{ss}");

    let base_tpl = if template.trim().is_empty() {
        "PinPaste_{yyyyMMdd}_{HHmmss}"
    } else {
        template.trim()
    };

    let mut rendered = base_tpl
        .replace("{yyyyMMdd}", &date_compact)
        .replace("{HHmmss}", &time_compact)
        .replace("{yyyy}", &yyyy)
        .replace("{MM}", &mm)
        .replace("{dd}", &dd)
        .replace("{HH}", &hh)
        .replace("{mm}", &min)
        .replace("{ss}", &ss);

    // Strip any old image extension case-insensitively so the selected OutputImageFormat always wins.
    let lower_rendered = rendered.to_ascii_lowercase();
    for old_ext in [".jpeg", ".png", ".jpg", ".webp"] {
        if lower_rendered.ends_with(old_ext) {
            rendered.truncate(rendered.len() - old_ext.len());
            break;
        }
    }
    if let Some(prefix) = prefix_override
        && !rendered.starts_with(prefix)
    {
        rendered = format!("{prefix}{rendered}");
    }
    format!("{rendered}.{}", format.extension())
}

/// Format an output filename using the current wall clock timestamp plus `tz_offset_secs`
/// (seconds east of UTC, e.g. `+28800` for UTC+8 / `+32400` for UTC+9).
pub fn format_output_filename_with_offset(
    template: &str,
    format: OutputImageFormat,
    tz_offset_secs: i64,
    prefix_override: Option<&str>,
) -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_output_filename_at(
        template,
        format,
        secs.saturating_add(tz_offset_secs),
        prefix_override,
    )
}

/// Format an output filename using UTC wall clock timestamp (prefer `format_output_filename_with_offset`
/// when platform timezone offset is available).
pub fn format_output_filename(
    template: &str,
    format: OutputImageFormat,
    prefix_override: Option<&str>,
) -> String {
    format_output_filename_with_offset(template, format, 0, prefix_override)
}

/// Reserve the name and write the file in one operation, including concurrent saves.
pub fn write_unique_output(dir: &Path, filename: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::{ErrorKind, Write};

    let initial = dir.join(filename);
    if let Some(parent) = initial.parent() {
        fs::create_dir_all(parent)?;
    }
    let stem = initial
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("PinPaste");
    let ext = initial
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png");
    for index in 0..10_000 {
        let path = if index == 0 {
            initial.clone()
        } else {
            initial.with_file_name(format!("{stem}_{index}.{ext}"))
        };
        let mut file = match fs::File::create_new(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        if let Err(err) = file.write_all(bytes) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(err);
        }
        return Ok(path);
    }
    Err(std::io::Error::new(
        ErrorKind::AlreadyExists,
        "no available output name",
    ))
}

/// Howard Hinnant's exact civil-from-days algorithm converting UTC Unix seconds into
/// `(year, month, day, hour, minute, second)` in pure safe Rust.
fn civil_datetime_from_unix(unix_secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400) as u32;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + i64::from(m <= 2);
    (year, m, d, hour, minute, second)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub schema_version: u32,
    pub general: GeneralConfig,
    pub snip: SnipConfig,
    pub pin: PinConfig,
    pub output: OutputConfig,
    pub hotkeys: HotkeyConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            general: GeneralConfig::default(),
            snip: SnipConfig::default(),
            pin: PinConfig::default(),
            output: OutputConfig::default(),
            hotkeys: HotkeyConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub locale: Locale,
    pub theme: ThemeMode,
    pub auto_check_updates: bool,
    pub auto_install_updates: bool,
    pub skipped_update: String,
    pub remind_update_after: u64,
    pub failed_update: String,
    pub pending_update: String,
    pub launch_at_login: bool,
    pub show_tray_icon: bool,
    pub check_permissions_on_start: bool,
    /// Set only by "Later" in the Accessibility guide. Replaces `accessibility_guide_seen`,
    /// which earlier versions also set without access having been granted.
    pub accessibility_guide_dismissed: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            locale: Locale::system(),
            theme: ThemeMode::System,
            auto_check_updates: true,
            auto_install_updates: true,
            skipped_update: String::new(),
            remind_update_after: 0,
            failed_update: String::new(),
            pending_update: String::new(),
            launch_at_login: false,
            show_tray_icon: true,
            check_permissions_on_start: true,
            accessibility_guide_dismissed: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SnipConfig {
    pub auto_detect_windows: bool,
    pub auto_detect_ui_elements: bool,
    pub capture_cursor: bool,
    pub mask_opacity: f32,
    pub border_color: Rgba8,
    pub show_magnifier: bool,
    pub max_history_items: usize,
    pub remember_last_tool: bool,
    /// See `AnnotationStyle::mosaic_from_original`.
    pub mosaic_from_original: bool,
    /// Per-tool remembered annotation styles keyed by `AnnotationTool::config_key()`.
    #[serde(default)]
    pub tool_styles: BTreeMap<String, AnnotationStyle>,
    /// Per-tool remembered custom color-picker swatches (MRU, up to 8 per tool).
    #[serde(default)]
    pub tool_custom_colors: BTreeMap<String, Vec<Rgba8>>,
}

impl Default for SnipConfig {
    fn default() -> Self {
        Self {
            auto_detect_windows: true,
            auto_detect_ui_elements: !cfg!(feature = "mas"),
            capture_cursor: false,
            mask_opacity: 0.45,
            border_color: Rgba8::rgb(244, 244, 245),
            show_magnifier: true,
            max_history_items: 20,
            remember_last_tool: true,
            mosaic_from_original: false,
            tool_styles: BTreeMap::new(),
            tool_custom_colors: BTreeMap::new(),
        }
    }
}

impl SnipConfig {
    /// The style `tool` starts with: the last one used if the user wants that remembered,
    /// otherwise the default of the tool.
    pub fn style_for_tool(&self, tool: AnnotationTool) -> AnnotationStyle {
        let last = self.tool_styles.get(tool.config_key());
        last.filter(|_| self.remember_last_tool)
            .copied()
            .unwrap_or_else(|| AnnotationStyle::default_for_tool(tool))
    }

    /// Persist `style` under `tool`'s independent preset slot.
    pub fn set_style_for_tool(&mut self, tool: AnnotationTool, style: AnnotationStyle) {
        if tool.has_persistent_style() {
            self.tool_styles.insert(tool.config_key().into(), style);
        }
    }

    /// Return the MRU custom picker swatches remembered for `tool`.
    pub fn custom_colors_for_tool(&self, tool: AnnotationTool) -> Vec<Rgba8> {
        self.tool_custom_colors
            .get(tool.config_key())
            .cloned()
            .unwrap_or_default()
    }

    /// Record a custom color picked via the color wheel for `tool` (deduplicated, MRU, max 8).
    pub fn record_custom_color(&mut self, tool: AnnotationTool, color: Rgba8) {
        if !tool.has_persistent_style() {
            return;
        }
        let list = self
            .tool_custom_colors
            .entry(tool.config_key().into())
            .or_default();
        list.retain(|&c| c != color);
        list.insert(0, color);
        list.truncate(8);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PinConfig {
    pub default_opacity: f32,
    pub max_live_gpu_windows: usize,
    pub shadow_enabled: bool,
    pub zoom_step_percent: f32,
    pub double_click_action: PinDoubleClickAction,
    pub auto_backup_pins: bool,
    pub restore_pins_on_launch: bool,
}

impl Default for PinConfig {
    fn default() -> Self {
        Self {
            default_opacity: 1.0,
            max_live_gpu_windows: 16,
            shadow_enabled: true,
            zoom_step_percent: 10.0,
            double_click_action: PinDoubleClickAction::Hide,
            auto_backup_pins: true,
            restore_pins_on_launch: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputConfig {
    pub quick_save_dir: PathBuf,
    /// Hex-encoded macOS Security-Scoped Bookmark (`NSURLBookmarkCreationWithSecurityScope`)
    /// persisted for Mac App Store sandboxed Quick Save access across app restarts.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub quick_save_bookmark: String,
    pub filename_template: String,
    pub default_format: OutputImageFormat,
    pub jpeg_quality: u8,
    pub copy_as_png_and_dib: bool,
}

impl Default for OutputConfig {
    fn default() -> Self {
        let default_dir = directories::UserDirs::new()
            .and_then(|u| u.picture_dir().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            quick_save_dir: default_dir.join("PinPaste"),
            quick_save_bookmark: String::new(),
            filename_template: "PinPaste_{yyyyMMdd}_{HHmmss}.png".into(),
            default_format: OutputImageFormat::Png,
            jpeg_quality: 92,
            copy_as_png_and_dib: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub snip: String,
    pub paste_pin: String,
    pub toggle_all_pins: String,
    pub toggle_click_through: String,
    pub quick_snip_copy: Option<String>,
    pub replay_last_snip: Option<String>,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            snip: "F1".into(),
            paste_pin: "F3".into(),
            toggle_all_pins: "Shift+F3".into(),
            toggle_click_through: "Shift+F4".into(),
            quick_snip_copy: None,
            replay_last_snip: None,
        }
    }
}

pub struct AppPaths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub config_file: PathBuf,
    pub pin_backup_file: PathBuf,
    pub history_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self, ConfigError> {
        let dirs = ProjectDirs::from("dev", "pinpaste", "PinPaste")
            .ok_or(ConfigError::DirectoryUnavailable)?;
        let config_dir = dirs.config_dir().to_path_buf();
        let cache_dir = dirs.cache_dir().to_path_buf();
        Ok(Self {
            config_file: config_dir.join("config.toml"),
            pin_backup_file: cache_dir.join("pins_backup.toml"),
            history_dir: cache_dir.join("history"),
            config_dir,
            cache_dir,
        })
    }
}

impl AppConfig {
    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)?;
        let mut cfg: Self = toml::from_str(&text)?;
        // One-time migration from v1 pre-release configs: clear stale `text` & `mosaic` tool
        // presets so updated defaults (White + #EF4444 Red 3px outline text; Pixelate 26px/6px
        // mosaic) take effect cleanly without losing user hotkeys, theme, locale, or other tools.
        if cfg.schema_version < CONFIG_SCHEMA_VERSION {
            if cfg.schema_version < 2 {
                cfg.snip
                    .tool_styles
                    .remove(AnnotationTool::Text.config_key());
                cfg.snip
                    .tool_styles
                    .remove(AnnotationTool::Mosaic.config_key());
            }
            if cfg.schema_version < 3 {
                // Upgrade legacy near-black default fill on Rect/Ellipse to crisp Studio Blue
                // so Filled and Stroke+Fill modes are immediately visible over dark screenshots.
                for tool in [AnnotationTool::Rect, AnnotationTool::Ellipse] {
                    if let Some(st) = cfg.snip.tool_styles.get_mut(tool.config_key())
                        && st.fill_color == Rgba8::rgb(24, 24, 27)
                    {
                        st.fill_color = Rgba8::rgb(59, 130, 246);
                    }
                }
            }
            if cfg.schema_version < 4
                && let Some(st) = cfg.snip.tool_styles.get(AnnotationTool::Rect.config_key())
                && (st.stroke_width - 3.0).abs() < 0.01
                && (st.corner_radius - 4.0).abs() < 0.01
                && st.outline_width <= 0.5
            {
                // Upgrade untouched legacy Rect preset to the crisp 2px stroke + 1px dual white
                // border + 2px corner radius default while preserving customized user styles.
                cfg.snip
                    .tool_styles
                    .remove(AnnotationTool::Rect.config_key());
            }
            if cfg.schema_version < 5 {
                if let Some(st) = cfg
                    .snip
                    .tool_styles
                    .get(AnnotationTool::Ellipse.config_key())
                    && (st.stroke_width - 3.0).abs() < 0.01
                    && st.outline_width <= 0.5
                {
                    cfg.snip
                        .tool_styles
                        .remove(AnnotationTool::Ellipse.config_key());
                }
                if let Some(st) = cfg.snip.tool_styles.get(AnnotationTool::Arrow.config_key())
                    && (st.stroke_width - 4.0).abs() < 0.01
                    && st.outline_width <= 0.5
                    && st.arrow_style == crate::annotation::ArrowStyle::Tapered
                {
                    cfg.snip
                        .tool_styles
                        .remove(AnnotationTool::Arrow.config_key());
                }
            }
            if cfg.schema_version < 6
                && let Some(st) = cfg
                    .snip
                    .tool_styles
                    .get(AnnotationTool::Polyline.config_key())
                && st.color == Rgba8::rgb(59, 130, 246)
                && (st.stroke_width - 3.0).abs() < 0.01
                && st.outline_width <= 0.5
            {
                // Upgrade untouched legacy blue Polyline preset to studio default Red (#EF4444).
                cfg.snip
                    .tool_styles
                    .remove(AnnotationTool::Polyline.config_key());
            }
            if cfg.schema_version < 7 {
                // Ensure Brush defaults to brand Red (#EF4444) across upgraded configs and clean
                // up any stale v1 pre-isolation tool presets (`mosaic_block_size == 5` or legacy
                // un-outlined blue StepNumber).
                if let Some(st) = cfg
                    .snip
                    .tool_styles
                    .get_mut(AnnotationTool::Brush.config_key())
                {
                    st.color = crate::annotation::DEFAULT_ANNOTATION_RED;
                    st.fill_color = crate::annotation::DEFAULT_ANNOTATION_RED;
                    if st.mosaic_block_size == 5
                        && (st.stroke_width - 4.0).abs() < 0.01
                        && st.outline_width <= 0.5
                    {
                        cfg.snip
                            .tool_styles
                            .remove(AnnotationTool::Brush.config_key());
                    }
                }
                if let Some(st) = cfg
                    .snip
                    .tool_styles
                    .get(AnnotationTool::Highlighter.config_key())
                    && st.mosaic_block_size == 5
                    && st.color == Rgba8::rgb(34, 197, 94)
                {
                    cfg.snip
                        .tool_styles
                        .remove(AnnotationTool::Highlighter.config_key());
                }
                if let Some(st) = cfg
                    .snip
                    .tool_styles
                    .get(AnnotationTool::StepNumber.config_key())
                    && st.color == Rgba8::rgb(59, 130, 246)
                    && st.outline_width <= 0.5
                {
                    cfg.snip
                        .tool_styles
                        .remove(AnnotationTool::StepNumber.config_key());
                }
            }
            cfg.schema_version = CONFIG_SCHEMA_VERSION;
            let _ = cfg.save_atomic(path);
        }
        #[cfg(feature = "mas")]
        {
            cfg.snip.auto_detect_ui_elements = false;
        }
        Ok(cfg)
    }

    /// Atomic write (write temp file then rename) to prevent corrupting config on crash.
    pub fn save_atomic(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, body)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    // A stored "seen" ended setup after the first permission on every later launch.
    #[test]
    fn accessibility_is_offered_again_after_an_older_version_marked_it_seen() {
        let old: super::AppConfig =
            toml::from_str("[general]\naccessibility_guide_seen = true").unwrap();
        assert!(!old.general.accessibility_guide_dismissed);
    }

    #[test]
    fn update_defaults_keep_an_explicit_opt_out() {
        let legacy: super::AppConfig =
            toml::from_str("[general]\nauto_check_updates = false").unwrap();
        assert!(!legacy.general.auto_check_updates);
        let fresh: super::AppConfig = toml::from_str("[general]").unwrap();
        assert!(fresh.general.auto_check_updates && fresh.general.auto_install_updates);
    }
    use super::*;

    #[test]
    fn simultaneous_saves_preserve_every_file() {
        let dir = std::env::temp_dir().join(format!("pinpaste_output_{}", std::process::id()));
        let workers: Vec<_> = (0..8u8)
            .map(|i| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    let path = write_unique_output(&dir, "date/same.png", &[i]).unwrap();
                    (path, i)
                })
            })
            .collect();
        let results: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
        for (path, byte) in results {
            assert_eq!(fs::read(path).unwrap(), [byte]);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn roundtrips_default_config_toml() {
        let cfg = AppConfig::default();
        let encoded = toml::to_string_pretty(&cfg).unwrap();
        let decoded: AppConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.hotkeys.snip, "F1");
        assert_eq!(decoded.hotkeys.paste_pin, "F3");
        assert_eq!(decoded.schema_version, CONFIG_SCHEMA_VERSION);
    }

    #[test]
    fn roundtrips_per_tool_annotation_styles_in_toml() {
        use crate::annotation::{ArrowStyle, ShapeFillMode, StrokeAlign, StrokeDash};

        let mut cfg = AppConfig::default();
        let mut rect_style = AnnotationStyle::default_for_tool(AnnotationTool::Rect);
        rect_style.color = Rgba8::rgb(59, 130, 246);
        rect_style.fill_color = Rgba8::rgb(24, 24, 27);
        rect_style.stroke_width = 5.0;
        rect_style.stroke_align = StrokeAlign::Inside;
        rect_style.stroke_dash = StrokeDash::Dashed;
        rect_style.set_fill_mode(ShapeFillMode::StrokeAndFill);
        rect_style.corner_radius = 10.0;
        cfg.snip
            .set_style_for_tool(AnnotationTool::Rect, rect_style);

        let mut arrow_style = AnnotationStyle::default_for_tool(AnnotationTool::Arrow);
        arrow_style.arrow_style = ArrowStyle::Double;
        cfg.snip
            .set_style_for_tool(AnnotationTool::Arrow, arrow_style);

        let encoded = toml::to_string_pretty(&cfg).unwrap();
        let decoded: AppConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(
            decoded.snip.style_for_tool(AnnotationTool::Rect),
            rect_style
        );
        assert_eq!(
            decoded
                .snip
                .style_for_tool(AnnotationTool::Arrow)
                .arrow_style,
            ArrowStyle::Double
        );
        // Unsaved tool still returns its tailored default (e.g. translucent yellow highlighter)
        let hi = decoded.snip.style_for_tool(AnnotationTool::Highlighter);
        assert_eq!(hi.color, Rgba8::rgb(234, 179, 8));
    }

    #[test]
    fn tools_start_with_their_last_style_only_if_it_is_to_be_remembered() {
        let mut snip = SnipConfig::default();
        let mut style = snip.style_for_tool(AnnotationTool::Mosaic);
        assert_eq!(style.mosaic_block_size, 6);
        style.mosaic_block_size = 11;
        snip.set_style_for_tool(AnnotationTool::Mosaic, style);
        let block = |snip: &SnipConfig| {
            let style = snip.style_for_tool(AnnotationTool::Mosaic);
            style.mosaic_block_size
        };
        assert_eq!(block(&snip), 11);
        snip.remember_last_tool = false;
        assert_eq!(block(&snip), 6);
    }

    #[test]
    fn redactions_hide_what_they_cover_unless_the_user_asks_otherwise() {
        let older: AppConfig = toml::from_str("[snip]\nremember_last_tool = true").unwrap();
        assert!(!older.snip.mosaic_from_original);

        let mut cfg = AppConfig::default();
        assert!(!cfg.snip.mosaic_from_original);
        cfg.snip.mosaic_from_original = true;
        let encoded = toml::to_string_pretty(&cfg).unwrap();
        let decoded: AppConfig = toml::from_str(&encoded).unwrap();
        assert!(decoded.snip.mosaic_from_original);
    }

    #[test]
    fn migrates_v1_config_clearing_stale_text_and_mosaic_while_preserving_other_settings() {
        let dir = std::env::temp_dir().join(format!("pinpaste_mig_{}", std::process::id()));
        let path = dir.join("config.toml");
        let _ = fs::create_dir_all(&dir);
        let v1_toml = r#"
schema_version = 1

[general]
locale = "zh-CN"

[hotkeys]
snip = "F2"

[snip.tool_styles.rect]
stroke_width = 9.0

[snip.tool_styles.text]
color = { r = 239, g = 68, b = 68, a = 255 }
outline_color = { r = 239, g = 68, b = 68, a = 255 }
outline_width = 3.0
text_effect = "outline"

[snip.tool_styles.mosaic]
mosaic_effect = "blur"
stroke_width = 16.0
"#;
        fs::write(&path, v1_toml).unwrap();
        let migrated = AppConfig::load_or_default(&path).unwrap();
        assert_eq!(migrated.schema_version, CONFIG_SCHEMA_VERSION);
        assert_eq!(migrated.hotkeys.snip, "F2");
        assert_eq!(
            migrated
                .snip
                .style_for_tool(AnnotationTool::Rect)
                .stroke_width,
            9.0
        );
        // Stale v1 red-on-red text & old blur mosaic cleanly reset to v2 defaults
        let text_st = migrated.snip.style_for_tool(AnnotationTool::Text);
        assert_eq!(text_st.color, Rgba8::rgb(255, 255, 255));
        assert_eq!(text_st.outline_color, Rgba8::rgb(239, 68, 68));
        assert_eq!(
            migrated
                .snip
                .style_for_tool(AnnotationTool::Mosaic)
                .mosaic_effect,
            crate::annotation::MosaicEffect::Pixelate
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn formats_output_filename_template_and_extension() {
        // 2026-12-19T14:05:09Z
        let unix_secs = 1_797_689_109;
        let name = format_output_filename_at(
            "PinPaste_{yyyyMMdd}_{HHmmss}.png",
            OutputImageFormat::Jpeg,
            unix_secs,
            None,
        );
        assert_eq!(name, "PinPaste_20261219_140509.jpg");

        let custom = format_output_filename_at(
            "shot_{yyyy}-{MM}-{dd}_{HH}-{mm}-{ss}",
            OutputImageFormat::WebP,
            unix_secs,
            None,
        );
        assert_eq!(custom, "shot_2026-12-19_14-05-09.webp");

        // UTC+9 (Tokyo/Seoul) shifts 14:05:09Z -> 23:05:09
        let shifted = format_output_filename_at(
            "PinPaste_{yyyyMMdd}_{HHmmss}.png",
            OutputImageFormat::Png,
            unix_secs + 9 * 3600,
            None,
        );
        assert_eq!(shifted, "PinPaste_20261219_230509.png");
    }

    #[test]
    fn persists_per_tool_custom_color_palettes_in_mru_order() {
        let mut cfg = AppConfig::default();
        for i in 0..10u8 {
            cfg.snip
                .record_custom_color(AnnotationTool::Text, Rgba8::rgb(10 + i * 20, 80, 200));
        }
        // Re-picking an older color promotes it to index 0 without duplicating
        let promoted = Rgba8::rgb(10 + 4 * 20, 80, 200);
        cfg.snip.record_custom_color(AnnotationTool::Text, promoted);
        // Separate tool keeps its own independent custom palette
        let rect_color = Rgba8::rgb(42, 199, 123);
        cfg.snip
            .record_custom_color(AnnotationTool::Rect, rect_color);

        let text_colors = cfg.snip.custom_colors_for_tool(AnnotationTool::Text);
        assert_eq!(text_colors.len(), 8);
        assert_eq!(text_colors[0], promoted);
        assert_eq!(
            text_colors.iter().filter(|&&c| c == promoted).count(),
            1,
            "custom colors must deduplicate"
        );
        assert_eq!(
            cfg.snip.custom_colors_for_tool(AnnotationTool::Rect),
            vec![rect_color]
        );

        let encoded = toml::to_string_pretty(&cfg).unwrap();
        let decoded: AppConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(
            decoded.snip.custom_colors_for_tool(AnnotationTool::Text),
            text_colors
        );
        assert_eq!(
            decoded.snip.custom_colors_for_tool(AnnotationTool::Rect),
            vec![rect_color]
        );
    }

    #[test]
    fn migrates_v6_config_upgrading_brush_default_color_to_brand_red() {
        let dir = std::env::temp_dir().join(format!("pinpaste_mig_v7_{}", std::process::id()));
        let path = dir.join("config.toml");
        let _ = fs::create_dir_all(&dir);
        let v6_toml = r#"
schema_version = 6

[snip.tool_styles.brush]
stroke_width = 7.0
color = { r = 34, g = 197, b = 94, a = 255 }
fill_color = { r = 34, g = 197, b = 94, a = 255 }

[snip.tool_styles.highlighter]
stroke_width = 14.0
opacity = 0.45
mosaic_block_size = 5
color = { r = 34, g = 197, b = 94, a = 255 }
"#;
        fs::write(&path, v6_toml).unwrap();
        let migrated = AppConfig::load_or_default(&path).unwrap();
        assert_eq!(migrated.schema_version, CONFIG_SCHEMA_VERSION);
        let brush = migrated.snip.style_for_tool(AnnotationTool::Brush);
        assert_eq!(brush.color, Rgba8::rgb(239, 68, 68));
        assert!((brush.stroke_width - 7.0).abs() < 1e-4);
        let hi = migrated.snip.style_for_tool(AnnotationTool::Highlighter);
        assert_eq!(hi.color, Rgba8::rgb(234, 179, 8));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_save_bookmark_omits_when_empty_and_roundtrips_when_set() {
        let mut cfg = AppConfig::default();
        let default_toml = toml::to_string_pretty(&cfg).unwrap();
        assert!(!default_toml.contains("quick_save_bookmark"));
        assert_eq!(cfg.snip.auto_detect_ui_elements, !cfg!(feature = "mas"));

        cfg.output.quick_save_bookmark = "626f6f6b6d61726b".into();
        let encoded = toml::to_string_pretty(&cfg).unwrap();
        assert!(encoded.contains("quick_save_bookmark"));
        let decoded: AppConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.output.quick_save_bookmark, "626f6f6b6d61726b");
    }
}
