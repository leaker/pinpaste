use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, BorrowAppContext, Context, Entity, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PathPromptOptions, Pixels, Point, Render,
    ScrollEvent, StatefulInteractiveElement, Styled, Window, deferred, div, px, rgb, rgba,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::config::{
    HotkeyConfig, Locale, OutputImageFormat, PinDoubleClickAction, ThemeMode,
    format_output_filename_with_offset,
};
use pinpaste_core::i18n::{SettingsStrings, Strings, available_locales, resolve_locale};
use pinpaste_core::pin::PinGroupId;
use pinpaste_platform::autostart;
use pinpaste_platform::permission::{PermissionKind, PermissionState};
use pinpaste_platform::tray::TrayGuard;

use crate::gpui_compat;
use crate::icons::Icon;
use crate::scrubber::{
    ScrubKeyOutcome, ScrubPointerEnd, ScrubberSpec, ScrubberState, scroll_delta_y, scrubber_pill,
};
use crate::state::{AppServices, AppStore, ConfigStore, PinManager};
use crate::theme::ThemePalette;
use crate::toast::ToastManager;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsScrubberId {
    MaskOpacity,
    MaxHistory,
    PinDefaultOpacity,
    PinZoomStep,
    JpegQuality,
}

const SPEC_MASK_OPACITY: ScrubberSpec = ScrubberSpec::new(15.0, 85.0, 5.0, 4.0, "%");
const SPEC_MAX_HISTORY: ScrubberSpec = ScrubberSpec::new(5.0, 100.0, 5.0, 4.0, "");
const SPEC_PIN_OPACITY: ScrubberSpec = ScrubberSpec::new(10.0, 100.0, 5.0, 4.0, "%");
const SPEC_PIN_ZOOM_STEP: ScrubberSpec = ScrubberSpec::new(2.0, 50.0, 1.0, 4.0, "%");
const SPEC_JPEG_QUALITY: ScrubberSpec = ScrubberSpec::new(10.0, 100.0, 1.0, 3.0, "%");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Snip,
    Pin,
    Output,
    Hotkeys,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyTarget {
    Snip,
    PastePin,
    ToggleAllPins,
    ToggleClickThrough,
}

#[cfg(target_os = "macos")]
const SNIP_HOTKEY_PRESETS: [&str; 3] = ["F1", "Alt+1", "Cmd+Shift+A"];
#[cfg(not(target_os = "macos"))]
const SNIP_HOTKEY_PRESETS: [&str; 3] = ["F1", "Alt+1", "Ctrl+Shift+A"];

#[cfg(target_os = "macos")]
const PIN_HOTKEY_PRESETS: [&str; 3] = ["F3", "Alt+3", "Cmd+Shift+P"];
#[cfg(not(target_os = "macos"))]
const PIN_HOTKEY_PRESETS: [&str; 3] = ["F3", "Alt+3", "Ctrl+Shift+P"];

const TOGGLE_HOTKEY_PRESETS: [&str; 2] = ["Shift+F3", "Alt+Shift+3"];
const ESCAPE_HOTKEY_PRESETS: [&str; 2] = ["Shift+F4", "Alt+Shift+4"];

const BORDER_COLOR_PRESETS: [Rgba8; 6] = [
    Rgba8::rgb(244, 244, 245), // Studio White
    Rgba8::rgb(14, 165, 233),  // Sky Blue
    Rgba8::rgb(239, 68, 68),   // Red
    Rgba8::rgb(40, 167, 102),  // Emerald
    Rgba8::rgb(234, 179, 8),   // Amber
    Rgba8::rgb(168, 85, 247),  // Purple
];

const MASK_OPACITY_PRESETS: [(&str, f32); 3] = [("30%", 0.30), ("45%", 0.45), ("60%", 0.60)];
const MAX_HISTORY_PRESETS: [usize; 3] = [10, 20, 50];
const DEFAULT_OPACITY_PRESETS: [(&str, f32); 3] = [("100%", 1.0), ("85%", 0.85), ("70%", 0.70)];
const ZOOM_STEP_PRESETS: [(&str, f32); 3] = [("5%", 5.0), ("10%", 10.0), ("20%", 20.0)];
const JPEG_QUALITY_PRESETS: [u8; 3] = [75, 85, 92];

/// Convert a GPUI `Keystroke` into a canonical `global-hotkey` binding string (e.g., `Cmd+Shift+E`,
/// `Alt+1`, `F2`). Returns `None` for bare modifier presses or unsupported keys.
pub fn format_keystroke_for_hotkey(ks: &Keystroke) -> Option<String> {
    let raw = ks.key.as_str();
    let lower = raw.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "shift" | "control" | "alt" | "platform" | "super" | "meta" | "command" | "option" | "fn"
    ) {
        return None;
    }

    let key_part = if lower.len() == 1 && lower.chars().all(|c| c.is_ascii_alphanumeric()) {
        lower.to_ascii_uppercase()
    } else if let Some(num) = lower.strip_prefix('f')
        && num.parse::<u8>().is_ok_and(|n| (1..=24).contains(&n))
    {
        format!("F{num}")
    } else {
        match lower.as_str() {
            "space" => "Space".into(),
            "tab" => "Tab".into(),
            "enter" => "Enter".into(),
            "backspace" => "Backspace".into(),
            "delete" => "Delete".into(),
            "insert" => "Insert".into(),
            "home" => "Home".into(),
            "end" => "End".into(),
            "pageup" => "PageUp".into(),
            "pagedown" => "PageDown".into(),
            "printscreen" | "snapshot" => "PrintScreen".into(),
            "up" => "ArrowUp".into(),
            "down" => "ArrowDown".into(),
            "left" => "ArrowLeft".into(),
            "right" => "ArrowRight".into(),
            "-" | "minus" => "Minus".into(),
            "=" | "equal" => "Equal".into(),
            "[" => "BracketLeft".into(),
            "]" => "BracketRight".into(),
            "\\" => "Backslash".into(),
            ";" => "Semicolon".into(),
            "'" => "Quote".into(),
            "," => "Comma".into(),
            "." => "Period".into(),
            "/" => "Slash".into(),
            "`" => "Backquote".into(),
            _ => return None,
        }
    };

    let mut parts: Vec<&str> = Vec::new();
    if ks.modifiers.control {
        parts.push("Ctrl");
    }
    if ks.modifiers.alt {
        parts.push("Alt");
    }
    if ks.modifiers.shift {
        parts.push("Shift");
    }
    if ks.modifiers.platform {
        #[cfg(target_os = "macos")]
        parts.push("Cmd");
        #[cfg(not(target_os = "macos"))]
        parts.push("Super");
    }
    parts.push(&key_part);
    Some(parts.join("+"))
}

/// Native GPUI Preferences window allowing live language changes, Dark/Light/System theme
/// switching, Launch-at-Login management, hotkey recording, native directory picking,
/// permission checking, & atomic persistence of `config.toml`.
pub struct SettingsWindowView {
    active_tab: SettingsTab,
    config: Entity<ConfigStore>,
    focus_handle: FocusHandle,
    recording_hotkey: Option<HotkeyTarget>,
    hotkey_status: Option<String>,
    screen_perm: PermissionState,
    ax_perm: PermissionState,
    last_title: String,
    locale_menu_open: bool,
    os_locale: Option<String>,
    ime_suppressed: bool,
    scrubber: ScrubberState<SettingsScrubberId>,
}

