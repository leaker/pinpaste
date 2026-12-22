use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, AnyWindowHandle, Context, CursorStyle, FontWeight, Image,
    ImageFormat, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement, Pixels, Point, Render, Styled, Window, canvas, div, img, px, rgb,
};
use pinpaste_core::i18n::PermissionDialogStrings;
use pinpaste_platform::permission::{PermissionKind, PermissionState, SettingsWindow};

use crate::gpui_compat;
use crate::icons::Icon;
use crate::state::{AppServices, AppStore, PermissionGuide};
use crate::theme::ThemePalette;

pub(crate) fn should_offer_accessibility(config: &pinpaste_core::config::AppConfig) -> bool {
    // Startup is gated by the caller. A user-initiated recording grant can also lead here.
    config.snip.auto_detect_ui_elements && !config.general.accessibility_guide_dismissed
}

// Only offer the running application, never a development executable or a
// different copy guessed from /Applications.
fn bundle_root(exe: &Path) -> Option<&Path> {
    let macos = exe.parent()?;
    if macos.file_name()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (contents.file_name()? == "Contents" && bundle.extension()? == "app").then_some(bundle)
}

struct AppDrag {
    path: PathBuf,
    icon: Arc<Image>,
}

impl AppDrag {
    fn current(dark: bool) -> Option<Self> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        let path = bundle_root(&exe)?.to_owned();
        if !path.join("Contents/Info.plist").is_file() {
            return None;
        }
        let bytes: &[u8] = if dark {
            include_bytes!("../../../assets/icons/pinpaste.png")
        } else {
            include_bytes!("../../../assets/icons/pinpaste-light.png")
        };
        Some(Self {
            path,
            icon: Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec())),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum GuideAction {
    Wait,
    Recover,
    Complete,
}

fn guide_action(state: PermissionState, elapsed: Duration, recovery_shown: bool) -> GuideAction {
    match state {
        PermissionState::Granted | PermissionState::NotRequired => GuideAction::Complete,
        PermissionState::Denied if !recovery_shown && elapsed >= Duration::from_secs(15) => {
            GuideAction::Recover
        }
        PermissionState::Denied => GuideAction::Wait,
    }
}

/// How long System Settings may stay closed before the guide returns to the dialog.
fn closed_limit(opened_before: bool) -> Duration {
    Duration::from_secs(if opened_before { 1 } else { 10 })
}

/// One permission per window. The dialog explains the permission; once System
/// Settings is open, a docked guide below its app list replaces the dialog.
pub struct PermissionDialogView {
    pub(crate) guide: PermissionGuide,
    status: PermissionState,
    show_recovery: bool,
    // Dropping the view cancels these tasks and any pending check.
    permission_watch: Option<gpui::Task<()>>,
    settings_tracker: Option<gpui::Task<()>>,
    app_drag: Option<AppDrag>,
    pressed_at: Option<Point<Pixels>>,
}

impl PermissionDialogView {
    pub(crate) fn new(guide: PermissionGuide, cx: &mut Context<Self>) -> Self {
        let cfg = cx.global::<AppStore>().config.clone();
        cx.observe(&cfg, |_, _, cx| cx.notify()).detach();
        let status = cx
            .global::<AppServices>()
            .platform
            .permissions
            .check(guide.kind);
        let dark = ThemePalette::resolve(cfg.read(cx).config.general.theme).is_dark;
        Self {
            guide,
            status,
            show_recovery: false,
            permission_watch: None,
            settings_tracker: None,
            app_drag: guide.docked.then(|| AppDrag::current(dark)).flatten(),
            pressed_at: None,
        }
    }

    pub(crate) fn set_accessibility_dismissed(dismissed: bool, cx: &mut gpui::App) {
        let config = cx.global::<AppStore>().config.clone();
        config.update(cx, |store, _| {
            if store.config.general.accessibility_guide_dismissed != dismissed {
                store.config.general.accessibility_guide_dismissed = dismissed;
                store.save();
            }
        });
    }

    fn close_self(window: &mut Window, cx: &mut gpui::App) {
        gpui_compat::close_windows_deferred(vec![window.window_handle()], cx);
    }

    fn dismiss(kind: PermissionKind, window: &mut Window, cx: &mut gpui::App) {
        if kind == PermissionKind::Accessibility {
            Self::set_accessibility_dismissed(true, cx);
        }
        Self::close_self(window, cx);
    }

