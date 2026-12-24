use std::sync::Arc;

use serde::Deserialize;

use crate::config::Locale;

/// Metadata & embedded TOML payload for one built-in UI language.
///
/// Adding a new language only requires:
/// 1. Adding `assets/locales/<bcp47>.toml` (partial files automatically fall back to English!)
/// 2. Appending one `LocaleDescriptor` entry to `AVAILABLE_LOCALES`.
#[derive(Debug, Clone, Copy)]
pub struct LocaleDescriptor {
    pub code: &'static str,
    pub native_name: &'static str,
    pub english_name: &'static str,
    pub toml_source: &'static str,
}

const EN_US_TOML: &str = include_str!("../../../assets/locales/en-US.toml");

pub const AVAILABLE_LOCALES: &[LocaleDescriptor] = &[
    LocaleDescriptor {
        code: "zh-CN",
        native_name: "简体中文",
        english_name: "Simplified Chinese",
        toml_source: include_str!("../../../assets/locales/zh-CN.toml"),
    },
    LocaleDescriptor {
        code: "zh-TW",
        native_name: "繁體中文",
        english_name: "Traditional Chinese",
        toml_source: include_str!("../../../assets/locales/zh-TW.toml"),
    },
    LocaleDescriptor {
        code: "en-US",
        native_name: "English",
        english_name: "English",
        toml_source: EN_US_TOML,
    },
    LocaleDescriptor {
        code: "ja-JP",
        native_name: "日本語",
        english_name: "Japanese",
        toml_source: include_str!("../../../assets/locales/ja-JP.toml"),
    },
    LocaleDescriptor {
        code: "ko-KR",
        native_name: "한국어",
        english_name: "Korean",
        toml_source: include_str!("../../../assets/locales/ko-KR.toml"),
    },
    LocaleDescriptor {
        code: "de-DE",
        native_name: "Deutsch",
        english_name: "German",
        toml_source: include_str!("../../../assets/locales/de-DE.toml"),
    },
    LocaleDescriptor {
        code: "es-ES",
        native_name: "Español",
        english_name: "Spanish",
        toml_source: include_str!("../../../assets/locales/es-ES.toml"),
    },
    LocaleDescriptor {
        code: "fr-FR",
        native_name: "Français",
        english_name: "French",
        toml_source: include_str!("../../../assets/locales/fr-FR.toml"),
    },
    LocaleDescriptor {
        code: "it-IT",
        native_name: "Italiano",
        english_name: "Italian",
        toml_source: include_str!("../../../assets/locales/it-IT.toml"),
    },
    LocaleDescriptor {
        code: "pt-BR",
        native_name: "Português (Brasil)",
        english_name: "Brazilian Portuguese",
        toml_source: include_str!("../../../assets/locales/pt-BR.toml"),
    },
    LocaleDescriptor {
        code: "ru-RU",
        native_name: "Русский",
        english_name: "Russian",
        toml_source: include_str!("../../../assets/locales/ru-RU.toml"),
    },
];

pub fn available_locales() -> &'static [LocaleDescriptor] {
    AVAILABLE_LOCALES
}

/// Find a registered locale by exact normalized BCP-47 code or primary language prefix.
pub fn find_locale(raw_code: &str) -> Option<&'static LocaleDescriptor> {
    let normalized = Locale::normalize_code(raw_code);
    if let Some(exact) = AVAILABLE_LOCALES
        .iter()
        .find(|d| d.code.eq_ignore_ascii_case(&normalized))
    {
        return Some(exact);
    }
    let primary = normalized.split('-').next().unwrap_or("");
    AVAILABLE_LOCALES.iter().find(|d| {
        d.code
            .split('-')
            .next()
            .is_some_and(|p| p.eq_ignore_ascii_case(primary))
    })
}

/// Resolve `locale` (evaluating `System` via `os_preferred` or environment variables) to an
/// available `LocaleDescriptor`, always falling back safely to `en-US`.
pub fn resolve_locale(locale: &Locale, os_preferred: Option<&str>) -> &'static LocaleDescriptor {
    let fallback = find_locale("en-US").expect("en-US locale must be registered");
    if locale.is_system() {
        let env_lang;
        let candidate = match os_preferred.filter(|s| !s.trim().is_empty()) {
            Some(os) => os,
            None => {
                env_lang = std::env::var("LC_ALL")
                    .or_else(|_| std::env::var("LANG"))
                    .unwrap_or_default();
                env_lang.as_str()
            }
        };
        return find_locale(candidate).unwrap_or(fallback);
    }
    find_locale(locale.as_str()).unwrap_or(fallback)
}