impl SettingsWindowView {
    pub fn new(config: Entity<ConfigStore>, cx: &mut Context<Self>) -> Self {
        #[cfg(all(target_os = "macos", feature = "mas"))]
        {
            let actual_login = autostart::is_launch_at_login_enabled();
            if config.read(cx).config.general.launch_at_login != actual_login {
                config.update(cx, |store, _| {
                    store.config.general.launch_at_login = actual_login;
                });
            }
        }
        cx.observe(&config, |_, _, cx| cx.notify()).detach();
        let perms = Arc::clone(&cx.global::<AppServices>().platform.permissions);
        let screen_perm = perms.check(PermissionKind::ScreenRecording);
        let ax_perm = perms.check(PermissionKind::Accessibility);
        Self {
            active_tab: SettingsTab::General,
            config,
            focus_handle: cx.focus_handle(),
            recording_hotkey: None,
            hotkey_status: None,
            screen_perm,
            ax_perm,
            last_title: String::new(),
            locale_menu_open: false,
            os_locale: pinpaste_platform::preferred_system_locale(),
            ime_suppressed: false,
            scrubber: ScrubberState::default(),
        }
    }

    pub fn set_active_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if let Some((id, val)) = self.scrubber.commit_typing() {
            self.apply_scrubber_value(id, val, true, cx);
        }
        self.scrubber.cancel_all();
        self.recording_hotkey = None;
        self.locale_menu_open = false;
        self.active_tab = tab;
        cx.notify();
    }

    fn apply_scrubber_value(
        &mut self,
        id: SettingsScrubberId,
        val: f32,
        persist: bool,
        cx: &mut Context<Self>,
    ) {
        let mut next_max_history = None;
        self.config.update(cx, |store, cx| {
            match id {
                SettingsScrubberId::MaskOpacity => {
                    store.config.snip.mask_opacity = (val / 100.0).clamp(0.15, 0.85);
                }
                SettingsScrubberId::MaxHistory => {
                    let mh = val.round().clamp(5.0, 100.0) as usize;
                    store.config.snip.max_history_items = mh;
                    next_max_history = persist.then_some(mh);
                }
                SettingsScrubberId::PinDefaultOpacity => {
                    store.config.pin.default_opacity = (val / 100.0).clamp(0.10, 1.0);
                }
                SettingsScrubberId::PinZoomStep => {
                    store.config.pin.zoom_step_percent = val.clamp(2.0, 50.0);
                }
                SettingsScrubberId::JpegQuality => {
                    store.config.output.jpeg_quality = val.round().clamp(10.0, 100.0) as u8;
                }
            }
            if persist {
                store.save();
            }
            cx.notify();
        });
        if let Some(mh) = next_max_history {
            let snip = cx.global::<AppStore>().snip.clone();
            snip.update(cx, |s, cx| s.update_history(mh, None, cx));
        }
    }

    fn begin_scrubber(
        &mut self,
        id: SettingsScrubberId,
        pos: Point<Pixels>,
        current_value: f32,
        spec: ScrubberSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        if let Some((prev_id, prev_val)) =
            self.scrubber
                .begin_pointer(id, f32::from(pos.x), f32::from(pos.y), current_value, spec)
        {
            self.apply_scrubber_value(prev_id, prev_val, true, cx);
        }
        cx.notify();
    }

    fn scroll_scrubber(
        &mut self,
        id: SettingsScrubberId,
        current_value: f32,
        event: &ScrollEvent,
        spec: ScrubberSpec,
        cx: &mut Context<Self>,
    ) {
        let dy = scroll_delta_y(event.delta);
        if let Some(next) =
            self.scrubber
                .apply_scroll(current_value, dy, event.modifiers.shift, spec)
        {
            self.apply_scrubber_value(id, next, true, cx);
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scrubber.is_dragging()
            && let Some((id, val)) = self.scrubber.update_pointer(
                f32::from(event.position.x),
                f32::from(event.position.y),
                event.modifiers.shift,
            )
        {
            self.apply_scrubber_value(id, val, false, cx);
        }
    }

    fn on_mouse_up(&mut self, _event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match self.scrubber.finish_pointer() {
            ScrubPointerEnd::None => {}
            ScrubPointerEnd::EnteredTyping(_) => cx.notify(),
            ScrubPointerEnd::FinishedDrag(id) => {
                self.config.read(cx).save();
                if id == SettingsScrubberId::MaxHistory {
                    let max_items = self.config.read(cx).config.snip.max_history_items;
                    let snip = cx.global::<AppStore>().snip.clone();
                    snip.update(cx, |s, cx| s.update_history(max_items, None, cx));
                }
                cx.notify();
            }
        }
    }

    pub fn set_locale_menu_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.locale_menu_open = open;
        cx.notify();
    }

    pub(crate) fn refresh_permissions(&mut self, cx: &mut Context<Self>) {
        let perms = Arc::clone(&cx.global::<AppServices>().platform.permissions);
        self.screen_perm = perms.check(PermissionKind::ScreenRecording);
        self.ax_perm = perms.check(PermissionKind::Accessibility);
        cx.notify();
    }

    fn update_config(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut ConfigStore)) {
        let (
            locale_changed,
            theme_changed,
            tray_changed,
            show_tray,
            max_hist_changed,
            max_hist,
            backup_turned_on,
            shadow_changed,
            shadow_enabled,
            hotkeys,
            next_strings,
        ) = self.config.update(cx, |store, cx| {
            let old_locale = store.config.general.locale.clone();
            let old_theme = store.config.general.theme;
            let old_tray = store.config.general.show_tray_icon;
            let old_hist = store.config.snip.max_history_items;
            let old_backup = store.config.pin.auto_backup_pins;
            let old_shadow = store.config.pin.shadow_enabled;
            f(store);
            let loc_changed = store.config.general.locale != old_locale;
            let thm_changed = store.config.general.theme != old_theme;
            let tr_changed = store.config.general.show_tray_icon != old_tray;
            let hist_changed = store.config.snip.max_history_items != old_hist;
            let bk_turned_on = !old_backup && store.config.pin.auto_backup_pins;
            let sh_changed = store.config.pin.shadow_enabled != old_shadow;
            if loc_changed {
                store.strings = Strings::for_locale_with_os(
                    &store.config.general.locale,
                    self.os_locale.as_deref(),
                );
            }
            store.save();
            cx.notify();
            (
                loc_changed,
                thm_changed,
                tr_changed,
                store.config.general.show_tray_icon,
                hist_changed,
                store.config.snip.max_history_items,
                bk_turned_on,
                sh_changed,
                store.config.pin.shadow_enabled,
                store.config.hotkeys.clone(),
                store.strings.clone(),
            )
        });

        if tray_changed {
            let strings_for_tray = next_strings.clone();
            let hotkeys_for_tray = hotkeys.clone();
            cx.update_global::<AppServices, _>(|svc, _| {
                if show_tray {
                    if svc.tray_guard.is_none()
                        && let Some(ref tx) = svc.event_tx
                    {
                        match TrayGuard::init_with_hotkeys(
                            &strings_for_tray,
                            &hotkeys_for_tray,
                            tx.clone(),
                        ) {
                            Ok(guard) => svc.tray_guard = Some(guard),
                            Err(err) => tracing::warn!(%err, "failed to create system tray icon"),
                        }
                    }
                } else {
                    svc.tray_guard = None;
                }
            });
            if show_tray {
                crate::updates::sync_tray(cx);
            }
        }

        if max_hist_changed {
            let snip = cx.global::<AppStore>().snip.clone();
            snip.update(cx, |s, cx| s.update_history(max_hist, None, cx));
        }

        if backup_turned_on {
            let pins = cx.global::<AppStore>().pins.clone();
            PinManager::schedule_backup(pins, cx);
        }

        if shadow_changed {
            let pins = cx.global::<AppStore>().pins.clone();
            PinManager::sync_shadow_for_all_open(pins, shadow_enabled, cx);
        }

        // Hot-reload OS menu bar / taskbar tray menu labels immediately when locale changes.
        if locale_changed {
            #[cfg(target_os = "macos")]
            crate::set_preferences_dock_menu(&next_strings.tray.settings, cx);
            cx.update_global::<AppServices, _>(|svc, _| {
                if let Some(ref mut tray) = svc.tray_guard
                    && let Err(err) = tray.update_menu(&next_strings, &hotkeys)
                {
                    tracing::warn!(%err, "failed to refresh tray menu locale");
                }
            });
            ToastManager::success(next_strings.toast.locale_updated, None, cx);
        } else if theme_changed {
            ToastManager::success(next_strings.toast.theme_updated, None, cx);
        }
    }

    fn toggle_launch_at_login(&mut self, cx: &mut Context<Self>) {
        let target = !self.config.read(cx).config.general.launch_at_login;
        let toast_strings = self.config.read(cx).strings.toast.clone();
        match autostart::set_launch_at_login(target) {
            Ok(()) => {
                self.update_config(cx, |s| s.config.general.launch_at_login = target);
                ToastManager::success(
                    if target {
                        toast_strings.autostart_on
                    } else {
                        toast_strings.autostart_off
                    },
                    None,
                    cx,
                );
            }
            Err(err) => {
                tracing::warn!(%err, "failed to toggle launch_at_login");
                ToastManager::error(toast_strings.autostart_failed, Some(err.to_string()), cx);
            }
        }
    }

    fn change_hotkey(&mut self, target: HotkeyTarget, binding: String, cx: &mut Context<Self>) {
        let mut next = self.config.read(cx).config.hotkeys.clone();
        match target {
            HotkeyTarget::Snip => next.snip = binding,
            HotkeyTarget::PastePin => next.paste_pin = binding,
            HotkeyTarget::ToggleAllPins => next.toggle_all_pins = binding,
            HotkeyTarget::ToggleClickThrough => next.toggle_click_through = binding,
        }
        self.apply_hotkeys(next, cx);
    }

    fn apply_hotkeys(&mut self, next: HotkeyConfig, cx: &mut Context<Self>) {
        let store = self.config.read(cx);
        let previous = store.config.hotkeys.clone();
        let strings = store.strings.clone();
        let result = cx.update_global::<AppServices, _>(|svc, _| {
            let Some(guard) = svc.hotkey_guard.as_mut() else {
                return Err("Global hotkey service unavailable".to_string());
            };
            let failure = match guard.apply_config(&next) {
                Ok(conflicts) if conflicts.is_empty() => {
                    if let Some(tray) = svc.tray_guard.as_mut()
                        && let Err(err) = tray.update_menu(&strings, &next)
                    {
                        tracing::warn!(%err, "failed to refresh tray shortcuts");
                    }
                    return Ok(());
                }
                Ok(conflicts) => conflicts
                    .into_iter()
                    .map(|c| c.binding)
                    .collect::<Vec<_>>()
                    .join(", "),
                Err(err) => err.to_string(),
            };
            if !matches!(guard.apply_config(&previous), Ok(conflicts) if conflicts.is_empty()) {
                tracing::warn!("could not restore all previous shortcuts");
            }
            Err(failure)
        });
        self.hotkey_status = Some(match result {
            Ok(()) => {
                self.update_config(cx, |s| s.config.hotkeys = next);
                strings.settings.hotkey_applied.clone()
            }
            Err(error) => format!("{}{error}", strings.settings.hotkey_conflict_prefix),
        });
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.scrubber.is_typing() {
            let clip = Arc::clone(&cx.global::<AppServices>().platform.clipboard);
            match self.scrubber.handle_key_down(
                event.keystroke.key.as_str(),
                event.keystroke.key_char.as_deref(),
                event.keystroke.modifiers,
                || clip.read_text().ok().flatten(),
                |txt| {
                    let _ = clip.write_text(txt);
                },
            ) {
                ScrubKeyOutcome::LiveUpdate(id, val) => {
                    self.apply_scrubber_value(id, val, false, cx);
                }
                ScrubKeyOutcome::Committed(id, val) => {
                    self.apply_scrubber_value(id, val, true, cx);
                }
                ScrubKeyOutcome::Cancelled(id, orig) => {
                    self.apply_scrubber_value(id, orig, false, cx);
                }
                ScrubKeyOutcome::Editing => cx.notify(),
                ScrubKeyOutcome::Ignored => {}
            }
            cx.stop_propagation();
            return;
        }
        if self.locale_menu_open && event.keystroke.key.as_str() == "escape" {
            self.locale_menu_open = false;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let Some(target) = self.recording_hotkey else {
            if !event.keystroke.modifiers.platform && !event.keystroke.modifiers.control {
                cx.stop_propagation();
            }
            return;
        };
        if event.keystroke.key.as_str() == "escape" {
            self.recording_hotkey = None;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let Some(binding) = format_keystroke_for_hotkey(&event.keystroke) else {
            cx.stop_propagation();
            return;
        };
        self.recording_hotkey = None;
        self.change_hotkey(target, binding, cx);
        cx.stop_propagation();
    }

    fn pick_quick_save_dir(&mut self, cx: &mut Context<Self>) {
        let prompt_title = self.config.read(cx).strings.settings.quick_save_dir.clone();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt_title.into()),
        });
        cx.spawn(async move |weak, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(dir) = paths.into_iter().next()
            {
                let bookmark =
                    pinpaste_platform::create_directory_bookmark(&dir).unwrap_or_default();
                let dir_display = dir.display().to_string();
                let _ = weak.update(cx, |this, cx| {
                    this.update_config(cx, |s| {
                        s.config.output.quick_save_dir = dir;
                        s.config.output.quick_save_bookmark = bookmark;
                    });
                    let title = this.config.read(cx).strings.toast.save_dir_updated.clone();
                    ToastManager::success(title, Some(dir_display), cx);
                });
            }
        })
        .detach();
    }

    fn open_quick_save_dir(&mut self, cx: &mut Context<Self>) {
        #[cfg(feature = "mas")]
        {
            let (save_dir, bookmark) = {
                let out = &self.config.read(cx).config.output;
                (out.quick_save_dir.clone(), out.quick_save_bookmark.clone())
            };
            if !bookmark.is_empty()
                && let Some(access) =
                    pinpaste_platform::access_bookmarked_directory(&save_dir, &bookmark)
            {
                let target = access.path().to_path_buf();
                let refreshed = access.refreshed_bookmark().map(str::to_owned);
                let ok = std::fs::create_dir_all(&target).is_ok() || target.exists();
                if ok {
                    cx.reveal_path(&target);
                    drop(access);
                    if let Some(bm) = refreshed {
                        self.update_config(cx, |s| s.config.output.quick_save_bookmark = bm);
                    }
                    return;
                }
            }
            if pinpaste_platform::is_mas_sandbox() {
                self.pick_quick_save_dir(cx);
                return;
            }
        }
        let save_dir = self.config.read(cx).config.output.quick_save_dir.clone();
        let _ = std::fs::create_dir_all(&save_dir);
        cx.reveal_path(&save_dir);
    }

    /// Standard constrained settings row: flexible wrapping left label (`min_w_0`) + non-shrinking
    /// right control cluster so nothing EVER pushes off the right edge of the window.
    fn setting_row(
        label: impl IntoElement,
        right: impl IntoElement,
        palette: ThemePalette,
        with_border: bool,
    ) -> gpui::Div {
        let mut row = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .py_2();
        if with_border {
            row = row.border_b_1().border_color(palette.divider);
        }
        row.child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(palette.text_primary)
                .child(label),
        )
        .child(div().flex_shrink_0().flex().items_center().child(right))
    }

    /// A label with a few more words on what the setting does.
    fn explained(label: String, hint: String, palette: ThemePalette) -> gpui::Div {
        div().flex().flex_col().gap_0p5().child(label).child(
            div()
                .text_xs()
                .text_color(palette.text_secondary)
                .child(hint),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_toggle_row(
        &self,
        label: impl IntoElement,
        checked: bool,
        on_label: String,
        off_label: String,
        palette: ThemePalette,
        on_toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Self::setting_row(
            label,
            div()
                .px_3()
                .py_1()
                .rounded_full()
                .text_xs()
                .cursor_pointer()
                .bg(if checked {
                    palette.toggle_on
                } else {
                    palette.surface
                })
                .text_color(if checked {
                    rgb(0xFFFFFF)
                } else {
                    palette.text_muted
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| on_toggle(this, cx)),
                )
                .child(if checked { on_label } else { off_label }),
            palette,
            true,
        )
        .into_any_element()
    }

    fn render_permission_row(
        &self,
        label: String,
        state: PermissionState,
        kind: PermissionKind,
        st: &SettingsStrings,
        palette: ThemePalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let granted = state == PermissionState::Granted;
        let mut right = div().flex().items_center().gap_1p5().child(
            div()
                .px_2()
                .py_0p5()
                .rounded_full()
                .text_xs()
                .bg(if granted {
                    palette.success
                } else {
                    rgb(0xDC2626)
                })
                .text_color(rgb(0xFFFFFF))
                .child(if granted {
                    st.perm_granted.clone()
                } else {
                    st.perm_denied.clone()
                }),
        );
        if !granted {
            right = right.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .bg(palette.accent)
                    .text_color(palette.accent_text)
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        AppStore::authorize(kind, cx);
                    })
                    .child(st.perm_open_settings.clone()),
            );
        }
        right = right.child(
            div()
                .px_2()
                .py_0p5()
                .rounded_sm()
                .text_xs()
                .bg(palette.surface)
                .text_color(palette.text_primary)
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.refresh_permissions(cx)),
                )
                .child(st.perm_recheck.clone()),
        );

        Self::setting_row(label, right, palette, true).into_any_element()
    }

    fn render_tab_content(&self, palette: ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let (cfg, strings) = {
            let store = self.config.read(cx);
            (store.config.clone(), store.strings.clone())
        };
        let st = &strings.settings;

        let update_channel = pinpaste_platform::updates::Channel::detect();
        let seg_group = || {
            div()
                .p_0p5()
                .rounded_md()
                .bg(palette.track_bg)
                .border_1()
                .border_color(palette.divider)
                .flex()
                .items_center()
                .gap_0p5()
        };

        let chip_btn = |active: bool| {
            div()
                .px_2p5()
                .py_1()
                .rounded_sm()
                .text_xs()
                .whitespace_nowrap()
                .cursor_pointer()
                .border_1()
                .border_color(if active {
                    palette.control_active_border
                } else {
                    rgba(0x00000000)
                })
                .bg(if active {
                    palette.control_active
                } else {
                    rgba(0x00000000)
                })
                .text_color(if active {
                    palette.control_active_text
                } else {
                    palette.text_secondary
                })
        };

        let action_btn = |primary: bool| {
            div()
                .px_2p5()
                .py_1()
                .rounded_sm()
                .text_xs()
                .whitespace_nowrap()
                .cursor_pointer()
                .bg(if primary {
                    palette.accent
                } else {
                    palette.surface
                })
                .text_color(if primary {
                    palette.accent_text
                } else {
                    palette.text_primary
                })
        };

        match self.active_tab {
            SettingsTab::General => {
                let locale = cfg.general.locale.clone();
                let theme = cfg.general.theme;
                let os_locale = &self.os_locale;
                let resolved_system = resolve_locale(&Locale::system(), os_locale.as_deref());
                let selected_code = resolve_locale(&locale, os_locale.as_deref()).code;
                let current_locale_label = if locale.is_system() {
                    format!("{} ({})", st.locale_system, resolved_system.native_name)
                } else {
                    resolve_locale(&locale, os_locale.as_deref())
                        .native_name
                        .to_string()
                };

                let mut locale_trigger = div().relative().child(
                    div()
                        .min_w(px(196.0))
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(if self.locale_menu_open {
                            palette.control_active_border
                        } else {
                            palette.panel_border
                        })
                        .bg(if self.locale_menu_open {
                            palette.control_active
                        } else {
                            palette.surface
                        })
                        .hover(move |s| s.bg(palette.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .text_xs()
                        .text_color(palette.text_primary)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.locale_menu_open = !this.locale_menu_open;
                                cx.notify();
                            }),
                        )
                        .child(div().whitespace_nowrap().child(current_locale_label))
                        .child(Icon::ChevronDown.render(14.0, palette.text_muted)),
                );

                if self.locale_menu_open {
                    let is_sys = locale.is_system();
                    let mut list = div()
                        .id("locale-dropdown-list")
                        .absolute()
                        .right_0()
                        .top(px(34.0))
                        .w(px(260.0))
                        .max_h(px(390.0))
                        .overflow_y_scroll()
                        .p_1()
                        .rounded_lg()
                        .border_1()
                        .border_color(palette.menu_border)
                        .bg(palette.menu_bg)
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .w_full()
                                .h(px(28.0))
                                .flex_shrink_0()
                                .px_2p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .bg(if is_sys {
                                    palette.control_active
                                } else {
                                    rgba(0x00000000)
                                })
                                .hover(move |s| s.bg(palette.menu_hover))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.locale_menu_open = false;
                                        this.update_config(cx, |s| {
                                            s.config.general.locale = Locale::system();
                                        });
                                    }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .text_xs()
                                        .text_color(palette.text_primary)
                                        .child(st.locale_system.clone())
                                        .child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(palette.text_muted)
                                                .child(resolved_system.native_name),
                                        ),
                                )
                                .when(is_sys, |row| {
                                    row.child(Icon::Check.render(13.0, palette.text_primary))
                                }),
                        )
                        .child(div().h(px(1.0)).my_0p5().bg(palette.divider));

                    for desc in available_locales() {
                        let selected = !is_sys && selected_code == desc.code;
                        let code_str = desc.code;
                        list = list.child(
                            div()
                                .w_full()
                                .h(px(28.0))
                                .flex_shrink_0()
                                .px_2p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .bg(if selected {
                                    palette.control_active
                                } else {
                                    rgba(0x00000000)
                                })
                                .hover(move |s| s.bg(palette.menu_hover))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.locale_menu_open = false;
                                        let next = Locale::from_code(code_str);
                                        this.update_config(cx, |s| {
                                            s.config.general.locale = next;
                                        });
                                    }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .text_xs()
                                        .text_color(palette.text_primary)
                                        .child(desc.native_name)
                                        .child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(palette.text_muted)
                                                .child(desc.code),
                                        ),
                                )
                                .when(selected, |row| {
                                    row.child(Icon::Check.render(13.0, palette.text_primary))
                                }),
                        );
                    }

                    locale_trigger = locale_trigger.child(deferred(list).with_priority(10));
                }

                let theme_btn = |target: ThemeMode, label: String, cx: &mut Context<Self>| {
                    chip_btn(theme == target)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.update_config(cx, |s| s.config.general.theme = target);
                            }),
                        )
                        .child(label)
                };

                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(Self::setting_row(
                        st.locale.clone(),
                        locale_trigger,
                        palette,
                        true,
                    ))
                    .child(Self::setting_row(
                        st.theme.clone(),
                        seg_group()
                            .child(theme_btn(ThemeMode::System, st.theme_system.clone(), cx))
                            .child(theme_btn(ThemeMode::Dark, st.theme_dark.clone(), cx))
                            .child(theme_btn(ThemeMode::Light, st.theme_light.clone(), cx)),
                        palette,
                        true,
                    ))
                    .when(
                        !cfg!(windows)
                            || update_channel != pinpaste_platform::updates::Channel::Store,
                        |el| {
                            el.child(self.render_toggle_row(
                                st.launch_at_login.clone(),
                                cfg.general.launch_at_login,
                                st.on.clone(),
                                st.off.clone(),
                                palette,
                                |this, cx| this.toggle_launch_at_login(cx),
                                cx,
                            ))
                        },
                    )
                    .child(self.render_toggle_row(
                        st.show_tray.clone(),
                        cfg.general.show_tray_icon,
                        st.on.clone(),
                        st.off.clone(),
                        palette,
                        |this, cx| {
                            this.update_config(cx, |s| {
                                s.config.general.show_tray_icon = !s.config.general.show_tray_icon;
                            });
                        },
                        cx,
                    ))
                    .child(self.render_toggle_row(
                        st.check_perm.clone(),
                        cfg.general.check_permissions_on_start,
                        st.on.clone(),
                        st.off.clone(),
                        palette,
                        |this, cx| {
                            this.update_config(cx, |s| {
                                s.config.general.check_permissions_on_start =
                                    !s.config.general.check_permissions_on_start;
                            });
                        },
                        cx,
                    ))
                    .child(self.render_toggle_row(
                        st.restore_pins.clone(),
                        cfg.pin.restore_pins_on_launch,
                        st.on.clone(),
                        st.off.clone(),
                        palette,
                        |this, cx| {
                            this.update_config(cx, |s| {
                                s.config.pin.restore_pins_on_launch =
                                    !s.config.pin.restore_pins_on_launch;
                            });
                        },
                        cx,
                    ))
                    .when(update_channel.direct(), |el| {
                        el.child(self.render_toggle_row(
                            st.auto_update.clone(),
                            cfg.general.auto_check_updates,
                            st.on.clone(),
                            st.off.clone(),
                            palette,
                            |this, cx| {
                                this.update_config(cx, |s| {
                                    s.config.general.auto_check_updates =
                                        !s.config.general.auto_check_updates
                                });
                                if this.config.read(cx).config.general.auto_check_updates {
                                    crate::updates::check(cx, false);
                                } else {
                                    crate::updates::stop_automatic(cx);
                                }
                            },
                            cx,
                        ))
                    })
                    .when(
                        cx.try_global::<crate::updates::Updater>()
                            .is_some_and(|u| u.automatic)
                            && cfg.general.auto_check_updates,
                        |el| {
                            el.child(self.render_toggle_row(
                                st.auto_install.clone(),
                                cfg.general.auto_install_updates,
                                st.on.clone(),
                                st.off.clone(),
                                palette,
                                |this, cx| {
                                    this.update_config(cx, |s| {
                                        s.config.general.auto_install_updates =
                                            !s.config.general.auto_install_updates
                                    });
                                    if this.config.read(cx).config.general.auto_install_updates {
                                        crate::updates::sync_preferences(cx);
                                    } else {
                                        crate::updates::stop_automatic(cx);
                                    }
                                },
                                cx,
                            ))
                        },
                    )
                    .when(update_channel.direct(), |el| {
                        let updater = cx.try_global::<crate::updates::Updater>();
                        let check = action_btn(false)
                            .child(if updater.is_some_and(|u| u.checking) {
                                st.checking_update.clone()
                            } else {
                                st.check_update.clone()
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                crate::updates::check(cx, true)
                            });
                        let mut el = el.child(Self::setting_row(
                            format!("PinPaste v{}", env!("CARGO_PKG_VERSION")),
                            check,
                            palette,
                            true,
                        ));
                        if let Some(u) = updater
                            && let Some(next) = &u.available
                        {
                            let label = if u.committing {
                                st.installing_update.clone()
                            } else if u.waiting {
                                st.update_waiting.clone()
                            } else if let Some(t) = &u.transfer {
                                format!("{} {}%", st.installing_update, t.percent())
                            } else {
                                format!("v{}", next.version())
                            };
                            let mut controls = div().flex().items_center().gap_2();
                            if !u.committing {
                                if u.transfer.is_some() {
                                    controls = controls.child(
                                        action_btn(false)
                                            .child(st.cancel_update.clone())
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                crate::updates::cancel(cx)
                                            }),
                                    );
                                }
                                if u.transfer.is_none() || !u.manual {
                                    controls = controls.child(
                                        action_btn(true)
                                            .child(if u.failed {
                                                st.retry_update.clone()
                                            } else {
                                                st.install_update.clone()
                                            })
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                crate::updates::install(cx)
                                            }),
                                    );
                                }
                            }
                            el = el.child(Self::setting_row(label, controls, palette, false));
                            if !u.committing {
                                el = el.child(Self::setting_row(
                                    format!("{} · v{}", st.update_notes, next.version()),
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(
                                            action_btn(false)
                                                .child(st.later_update.clone())
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    crate::updates::defer(cx, false)
                                                }),
                                        )
                                        .child(
                                            action_btn(false)
                                                .child(st.skip_update.clone())
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    crate::updates::defer(cx, true)
                                                }),
                                        ),
                                    palette,
                                    false,
                                ));
                                if !next.notes.is_empty() {
                                    el = el.child(
                                        div()
                                            .id("release-notes")
                                            .max_h(px(134.))
                                            .overflow_y_scroll()
                                            .w_full()
                                            .p_2()
                                            .rounded_sm()
                                            .bg(palette.surface)
                                            .text_xs()
                                            .text_color(palette.text_secondary)
                                            .child(next.notes.clone()),
                                    );
                                }
                            }
                        }
                        el
                    })
                    .when(
                        update_channel == pinpaste_platform::updates::Channel::Store,
                        |el| {
                            el.child(Self::setting_row(
                                format!("PinPaste v{}", env!("CARGO_PKG_VERSION")),
                                div().text_xs().child(st.managed_update.clone()),
                                palette,
                                true,
                            ))
                        },
                    )
                    .when(cfg!(target_os = "macos"), |el| {
                        el.child(self.render_permission_row(
                            st.perm_screen.clone(),
                            self.screen_perm,
                            PermissionKind::ScreenRecording,
                            st,
                            palette,
                            cx,
                        ))
                    })
                    .when(cfg!(all(target_os = "macos", not(feature = "mas"))), |el| {
                        el.child(self.render_permission_row(
                            st.perm_accessibility.clone(),
                            self.ax_perm,
                            PermissionKind::Accessibility,
                            st,
                            palette,
                            cx,
                        ))
                    })
                    .into_any_element()
            }

            SettingsTab::Snip => {
                let mask_pct = (cfg.snip.mask_opacity * 100.0).round();
                let max_hist = cfg.snip.max_history_items;
                let scrub_hint = strings.toolbar.scrubber_hint.clone();

                let mut color_row = div().flex().gap_1p5();
                for c in BORDER_COLOR_PRESETS {
                    let active = cfg.snip.border_color == c;
                    let hex = ((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32);
                    color_row = color_row.child(
                        div()
                            .w(px(18.0))
                            .h(px(18.0))
                            .rounded_full()
                            .cursor_pointer()
                            .bg(rgb(hex))
                            .border_2()
                            .border_color(if active {
                                palette.text_primary
                            } else {
                                palette.panel_border
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.update_config(cx, |s| s.config.snip.border_color = c);
                                }),
                            ),
                    );
                }

                let mut mask_seg = seg_group();
                for (label, val) in MASK_OPACITY_PRESETS {
                    let active = (cfg.snip.mask_opacity - val).abs() < 0.03;
                    mask_seg = mask_seg.child(
                        chip_btn(active)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.update_config(cx, |s| s.config.snip.mask_opacity = val);
                                }),
                            )
                            .child(label),
                    );
                }
                let mask_scrubber = scrubber_pill(
                    "settings-scrub-mask",
                    None,
                    None,
                    mask_pct,
                    SPEC_MASK_OPACITY,
                    self.scrubber.typing_input(SettingsScrubberId::MaskOpacity),
                    self.scrubber.active_drag_id() == Some(SettingsScrubberId::MaskOpacity),
                    52.0,
                    st.mask_opacity.clone(),
                    &scrub_hint,
                    palette,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.begin_scrubber(
                            SettingsScrubberId::MaskOpacity,
                            event.position,
                            mask_pct,
                            SPEC_MASK_OPACITY,
                            window,
                            cx,
                        );
                    }),
                )
                .on_scroll(cx.listener(move |this, event, _, cx| {
                    cx.stop_propagation();
                    this.scroll_scrubber(
                        SettingsScrubberId::MaskOpacity,
                        mask_pct,
                        event,
                        SPEC_MASK_OPACITY,
                        cx,
                    );
                }));

                let mut hist_seg = seg_group();
                for preset in MAX_HISTORY_PRESETS {
                    let active = max_hist == preset;
                    hist_seg = hist_seg.child(
                        chip_btn(active)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.update_config(cx, |s| {
                                        s.config.snip.max_history_items = preset;
                                    });
                                }),
                            )
                            .child(preset.to_string()),
                    );
                }
                let hist_f = max_hist as f32;
                let hist_scrubber = scrubber_pill(
                    "settings-scrub-hist",
                    None,
                    None,
                    hist_f,
                    SPEC_MAX_HISTORY,
                    self.scrubber.typing_input(SettingsScrubberId::MaxHistory),
                    self.scrubber.active_drag_id() == Some(SettingsScrubberId::MaxHistory),
                    48.0,
                    st.max_history.clone(),
                    &scrub_hint,
                    palette,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.begin_scrubber(
                            SettingsScrubberId::MaxHistory,
                            event.position,
                            hist_f,
                            SPEC_MAX_HISTORY,
                            window,
                            cx,
                        );
                    }),
                )
                .on_scroll(cx.listener(move |this, event, _, cx| {
                    cx.stop_propagation();
                    this.scroll_scrubber(
                        SettingsScrubberId::MaxHistory,
                        hist_f,
                        event,
                        SPEC_MAX_HISTORY,
                        cx,
                    );
                }));

                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(self.render_toggle_row(
                        st.auto_detect_windows.clone(),
                        cfg.snip.auto_detect_windows,
                        st.on.clone(),
                        st.off.clone(),
                        palette,
                        |this, cx| {
                            this.update_config(cx, |s| {
                                s.config.snip.auto_detect_windows =
                                    !s.config.snip.auto_detect_windows;
                            });
                        },
                        cx,
                    ))
                    .when(cfg!(all(target_os = "macos", not(feature = "mas"))), |el| {
                        el.child(self.render_toggle_row(
                            st.auto_detect_ui_elements.clone(),
                            cfg.snip.auto_detect_ui_elements,
                            st.on.clone(),
                            st.off.clone(),
                            palette,
                            |this, cx| {
                                this.update_config(cx, |s| {
                                    s.config.snip.auto_detect_ui_elements =
                                        !s.config.snip.auto_detect_ui_elements;
                                });
                                if this.config.read(cx).config.snip.auto_detect_ui_elements {
                                    this.refresh_permissions(cx);
                                    if this.ax_perm == PermissionState::Denied {
                                        AppStore::show_permission_guide(
                                            PermissionKind::Accessibility,
                                            cx,
                                        );
                                    }
                                }
                            },
                            cx,
                        ))
                    })
                    .child(self.render_toggle_row(
                        st.show_magnifier.clone(),
                        cfg.snip.show_magnifier,
                        st.on.clone(),
                        st.off.clone(),
                        palette,
                        |this, cx| {
                            this.update_config(cx, |s| {
                                s.config.snip.show_magnifier = !s.config.snip.show_magnifier;
                            });
                        },
                        cx,
                    ))
                    .child(self.render_toggle_row(
                        st.remember_last_tool.clone(),
                        cfg.snip.remember_last_tool,
                        st.on.clone(),
                        st.off.clone(),
                        palette,
                        |this, cx| {
                            this.update_config(cx, |s| {
                                s.config.snip.remember_last_tool =
                                    !s.config.snip.remember_last_tool;
                            });
                        },
                        cx,
                    ))
                    .child(self.render_toggle_row(
                        Self::explained(
                            st.mosaic_from_original.clone(),
                            st.mosaic_from_original_hint.clone(),
                            palette,
                        ),
                        cfg.snip.mosaic_from_original,
                        st.on.clone(),
                        st.off.clone(),
                        palette,
                        |this, cx| {
                            this.update_config(cx, |s| {
                                s.config.snip.mosaic_from_original =
                                    !s.config.snip.mosaic_from_original;
                            });
                        },
                        cx,
                    ))
                    .child(Self::setting_row(
                        st.border_color.clone(),
                        color_row,
                        palette,
                        true,
                    ))
                    .child(Self::setting_row(
                        st.mask_opacity.clone(),
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(mask_seg)
                            .child(mask_scrubber),
                        palette,
                        true,
                    ))
                    .child(Self::setting_row(
                        st.max_history.clone(),
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(hist_seg)
                            .child(hist_scrubber),
                        palette,
                        false,
                    ))
                    .into_any_element()
            }

            SettingsTab::Pin => {
                let dbl = cfg.pin.double_click_action;
                let active_group = cx.global::<AppStore>().pins.read(cx).active_group();
                let pm = &strings.pin_menu;
                let scrub_hint = strings.toolbar.scrubber_hint.clone();
                let pin_op_pct = (cfg.pin.default_opacity * 100.0).round();
                let zoom_step_val = cfg.pin.zoom_step_percent;

                let dbl_btn =
                    |target: PinDoubleClickAction, label: String, cx: &mut Context<Self>| {
                        chip_btn(dbl == target)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.update_config(cx, |s| {
                                        s.config.pin.double_click_action = target
                                    });
                                }),
                            )
                            .child(label)
                    };

                let mut op_row = seg_group();
                for (label, val) in DEFAULT_OPACITY_PRESETS {
                    let active = (cfg.pin.default_opacity - val).abs() < 0.03;
                    op_row = op_row.child(
                        chip_btn(active)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.update_config(cx, |s| {
                                        s.config.pin.default_opacity = val;
                                    });
                                }),
                            )
                            .child(label),
                    );
                }
                let pin_op_scrubber = scrubber_pill(
                    "settings-scrub-pin-op",
                    None,
                    None,
                    pin_op_pct,
                    SPEC_PIN_OPACITY,
                    self.scrubber
                        .typing_input(SettingsScrubberId::PinDefaultOpacity),
                    self.scrubber.active_drag_id() == Some(SettingsScrubberId::PinDefaultOpacity),
                    52.0,
                    st.default_opacity.clone(),
                    &scrub_hint,
                    palette,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.begin_scrubber(
                            SettingsScrubberId::PinDefaultOpacity,
                            event.position,
                            pin_op_pct,
                            SPEC_PIN_OPACITY,
                            window,
                            cx,
                        );
                    }),
                )
                .on_scroll(cx.listener(move |this, event, _, cx| {
                    cx.stop_propagation();
                    this.scroll_scrubber(
                        SettingsScrubberId::PinDefaultOpacity,
                        pin_op_pct,
                        event,
                        SPEC_PIN_OPACITY,
                        cx,
                    );
                }));

                let mut zoom_row = seg_group();
                for (label, step) in ZOOM_STEP_PRESETS {
                    let active = (cfg.pin.zoom_step_percent - step).abs() < 0.5;
                    zoom_row = zoom_row.child(
                        chip_btn(active)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.update_config(cx, |s| {
                                        s.config.pin.zoom_step_percent = step;
                                    });
                                }),
                            )
                            .child(label),
                    );
                }
                let zoom_scrubber = scrubber_pill(
                    "settings-scrub-zoom",
                    None,
                    None,
                    zoom_step_val,
                    SPEC_PIN_ZOOM_STEP,
                    self.scrubber.typing_input(SettingsScrubberId::PinZoomStep),
                    self.scrubber.active_drag_id() == Some(SettingsScrubberId::PinZoomStep),
                    50.0,
                    st.zoom_step.clone(),
                    &scrub_hint,
                    palette,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.begin_scrubber(
                            SettingsScrubberId::PinZoomStep,
                            event.position,
                            zoom_step_val,
                            SPEC_PIN_ZOOM_STEP,
                            window,
                            cx,
                        );
                    }),
                )
                .on_scroll(cx.listener(move |this, event, _, cx| {
                    cx.stop_propagation();
                    this.scroll_scrubber(
                        SettingsScrubberId::PinZoomStep,
                        zoom_step_val,
                        event,
                        SPEC_PIN_ZOOM_STEP,
                        cx,
                    );
                }));

                let mut group_row = seg_group();
                for (gid, gname) in [
                    (PinGroupId(0), pm.group_default.clone()),
                    (PinGroupId(1), pm.group_work.clone()),
                    (PinGroupId(2), pm.group_ref.clone()),
                ] {
                    let active = active_group == gid;
                    group_row = group_row.child(
                        chip_btn(active)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |_, _, _, cx| {
                                    let pins = cx.global::<AppStore>().pins.clone();
                                    PinManager::switch_active_group(pins, gid, cx);
                                    cx.notify();
                                }),
                            )
                            .child(gname),
                    );
                }

                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Self::setting_row(
                        st.double_click_action.clone(),
                        seg_group()
                            .child(dbl_btn(PinDoubleClickAction::Hide, st.dbl_hide.clone(), cx))
                            .child(dbl_btn(
                                PinDoubleClickAction::Thumbnail,
                                st.dbl_thumbnail.clone(),
                                cx,
                            ))
                            .child(dbl_btn(
                                PinDoubleClickAction::Close,
                                st.dbl_close.clone(),
                                cx,
                            ))
                            .child(dbl_btn(
                                PinDoubleClickAction::CopyAndClose,
                                st.dbl_copy_close.clone(),
                                cx,
                            )),
                        palette,
                        true,
                    ))
                    .child(Self::setting_row(
                        st.default_opacity.clone(),
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(op_row)
                            .child(pin_op_scrubber),
                        palette,
                        true,
                    ))
                    .child(Self::setting_row(
                        st.zoom_step.clone(),
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(zoom_row)
                            .child(zoom_scrubber),
                        palette,
                        true,
                    ))
                    .child(Self::setting_row(
                        st.active_group.clone(),
                        group_row,
                        palette,
                        true,
                    ))
                    .child(self.render_toggle_row(
                        st.auto_backup.clone(),
                        cfg.pin.auto_backup_pins,
                        st.on.clone(),
                        st.off.clone(),
                        palette,
                        |this, cx| {
                            this.update_config(cx, |s| {
                                s.config.pin.auto_backup_pins = !s.config.pin.auto_backup_pins;
                            });
                        },
                        cx,
                    ))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .mt_2()
                            .p_2p5()
                            .rounded_md()
                            .bg(palette.surface_muted)
                            .border_1()
                            .border_color(palette.divider)
                            .text_xs()
                            .text_color(palette.text_secondary)
                            .child(if cfg!(target_os = "macos") {
                                st.pin_tips.replace("{ocr}", &st.pin_ocr_tip)
                            } else {
                                st.pin_tips.replace("{ocr}", "")
                            }),
                    )
                    .into_any_element()
            }

            SettingsTab::Output => {
                let fmt = cfg.output.default_format;
                let scrub_hint = strings.toolbar.scrubber_hint.clone();
                let jpeg_q = cfg.output.jpeg_quality as f32;
                let preview = format_output_filename_with_offset(
                    &cfg.output.filename_template,
                    cfg.output.default_format,
                    pinpaste_platform::local_utc_offset_secs(),
                    None,
                );
                let save_dir_display = if pinpaste_platform::is_mas_sandbox()
                    && cfg.output.quick_save_bookmark.is_empty()
                    && cfg
                        .output
                        .quick_save_dir
                        .to_string_lossy()
                        .contains("/Library/Containers/")
                {
                    "~/Pictures/PinPaste".to_string()
                } else {
                    cfg.output.quick_save_dir.display().to_string()
                };

                let fmt_btn =
                    |target: OutputImageFormat, label: &'static str, cx: &mut Context<Self>| {
                        chip_btn(fmt == target)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.update_config(cx, |s| {
                                        s.config.output.default_format = target;
                                    });
                                }),
                            )
                            .child(label)
                    };

                let mut quality_row = seg_group();
                for q in JPEG_QUALITY_PRESETS {
                    let active = cfg.output.jpeg_quality == q;
                    quality_row = quality_row.child(
                        chip_btn(active)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.update_config(cx, |s| s.config.output.jpeg_quality = q);
                                }),
                            )
                            .child(format!("{q}%")),
                    );
                }
                let quality_scrubber = scrubber_pill(
                    "settings-scrub-jpeg",
                    None,
                    None,
                    jpeg_q,
                    SPEC_JPEG_QUALITY,
                    self.scrubber.typing_input(SettingsScrubberId::JpegQuality),
                    self.scrubber.active_drag_id() == Some(SettingsScrubberId::JpegQuality),
                    52.0,
                    st.jpeg_quality.clone(),
                    &scrub_hint,
                    palette,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.begin_scrubber(
                            SettingsScrubberId::JpegQuality,
                            event.position,
                            jpeg_q,
                            SPEC_JPEG_QUALITY,
                            window,
                            cx,
                        );
                    }),
                )
                .on_scroll(cx.listener(move |this, event, _, cx| {
                    cx.stop_propagation();
                    this.scroll_scrubber(
                        SettingsScrubberId::JpegQuality,
                        jpeg_q,
                        event,
                        SPEC_JPEG_QUALITY,
                        cx,
                    );
                }));

                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(Self::setting_row(
                        st.default_format.clone(),
                        seg_group()
                            .child(fmt_btn(OutputImageFormat::Png, "PNG", cx))
                            .child(fmt_btn(OutputImageFormat::Jpeg, "JPEG", cx))
                            .child(fmt_btn(OutputImageFormat::WebP, "WebP", cx)),
                        palette,
                        true,
                    ))
                    .child(Self::setting_row(
                        st.jpeg_quality.clone(),
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(quality_row)
                            .child(quality_scrubber),
                        palette,
                        true,
                    ))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .py_2()
                            .border_b_1()
                            .border_color(palette.divider)
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(palette.text_primary)
                                    .child(st.filename_preview.clone()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(palette.success)
                                    .child(preview),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .py_2()
                            .border_b_1()
                            .border_color(palette.divider)
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_sm()
                                            .text_color(palette.text_primary)
                                            .child(st.quick_save_dir.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .gap_1p5()
                                            .child(
                                                action_btn(true)
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.pick_quick_save_dir(cx);
                                                        }),
                                                    )
                                                    .child(st.browse_dir.clone()),
                                            )
                                            .child(
                                                action_btn(false)
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.open_quick_save_dir(cx);
                                                        }),
                                                    )
                                                    .child(st.open_dir.clone()),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(palette.text_secondary)
                                    .child(save_dir_display),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .py_2()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(palette.text_primary)
                                    .child(st.config_path.clone()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(self.config.read(cx).config_path.display().to_string()),
                            ),
                    )
                    .into_any_element()
            }

            SettingsTab::Hotkeys => {
                let recording = self.recording_hotkey;
                let rec_label = st.record_hotkey.clone();
                let make_hotkey_row =
                    |label: String,
                     target: HotkeyTarget,
                     presets: &[&'static str],
                     current: &str,
                     cx: &mut Context<Self>| {
                        let is_recording = recording == Some(target);
                        let mut preset_bar = seg_group();
                        for &preset in presets {
                            let active = current.eq_ignore_ascii_case(preset);
                            preset_bar = preset_bar.child(
                                chip_btn(active)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.recording_hotkey = None;
                                            this.change_hotkey(target, preset.to_string(), cx);
                                        }),
                                    )
                                    .child(preset),
                            );
                        }
                        let matches_preset =
                            presets.iter().any(|p| p.eq_ignore_ascii_case(current));
                        if !matches_preset {
                            preset_bar =
                                preset_bar.child(chip_btn(true).child(current.to_string()));
                        }
                        let controls = div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(preset_bar)
                            .child(
                                div()
                                    .px_2p5()
                                    .py_1()
                                    .rounded_sm()
                                    .text_xs()
                                    .whitespace_nowrap()
                                    .cursor_pointer()
                                    .bg(if is_recording {
                                        rgb(0xDC2626)
                                    } else {
                                        palette.surface
                                    })
                                    .hover(move |s| {
                                        if is_recording {
                                            s.bg(rgb(0xB91C1C))
                                        } else {
                                            s.bg(palette.surface_hover)
                                        }
                                    })
                                    .text_color(if is_recording {
                                        rgb(0xFFFFFF)
                                    } else {
                                        palette.text_primary
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            window.focus(&this.focus_handle, cx);
                                            this.recording_hotkey =
                                                if this.recording_hotkey == Some(target) {
                                                    None
                                                } else {
                                                    Some(target)
                                                };
                                            cx.notify();
                                        }),
                                    )
                                    .child(if is_recording {
                                        "...".to_string()
                                    } else {
                                        rec_label.clone()
                                    }),
                            );

                        Self::setting_row(label, controls, palette, true)
                    };

                let mut col = div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(make_hotkey_row(
                        st.hotkey_snip.clone(),
                        HotkeyTarget::Snip,
                        &SNIP_HOTKEY_PRESETS,
                        &cfg.hotkeys.snip,
                        cx,
                    ))
                    .child(make_hotkey_row(
                        st.hotkey_paste.clone(),
                        HotkeyTarget::PastePin,
                        &PIN_HOTKEY_PRESETS,
                        &cfg.hotkeys.paste_pin,
                        cx,
                    ))
                    .child(make_hotkey_row(
                        st.hotkey_toggle_all.clone(),
                        HotkeyTarget::ToggleAllPins,
                        &TOGGLE_HOTKEY_PRESETS,
                        &cfg.hotkeys.toggle_all_pins,
                        cx,
                    ))
                    .child(make_hotkey_row(
                        st.hotkey_click_through.clone(),
                        HotkeyTarget::ToggleClickThrough,
                        &ESCAPE_HOTKEY_PRESETS,
                        &cfg.hotkeys.toggle_click_through,
                        cx,
                    ))
                    .child(
                        div().pt_2().flex().items_center().justify_between().child(
                            action_btn(false)
                                .hover(|s| s.bg(palette.surface_hover))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.recording_hotkey = None;
                                        let old = &this.config.read(cx).config.hotkeys;
                                        let next = HotkeyConfig {
                                            quick_snip_copy: old.quick_snip_copy.clone(),
                                            replay_last_snip: old.replay_last_snip.clone(),
                                            ..HotkeyConfig::default()
                                        };
                                        this.apply_hotkeys(next, cx);
                                    }),
                                )
                                .child(st.hotkey_reset.clone()),
                        ),
                    );

                if self.recording_hotkey.is_some() {
                    col = col.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pt_1()
                            .text_xs()
                            .text_color(palette.warning)
                            .child(st.recording_prompt.clone()),
                    );
                } else if let Some(ref msg) = self.hotkey_status {
                    col = col.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pt_1()
                            .text_xs()
                            .text_color(palette.success)
                            .child(msg.clone()),
                    );
                }
                col.into_any_element()
            }
        }
    }
}