    fn owns_guide(window: &Window, cx: &gpui::App) -> Option<bool> {
        // The first draw can precede registration of the handle.
        let owner = cx.global::<AppStore>().permission_window?;
        Some(owner.window_id() == window.window_handle().window_id())
    }

    fn watch_permission(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let PermissionGuide { kind, docked } = self.guide;
        let permissions = Arc::clone(&cx.global::<AppServices>().platform.permissions);
        self.permission_watch = Some(cx.spawn_in(window, async move |view, cx| {
            let executor = cx.background_executor().clone();
            let started = Instant::now();
            let mut recovery_shown = false;
            let mut settings_in_front = true;
            loop {
                executor.timer(Duration::from_millis(750)).await;
                let manager = permissions.clone();
                let state = executor.spawn(async move { manager.check(kind) }).await;
                let action = guide_action(state, started.elapsed(), recovery_shown);
                // The system's own recording prompt also leads to System Settings.
                // Follow it there, but ignore a window that was already in front.
                let mut follow = false;
                if !docked && kind == PermissionKind::ScreenRecording {
                    let front = permissions.settings_window().is_frontmost();
                    follow = front && !settings_in_front;
                    settings_in_front = front;
                }
                if action == GuideAction::Wait && !follow {
                    continue;
                }
                let done = cx.update(|window, cx| {
                    match Self::owns_guide(window, cx) {
                        None => return false,
                        Some(false) => return true,
                        Some(true) => {}
                    }
                    if action != GuideAction::Complete {
                        if follow {
                            AppStore::show_guide(PermissionGuide { kind, docked: true }, cx);
                            return true;
                        }
                        recovery_shown = true;
                        let _ = view.update(cx, |dialog, cx| {
                            dialog.show_recovery = true;
                            cx.notify();
                        });
                        return false;
                    }
                    if let Some(settings) = cx.global::<AppStore>().settings_window {
                        let _ = settings.update(cx, |view, _, cx| view.refresh_permissions(cx));
                    }
                    Self::close_self(window, cx);
                    match kind {
                        PermissionKind::ScreenRecording => AppStore::offer_accessibility_guide(cx),
                        PermissionKind::Accessibility => {
                            // Offer it again if access is ever revoked.
                            Self::set_accessibility_dismissed(false, cx);
                            if permissions.check(PermissionKind::ScreenRecording)
                                == PermissionState::Denied
                            {
                                AppStore::open_or_focus_permission_dialog(cx);
                            }
                        }
                    }
                    true
                });
                if !matches!(done, Ok(false)) {
                    break;
                }
            }
        }));
    }

    /// Keep the docked guide attached to System Settings. Return to the dialog
    /// when System Settings closes before access was granted.
    fn track_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self.guide.kind;
        let handle: AnyWindowHandle = window.window_handle();
        let permissions = Arc::clone(&cx.global::<AppServices>().platform.permissions);
        self.settings_tracker = Some(cx.spawn_in(window, async move |view, cx| {
            let executor = cx.background_executor().clone();
            let mut opened = false;
            let mut closed_at = Some(Instant::now());
            let mut placed = None;
            let mut moved_at = Instant::now();
            loop {
                let settings = permissions.settings_window();
                if settings == SettingsWindow::Closed {
                    let since = *closed_at.get_or_insert_with(Instant::now);
                    if since.elapsed() >= closed_limit(opened) {
                        let done = cx.update(|window, cx| {
                            match Self::owns_guide(window, cx) {
                                None => return false,
                                Some(false) => return true,
                                Some(true) => {}
                            }
                            Self::close_self(window, cx);
                            AppStore::show_permission_guide(kind, cx);
                            true
                        });
                        if !matches!(done, Ok(false)) {
                            break;
                        }
                    }
                } else {
                    opened = true;
                    closed_at = None;
                }
                let Ok(height) = view.read_with(cx, |view, _| view.docked_height()) else {
                    break;
                };
                let frame = settings.guide_frame(height);
                if frame != placed {
                    placed = frame;
                    moved_at = Instant::now();
                    #[cfg(target_os = "macos")]
                    gpui_compat::apply_native_window_op_async(handle, cx, |raw| {
                        let _ = pinpaste_platform::macos::place_permission_guide(raw, frame);
                    });
                    #[cfg(not(target_os = "macos"))]
                    let _ = handle;
                }
                // Follow a moving window closely without polling fast while it rests.
                let moving = moved_at.elapsed() < Duration::from_millis(500);
                executor
                    .timer(Duration::from_millis(if moving { 16 } else { 100 }))
                    .await;
            }
        }));
    }

