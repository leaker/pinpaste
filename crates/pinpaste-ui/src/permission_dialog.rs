use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AppContext, Context, CursorStyle, ExternalDragPayload, FileDragPaths, FontWeight, Image,
    ImageFormat, InteractiveElement, IntoElement, MouseButton, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, div, img, px, rgb,
};
use pinpaste_platform::permission::{PermissionKind, PermissionState};

use crate::gpui_compat;
use crate::state::{AppServices, AppStore};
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

    fn payload(path: &Path) -> ExternalDragPayload {
        // .app is a package directory. GPUI hands its file URL to AppKit on window exit.
        ExternalDragPayload::Files(FileDragPaths::new([(path.to_owned(), true)]))
    }

    fn card(&self, hint: String, palette: ThemePalette) -> impl IntoElement {
        let icon = self.icon.clone();
        div()
            .id("permission-app-drag")
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(palette.surface)
            .border_1()
            .border_color(palette.panel_border)
            .hover(move |s| s.bg(palette.surface_hover).border_color(palette.text_muted))
            .cursor(CursorStyle::OpenHand)
            .child(img(icon.clone()).size(px(44.)).flex_shrink_0())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div().text_sm().font_weight(FontWeight::SEMIBOLD).child(
                            self.path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                        ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_secondary)
                            .child(hint),
                    ),
            )
            .on_drag(self.path.clone(), move |_, offset, _, cx| {
                cx.new(|_| DragPreview(icon.clone(), offset))
            })
            .external_drag_payload(|path: &PathBuf, _, _| Some(Self::payload(path)))
    }
}

struct DragPreview(Arc<Image>, gpui::Point<gpui::Pixels>);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Keep the preview beneath the pointer even when dragging from the label.
        div()
            .relative()
            .left(self.1.x - px(20.))
            .top(self.1.y - px(20.))
            .child(img(self.0.clone()).size(px(40.)))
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

/// One permission per window, with a matching System Settings destination and watcher.
pub struct PermissionDialogView {
    pub(crate) kind: PermissionKind,
    status: PermissionState,
    show_recovery: bool,
    // Dropping the view cancels both the timer and its pending check.
    permission_watch: Option<gpui::Task<()>>,
    app_drag: Option<AppDrag>,
}

impl PermissionDialogView {
    pub fn new(kind: PermissionKind, cx: &mut Context<Self>) -> Self {
        let cfg = cx.global::<AppStore>().config.clone();
        cx.observe(&cfg, |_, _, cx| cx.notify()).detach();
        let status = cx.global::<AppServices>().platform.permissions.check(kind);
        Self {
            kind,
            status,
            show_recovery: false,
            permission_watch: None,
            app_drag: AppDrag::current(
                ThemePalette::resolve(cfg.read(cx).config.general.theme).is_dark,
            ),
        }
    }