impl Focusable for SettingsWindowView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, st, palette) = {
            let store = self.config.read(cx);
            let s = &store.strings;
            let title = format!(
                "{} — {}",
                s.app_name,
                s.tray.settings.trim_end_matches("...")
            );
            (
                title,
                s.settings.clone(),
                ThemePalette::resolve(store.config.general.theme),
            )
        };
        if self.last_title != title {
            self.last_title = title.clone();
            window.set_window_title(&title);
        }
        if !self.ime_suppressed {
            self.ime_suppressed = true;
            let handle = window.window_handle();
            let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
            gpui_compat::schedule_native_window_op(handle, cx, move |raw| {
                let _ = ext.set_ime_enabled(raw, false);
            });
        }
        let tabs: [(SettingsTab, Icon, String); 5] = [
            (SettingsTab::General, Icon::Sliders, st.tab_general.clone()),
            (SettingsTab::Snip, Icon::Crop, st.tab_snip.clone()),
            (SettingsTab::Pin, Icon::Pin, st.tab_pin.clone()),
            (SettingsTab::Output, Icon::Folder, st.tab_output.clone()),
            (SettingsTab::Hotkeys, Icon::Keyboard, st.tab_hotkeys.clone()),
        ];

        let mut sidebar = div()
            .w(px(168.0))
            .flex_shrink_0()
            .h_full()
            .p_3()
            .bg(palette.sidebar_bg)
            .border_r_1()
            .border_color(palette.divider)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .pb_3()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_base()
                    .font_weight(FontWeight::BOLD)
                    .text_color(palette.text_primary)
                    .child(Icon::Pin.render(15.0, palette.text_primary))
                    .child("PinPaste"),
            );

        for (tab, icon, label) in tabs {
            let selected = self.active_tab == tab;
            let fg = if selected {
                palette.control_active_text
            } else {
                palette.text_secondary
            };
            sidebar = sidebar.child(
                div()
                    .px_2p5()
                    .py_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        palette.control_active_border
                    } else {
                        rgba(0x00000000)
                    })
                    .text_sm()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(if selected {
                        palette.control_active
                    } else {
                        rgba(0x00000000)
                    })
                    .hover(move |s| {
                        if selected {
                            s.bg(palette.control_active)
                        } else {
                            s.bg(palette.surface_hover)
                        }
                    })
                    .text_color(fg)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.set_active_tab(tab, cx);
                        }),
                    )
                    .child(icon.render(15.0, fg))
                    .child(div().whitespace_nowrap().child(label)),
            );
        }

        let content = self.render_tab_content(palette, cx);

        div()
            .track_focus(&self.focus_handle)
            .key_context(if self.recording_hotkey.is_some() {
                "HotkeyRecorder"
            } else {
                "Settings"
            })
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Some((id, val)) = this.scrubber.commit_typing() {
                        this.apply_scrubber_value(id, val, true, cx);
                    }
                    if this.recording_hotkey.take().is_some() {
                        cx.notify();
                    }
                    if this.locale_menu_open {
                        this.locale_menu_open = false;
                        cx.notify();
                    }
                }),
            )
            .size_full()
            .overflow_hidden()
            .flex()
            .bg(palette.window_bg)
            .text_color(palette.text_primary)
            .child(sidebar)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .p_5()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .id("settings-tab-scroll")
                            .w_full()
                            .min_w_0()
                            .flex_1()
                            .overflow_y_scroll()
                            .child(content),
                    )
                    .child(
                        div().w_full().pt_2().flex().justify_end().child(
                            div()
                                .px_3p5()
                                .py_1()
                                .rounded_sm()
                                .text_xs()
                                .bg(palette.surface)
                                .hover(move |s| s.bg(palette.surface_hover))
                                .text_color(palette.text_primary)
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    gpui_compat::close_windows_deferred(
                                        vec![window.window_handle()],
                                        cx,
                                    );
                                })
                                .child(st.close.clone()),
                        ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_gpui_keystroke_for_global_hotkey() {
        let f2 = Keystroke::parse("f2").unwrap();
        assert_eq!(format_keystroke_for_hotkey(&f2).as_deref(), Some("F2"));

        let alt_q = Keystroke::parse("alt-q").unwrap();
        assert_eq!(
            format_keystroke_for_hotkey(&alt_q).as_deref(),
            Some("Alt+Q")
        );

        let shift_only = Keystroke::parse("shift").unwrap();
        assert_eq!(format_keystroke_for_hotkey(&shift_only), None);
    }
}