    fn docked_height(&self) -> f32 {
        if self.show_recovery { 188. } else { 132. }
    }

    fn render_docked(
        &self,
        text: PermissionDialogStrings,
        palette: ThemePalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = self.guide.kind;
        let hint = match (self.show_recovery, kind) {
            (false, _) => text.dock_hint,
            (true, PermissionKind::ScreenRecording) => text.restart_hint,
            (true, PermissionKind::Accessibility) => text.recovery,
        };
        let arrow = div()
            .size(px(30.))
            .flex_shrink_0()
            .rounded_full()
            .bg(rgb(0x0A84FF))
            .flex()
            .items_center()
            .justify_center()
            .relative()
            .child(Icon::ArrowUp.render(18., rgb(0xFFFFFF)));
        #[cfg(target_os = "macos")]
        let still = pinpaste_platform::macos::prefers_reduced_motion();
        #[cfg(not(target_os = "macos"))]
        let still = true;
        let arrow = if still {
            arrow.into_any_element()
        } else {
            arrow
                .with_animation(
                    "permission-guide-arrow",
                    Animation::new(Duration::from_millis(1200))
                        .repeat()
                        .with_easing(gpui::bounce(gpui::ease_in_out))
                        .with_max_fps(30.),
                    |arrow, delta| arrow.top(px(3. - 6. * delta)),
                )
                .into_any_element()
        };
        let button = |label: String| {
            div()
                .flex_shrink_0()
                .px_2()
                .py_1()
                .rounded_sm()
                .text_xs()
                .cursor_pointer()
                .child(label)
        };
        div()
            .size_full()
            .p_3()
            .rounded_xl()
            .bg(palette.window_bg)
            .border_1()
            .border_color(palette.panel_border)
            .text_color(palette.text_primary)
            .flex()
            .flex_col()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(arrow)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .children(self.app_drag.is_some().then(|| {
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(text.dock_title)
                            }))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_secondary)
                                    .child(hint),
                            ),
                    )
                    .children(
                        (self.show_recovery && kind == PermissionKind::ScreenRecording).then(
                            || {
                                button(text.restart)
                                    .bg(palette.accent)
                                    .text_color(palette.accent_text)
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.restart())
                            },
                        ),
                    )
                    .child(
                        button(text.later)
                            .bg(palette.surface)
                            .text_color(palette.text_secondary)
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                Self::dismiss(kind, window, cx);
                            }),
                    ),
            )
            .children(
                self.app_drag
                    .as_ref()
                    .map(|app| Self::app_card(app, palette, cx)),
            )
            .into_any_element()
    }

    fn app_card(app: &AppDrag, palette: ThemePalette, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        div()
            .id("permission-app-drag")
            .relative()
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_1p5()
            .rounded_lg()
            .bg(palette.surface)
            .border_1()
            .border_color(palette.control_active_border)
            .hover(move |s| s.bg(palette.surface_hover))
            .cursor(CursorStyle::OpenHand)
            .child(img(app.icon.clone()).size(px(36.)).flex_shrink_0())
            .child(
                div().text_sm().font_weight(FontWeight::MEDIUM).child(
                    app.path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                ),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, _| {
                    this.pressed_at = Some(event.position);
                }),
            )
            // Window-wide, because a quick drag can leave the card before its first move event.
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase.bubble() {
                                let _ = view.update(cx, |this, _| this.drag_app(event, window));
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
    }

    fn drag_app(&mut self, event: &MouseMoveEvent, window: &Window) {
        let Some(start) = self.pressed_at else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.pressed_at = None;
            return;
        }
        let moved = event.position - start;
        if moved.x.abs().max(moved.y.abs()) < px(3.) {
            return;
        }
        #[cfg(target_os = "macos")]
        if let (Some(app), Some(raw)) = (&self.app_drag, gpui_compat::raw_window_handle(window)) {
            match pinpaste_platform::macos::begin_app_drag(raw, &app.path) {
                Ok(()) => self.pressed_at = None,
                // A replayed move has no AppKit event. The next real one will do.
                Err(err) => tracing::debug!(%err, "app drag not started yet"),
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = window;
    }

    fn render_dialog(
        &self,
        text: PermissionDialogStrings,
        title: String,
        denied: String,
        palette: ThemePalette,
    ) -> AnyElement {
        let kind = self.guide.kind;
        let body = match kind {
            PermissionKind::ScreenRecording => text.body,
            PermissionKind::Accessibility => text.accessibility_body,
        };
        let button = |label: String| {
            div()
                .px_3()
                .py_1p5()
                .rounded_sm()
                .text_xs()
                .cursor_pointer()
                .child(label)
        };
        div()
            .size_full()
            .p_5()
            .bg(palette.window_bg)
            .text_color(palette.text_primary)
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .child(title),
                            )
                            .children((self.status == PermissionState::Denied).then(|| {
                                div()
                                    .flex_shrink_0()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .text_xs()
                                    .bg(rgb(0xDC2626))
                                    .text_color(rgb(0xFFFFFF))
                                    .child(denied)
                            })),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_sm()
                            .text_color(palette.text_secondary)
                            .child(body),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .pt_3()
                    .border_t_1()
                    .border_color(palette.divider)
                    .child(
                        button(text.later)
                            .bg(palette.surface)
                            .text_color(palette.text_secondary)
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                Self::dismiss(kind, window, cx);
                            }),
                    )
                    .child(
                        button(text.open_settings)
                            .bg(palette.accent)
                            .text_color(palette.accent_text)
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                AppStore::authorize(kind, cx);
                            }),
                    ),
            )
            .into_any_element()
    }
}