    fn set_accessibility_dismissed(dismissed: bool, cx: &mut gpui::App) {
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
}

impl Render for PermissionDialogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let kind = self.kind;
        if self.permission_watch.is_none() {
            let permissions = Arc::clone(&cx.global::<AppServices>().platform.permissions);
            self.permission_watch = Some(cx.spawn_in(window, async move |view, cx| {
                let executor = cx.background_executor().clone();
                let started = std::time::Instant::now();
                let mut recovery_shown = false;
                loop {
                    executor.timer(Duration::from_millis(750)).await;
                    let manager = permissions.clone();
                    let state = executor.spawn(async move { manager.check(kind) }).await;
                    let action = guide_action(state, started.elapsed(), recovery_shown);
                    if action == GuideAction::Wait {
                        continue;
                    }
                    let done = cx.update(|window, cx| {
                        let store = cx.global::<AppStore>();
                        // The first draw can precede registration of the handle.
                        let Some(owner) = store.permission_window else {
                            return false;
                        };
                        if owner.window_id() != window.window_handle().window_id() {
                            return true;
                        }
                        if action == GuideAction::Recover {
                            recovery_shown = true;
                            let _ = view.update(cx, |dialog, cx| {
                                dialog.show_recovery = true;
                                cx.notify();
                            });
                            return false;
                        }
                        if let Some(settings) = store.settings_window {
                            let _ = settings.update(cx, |view, _, cx| view.refresh_permissions(cx));
                        }
                        if kind == PermissionKind::Accessibility {
                            // Offer it again if access is ever revoked.
                            Self::set_accessibility_dismissed(false, cx);
                        }
                        Self::close_self(window, cx);
                        match kind {
                            PermissionKind::ScreenRecording => {
                                AppStore::offer_accessibility_guide(cx)
                            }
                            PermissionKind::Accessibility => {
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
            let handle = window.window_handle();
            let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
            gpui_compat::schedule_native_window_op(handle, cx, move |raw| {
                let _ = ext.set_ime_enabled(raw, false);
            });
        }
        let (dlg, granted_str, denied_str, palette) = {
            let store = cx.global::<AppStore>().config.read(cx);
            let s = &store.strings;
            (
                {
                    let mut dialog = s.permission_dialog.clone();
                    if kind == PermissionKind::Accessibility {
                        dialog.title = s.settings.perm_accessibility.clone();
                        dialog.body = dialog.accessibility_body.clone();
                        dialog.drag_body = dialog.accessibility_body.clone();
                        dialog.drag_hint = dialog.accessibility_drag_hint.clone();
                    }
                    dialog
                },
                s.settings.perm_granted.clone(),
                s.settings.perm_denied.clone(),
                ThemePalette::resolve(store.config.general.theme),
            )
        };
        let is_granted = self.status == PermissionState::Granted;

        let drag = self.app_drag.as_ref().filter(|_| !is_granted);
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
                                    .text_color(palette.text_primary)
                                    .child(dlg.title),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .text_xs()
                                    .bg(if is_granted {
                                        palette.success
                                    } else {
                                        rgb(0xDC2626)
                                    })
                                    .text_color(rgb(0xFFFFFF))
                                    .child(if is_granted { granted_str } else { denied_str }),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_sm()
                            .text_color(palette.text_secondary)
                            .child(if drag.is_some() && self.show_recovery {
                                dlg.recovery
                            } else if drag.is_some() {
                                dlg.drag_body
                            } else {
                                dlg.body
                            }),
                    ),
            )
            .children(drag.map(|app| app.card(dlg.drag_hint, palette)))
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
                        div()
                            .px_3()
                            .py_1p5()
                            .rounded_sm()
                            .text_xs()
                            .bg(palette.surface)
                            .text_color(palette.text_secondary)
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                if kind == PermissionKind::Accessibility {
                                    Self::set_accessibility_dismissed(true, cx);
                                }
                                Self::close_self(window, cx);
                            })
                            .child(dlg.later),
                    )
                    .child(
                        div()
                            .px_3()
                            .py_1p5()
                            .rounded_sm()
                            .text_xs()
                            .bg(palette.accent)
                            .text_color(palette.accent_text)
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
                                // Keep the drag source visible when System Settings comes forward.
                                #[cfg(target_os = "macos")]
                                gpui_compat::schedule_native_window_op(
                                    _window.window_handle(),
                                    cx,
                                    move |raw| {
                                        let _ = pinpaste_platform::macos::float_permission_guide(raw);
                                    },
                                );
                                if kind == PermissionKind::ScreenRecording {
                                    // Setting up again from the start. Continue with Accessibility
                                    // afterwards, including when macOS restarts the app in between.
                                    Self::set_accessibility_dismissed(false, cx);
                                }
                                let permissions = Arc::clone(&cx.global::<AppServices>().platform.permissions);
                                // Native prompts can run a nested event loop. Release the GPUI
                                // borrow before calling into AppKit.
                                cx.spawn(async move |_| {
                                    if let Err(err) = permissions.request_or_open_settings(kind) {
                                        tracing::warn!(%err, ?kind, "failed to open permission settings");
                                    }
                                }).detach();
                            })
                            .child(dlg.open_settings),
                    ),
            )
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
    fn drag_offers_the_running_bundle_as_one_directory() {
        let exe = Path::new("/Users/测试/My Apps/PinPaste Beta.app/Contents/MacOS/pinpaste");
        let bundle = bundle_root(exe).unwrap();
        let ExternalDragPayload::Files(files) = AppDrag::payload(bundle);
        assert_eq!(
            files.entries(),
            &[(PathBuf::from("/Users/测试/My Apps/PinPaste Beta.app"), true)]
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