#[derive(Debug, Clone, Deserialize)]
pub struct TrayStrings {
    pub snip: String,
    pub paste: String,
    pub toggle_pins: String,
    pub disable_click_through: String,
    pub settings: String,
    pub quit: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StatusStrings {
    pub ready: String,
    pub hotkey_conflict: String,
    pub permission_missing: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolbarStrings {
    pub select: String,
    pub rect: String,
    pub ellipse: String,
    pub arrow: String,
    pub line: String,
    pub brush: String,
    pub highlighter: String,
    pub spotlight: String,
    pub step_number: String,
    pub mosaic: String,
    pub blur: String,
    pub text: String,
    pub eraser: String,
    pub done: String,
    pub undo: String,
    pub redo: String,
    pub ocr: String,
    pub save: String,
    pub save_as: String,
    pub pin: String,
    pub cancel: String,
    pub copy: String,
    pub stroke_thin: String,
    pub stroke_medium: String,
    pub stroke_thick: String,
    pub stroke_heavy: String,
    pub filled: String,
    pub hollow: String,
    pub fill_both: String,
    pub align_inside: String,
    pub align_center: String,
    pub align_outside: String,
    pub line_solid: String,
    pub line_dashed: String,
    pub arrow_single: String,
    pub arrow_double: String,
    pub arrow_tapered: String,
    pub bold: String,
    pub italic: String,
    pub text_bg_none: String,
    pub text_bg_filled: String,
    pub text_bg_bordered: String,
    pub text_fx_none: String,
    pub text_fx_outline: String,
    pub text_fx_shadow: String,
    pub text_fx_glow: String,
    pub text_fx_3d: String,
    pub color_stroke: String,
    pub color_fill: String,
    pub color_text: String,
    pub color_text_bg: String,
    pub color_outline: String,
    pub color_picker: String,
    pub recent_colors: String,
    pub outline_width: String,
    pub rotation_angle: String,
    pub stroke_width: String,
    pub font_size: String,
    pub corner_radius: String,
    pub mosaic_size: String,
    pub blur_strength: String,
    pub mosaic_blur: String,
    pub mosaic_pixelate: String,
    pub mosaic_brush: String,
    pub mosaic_rect: String,
    pub step_next: String,
    pub scrubber_hint: String,
    pub opacity: String,
    pub text_placeholder: String,
    pub delete_selected: String,
    pub copy_hint_keys: String,
    pub pin_hint_keys: String,
    pub cancel_hint_keys: String,
    pub hex_input_hint: String,
    pub idle_selection_hint: String,
    pub select_idle_hint: String,
    pub rect_hint: String,
    pub ellipse_hint: String,
    pub shape_selected_hint: String,
    pub arrow_hint: String,
    pub arrow_selected_hint: String,
    pub polyline_idle_hint: String,
    pub polyline_building_hint: String,
    pub polyline_selected_hint: String,
    pub polyline_finish: String,
    pub spotlight_hint: String,
    pub mosaic_rect_hint: String,
    pub text_idle_hint: String,
    pub text_selected_hint: String,
    pub eraser_hint: String,
    pub step_next_hint: String,
    pub toggle_off_suffix: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MagnifierStrings {
    pub hint: String,
    pub select_hint: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PinMenuStrings {
    pub annotate: String,
    pub annotate_done: String,
    pub copy: String,
    pub save: String,
    pub save_as: String,
    pub ocr: String,
    pub rotate_cw: String,
    pub rotate_ccw: String,
    pub flip_h: String,
    pub flip_v: String,
    pub reset_scale: String,
    pub thumbnail: String,
    pub restore_size: String,
    pub color_picker: String,
    pub opacity: String,
    pub click_through: String,
    pub click_through_hint: String,
    pub group_label: String,
    pub group_default: String,
    pub group_work: String,
    pub group_ref: String,
    pub hide: String,
    pub destroy: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HudStrings {
    pub copied: String,
    pub saved: String,
    pub color_copied: String,
    pub thumbnail_on: String,
    pub thumbnail_off: String,
    pub click_through_on: String,
    pub picker_hint: String,
    pub ocr_running: String,
    pub ocr_copied: String,
    pub ocr_empty: String,
    pub annotate_on: String,
    pub annotate_off: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToastStrings {
    pub snip_copied: String,
    pub snip_saved: String,
    pub snip_saved_as: String,
    pub snip_save_failed: String,
    pub snip_copy_failed: String,
    pub snip_capture_failed: String,
    pub color_copied: String,
    pub ocr_running: String,
    pub ocr_running_detail: String,
    pub ocr_success: String,
    pub ocr_empty: String,
    pub ocr_failed: String,
    pub history_empty: String,
    pub clipboard_empty: String,
    pub pins_batch_pasted: String,
    pub pins_hidden: String,
    pub pins_shown: String,
    pub pins_none: String,
    pub pin_hidden: String,
    pub pin_destroyed: String,
    pub pin_copied_destroyed: String,
    pub pin_copied: String,
    pub pin_saved: String,
    pub pin_click_through_on: String,
    pub pin_click_through_hint: String,
    pub click_through_cleared: String,
    pub click_through_none: String,
    pub group_switched: String,
    pub group_moved: String,
    pub save_dir_updated: String,
    pub locale_updated: String,
    pub theme_updated: String,
    pub autostart_on: String,
    pub autostart_off: String,
    pub autostart_failed: String,
    pub pin_annotate_on: String,
    pub pin_annotate_off: String,
    pub pin_annotate_hint: String,
    pub hotkey_conflict: String,
    pub hotkey_conflict_hint: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PermissionDialogStrings {
    pub title: String,
    pub body: String,
    pub accessibility_body: String,
    pub dock_title: String,
    pub dock_hint: String,
    pub recovery: String,
    pub restart_hint: String,
    pub restart: String,
    pub open_settings: String,
    pub later: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SettingsStrings {
    pub auto_update: String,
    pub auto_install: String,
    pub cancel_update: String,
    pub retry_update: String,
    pub skip_update: String,
    pub later_update: String,
    pub update_waiting: String,
    pub update_success: String,
    pub update_rollback: String,
    pub update_notes: String,
    pub update_pins: String,
    pub update_pending: String,

    pub check_update: String,
    pub checking_update: String,
    pub install_update: String,
    pub installing_update: String,
    pub latest_update: String,
    pub update_found_title: String,
    pub update_current_title: String,
    pub update_check_failed: String,
    pub update_ok: String,
    pub available_update: String,
    pub update_failed: String,
    pub managed_update: String,
    pub tab_general: String,
    pub tab_snip: String,
    pub tab_pin: String,
    pub tab_output: String,
    pub tab_hotkeys: String,
    pub on: String,
    pub off: String,
    pub close: String,
    pub locale: String,
    pub locale_system: String,
    pub locale_zh: String,
    pub locale_en: String,
    pub theme: String,
    pub theme_system: String,
    pub theme_dark: String,
    pub theme_light: String,
    pub launch_at_login: String,
    pub show_tray: String,
    pub check_perm: String,
    pub restore_pins: String,
    pub perm_screen: String,
    pub perm_accessibility: String,
    pub perm_granted: String,
    pub perm_denied: String,
    pub perm_open_settings: String,
    pub perm_recheck: String,
    pub auto_detect_windows: String,
    pub auto_detect_ui_elements: String,
    pub show_magnifier: String,
    pub remember_last_tool: String,
    pub mosaic_from_original: String,
    pub mosaic_from_original_hint: String,
    pub mask_opacity: String,
    pub border_color: String,
    pub max_history: String,
    pub double_click_action: String,
    pub dbl_hide: String,
    pub dbl_thumbnail: String,
    pub dbl_close: String,
    pub dbl_copy_close: String,
    pub default_opacity: String,
    pub zoom_step: String,
    pub active_group: String,
    pub auto_backup: String,
    pub pin_tips: String,
    pub pin_ocr_tip: String,
    pub default_format: String,
    pub jpeg_quality: String,
    pub filename_preview: String,
    pub quick_save_dir: String,
    pub browse_dir: String,
    pub open_dir: String,
    pub config_path: String,
    pub hotkey_snip: String,
    pub hotkey_paste: String,
    pub hotkey_toggle_all: String,
    pub hotkey_click_through: String,
    pub record_hotkey: String,
    pub recording_prompt: String,
    pub hotkey_reset: String,
    pub hotkey_applied: String,
    pub hotkey_conflict_prefix: String,
}

fn deserialize_arc<'de, D, T>(deserializer: D) -> Result<Arc<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Arc::new)
}

#[derive(Debug, Clone, Deserialize)]
pub struct Strings {
    pub app_name: String,
    pub tray: TrayStrings,
    pub status: StatusStrings,
    #[serde(deserialize_with = "deserialize_arc")]
    pub toolbar: Arc<ToolbarStrings>,
    pub magnifier: MagnifierStrings,
    pub pin_menu: PinMenuStrings,
    pub hud: HudStrings,
    pub toast: ToastStrings,
    pub permission_dialog: PermissionDialogStrings,
    pub settings: SettingsStrings,
}

fn merge_toml_values(base: &mut toml::Value, overlay: toml::Value) {
    match (base, overlay) {
        (toml::Value::Table(base_map), toml::Value::Table(overlay_map)) => {
            for (k, v) in overlay_map {
                match base_map.get_mut(&k) {
                    Some(existing) => merge_toml_values(existing, v),
                    None => {
                        base_map.insert(k, v);
                    }
                }
            }
        }
        (slot, replacement) => *slot = replacement,
    }
}

impl Strings {
    /// Load strings for `locale` using `os_preferred` when `locale` is `"system"`.
    /// Any key missing from a partial translation automatically falls back to `en-US`.
    pub fn for_locale_with_os(locale: &Locale, os_preferred: Option<&str>) -> Self {
        let desc = resolve_locale(locale, os_preferred);
        Self::from_toml_with_english_fallback(desc.toml_source)
    }

    pub fn for_locale(locale: &Locale) -> Self {
        Self::for_locale_with_os(locale, None)
    }

    /// Parse `overlay_toml` on top of the complete English base table so partial community
    /// translations never fail to deserialize.
    pub fn from_toml_with_english_fallback(overlay_toml: &str) -> Self {
        let mut base: toml::Value =
            toml::from_str(EN_US_TOML).expect("embedded en-US TOML must be valid");
        if overlay_toml != EN_US_TOML
            && let Ok(overlay) = toml::from_str::<toml::Value>(overlay_toml)
        {
            merge_toml_values(&mut base, overlay);
        }
        base.try_into()
            .expect("merged locale TOML must match Strings schema")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_all_registered_locales_without_missing_keys() {
        for desc in available_locales() {
            // Verify every registered TOML deserializes strictly even WITHOUT English fallback.
            let strict: Strings = toml::from_str(desc.toml_source)
                .unwrap_or_else(|e| panic!("locale {} TOML invalid/incomplete: {e}", desc.code));
            assert_eq!(strict.app_name, "PinPaste");
            assert!(!strict.settings.tab_general.is_empty());
            assert!(!strict.toolbar.step_number.is_empty());
        }
        let zh = Strings::for_locale(&Locale::zh_cn());
        let tw = Strings::for_locale(&Locale::zh_tw());
        let en = Strings::for_locale(&Locale::en_us());
        let ja = Strings::for_locale(&Locale::ja_jp());
        assert_eq!(zh.toolbar.ocr, "识字");
        assert_eq!(tw.toolbar.ocr, "文字辨識");
        assert_eq!(en.toolbar.ocr, "OCR");
        assert_eq!(ja.toolbar.ocr, "文字認識");
    }

    #[test]
    fn locale_matching_and_persistence() {
        for (raw, expected) in [
            ("zh-Hant-MO", "zh-TW"),
            ("zh-Hans-TW", "zh-CN"),
            ("zh-HK-u-nu-hanidec", "zh-TW"),
            ("ko_KR.UTF-8", "ko-KR"),
            ("de-AT", "de-DE"),
            ("es-419", "es-ES"),
            ("fr_CA", "fr-FR"),
            ("it", "it-IT"),
            ("pt-PT", "pt-BR"),
            ("ru", "ru-RU"),
        ] {
            assert_eq!(resolve_locale(&Locale::system(), Some(raw)).code, expected);
            assert_eq!(
                resolve_locale(&Locale::from_code(raw), Some("en")).code,
                expected
            );
        }
        for desc in available_locales() {
            let mut config = crate::config::AppConfig::default();
            config.general.locale = Locale::from_code(desc.code);
            let saved = toml::to_string(&config).unwrap();
            let restored: crate::config::AppConfig = toml::from_str(&saved).unwrap();
            assert_eq!(restored.general.locale.as_str(), desc.code);
            let translated = Strings::for_locale(&restored.general.locale);
            assert_eq!(
                translated.tray.snip,
                toml::from_str::<Strings>(desc.toml_source)
                    .unwrap()
                    .tray
                    .snip
            );
        }
    }

    #[test]
    fn partial_locale_falls_back_to_english_cleanly() {
        let partial = r#"
[settings]
tab_general = "Allgemein"
"#;
        let s = Strings::from_toml_with_english_fallback(partial);
        assert_eq!(s.settings.tab_general, "Allgemein");
        assert_eq!(s.settings.tab_hotkeys, "Hotkeys");
        assert_eq!(s.toolbar.copy, "Copy");
    }

    #[test]
    fn legacy_snake_case_locale_codes_deserialize_and_resolve() {
        let legacy: crate::config::AppConfig =
            toml::from_str("[general]\nlocale = \"zh_cn\"\n").unwrap();
        assert_eq!(legacy.general.locale, Locale::zh_cn());
        assert_eq!(
            resolve_locale(&Locale::system(), Some("zh-Hant-TW")).code,
            "zh-TW"
        );
        assert_eq!(
            resolve_locale(&Locale::system(), Some("ja-JP")).code,
            "ja-JP"
        );
        assert_eq!(
            resolve_locale(&Locale::system(), Some("sv-SE")).code,
            "en-US"
        );
    }
}