impl Render for PermissionDialogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.permission_watch.is_none() {
            self.watch_permission(window, cx);
            if self.guide.docked {
                self.track_settings(window, cx);
            }
            let handle = window.window_handle();
            let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
            gpui_compat::schedule_native_window_op(handle, cx, move |raw| {
                let _ = ext.set_ime_enabled(raw, false);
            });
        }
        let store = cx.global::<AppStore>().config.read(cx);
        let palette = ThemePalette::resolve(store.config.general.theme);
        let text = store.strings.permission_dialog.clone();
        if self.guide.docked {
            return self.render_docked(text, palette, cx);
        }
        let title = match self.guide.kind {
            PermissionKind::ScreenRecording => text.title.clone(),
            PermissionKind::Accessibility => store.strings.settings.perm_accessibility.clone(),
        };
        let denied = store.strings.settings.perm_denied.clone();
        self.render_dialog(text, title, denied, palette)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_grant_offers_recovery_once_and_keeps_watching() {
        use PermissionState::*;
        assert_eq!(
            guide_action(Denied, Duration::ZERO, false),
            GuideAction::Wait
        );
        let later = Duration::from_secs(15);
        assert_eq!(guide_action(Denied, later, false), GuideAction::Recover);
        assert_eq!(guide_action(Denied, later, true), GuideAction::Wait);
        assert_eq!(guide_action(Granted, later, true), GuideAction::Complete);
        assert_eq!(
            guide_action(Granted, Duration::ZERO, false),
            GuideAction::Complete
        );
        assert_eq!(
            guide_action(NotRequired, Duration::ZERO, false),
            GuideAction::Complete
        );
    }

    #[test]
    fn optional_guide_after_recording_grant_respects_snap_preferences() {
        let mut config = pinpaste_core::config::AppConfig::default();
        config.snip.auto_detect_ui_elements = true;
        assert!(should_offer_accessibility(&config));
        config.general.accessibility_guide_dismissed = true;
        assert!(!should_offer_accessibility(&config));
        config.general.accessibility_guide_dismissed = false;
        config.general.check_permissions_on_start = false;
        assert!(should_offer_accessibility(&config));
        config.general.check_permissions_on_start = true;
        config.snip.auto_detect_ui_elements = false;
        assert!(!should_offer_accessibility(&config));
    }

    #[test]
    fn drag_offers_the_running_bundle() {
        let exe = Path::new("/Users/测试/My Apps/PinPaste Beta.app/Contents/MacOS/pinpaste");
        assert_eq!(
            bundle_root(exe),
            Some(Path::new("/Users/测试/My Apps/PinPaste Beta.app"))
        );
    }

    #[test]
    fn never_offer_a_bare_executable_or_unrelated_parent() {
        for exe in [
            "/code/target/debug/pinpaste",
            "/Applications/Terminal.app/Contents/Resources/pinpaste",
            "/tmp/Build/Contents/MacOS/pinpaste",
            "/tmp/Test.app/Other/MacOS/pinpaste",
        ] {
            assert_eq!(bundle_root(Path::new(exe)), None);
        }
    }
}
