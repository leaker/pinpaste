use std::sync::Arc;

use gpui::{
    BorrowAppContext, Context, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, Styled, Window, div, rgb,
};
use pinpaste_platform::permission::{PermissionKind, PermissionState};

use crate::gpui_compat;
use crate::state::{AppServices, AppStore};
use crate::theme::ThemePalette;

/// Interactive bilingual Screen Recording permission onboarding dialog shown when macOS
/// permission is missing on startup or capture trigger.
pub struct PermissionDialogView {
    status: PermissionState,
    ime_suppressed: bool,
}

impl PermissionDialogView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let cfg = cx.global::<AppStore>().config.clone();
        cx.observe(&cfg, |_, _, cx| cx.notify()).detach();
        let status = cx
            .global::<AppServices>()
            .platform
            .permissions
            .check(PermissionKind::ScreenRecording);
        Self {
            status,
            ime_suppressed: false,
        }
    }

    fn close_self(window: &mut Window, cx: &mut gpui::App) {
        cx.update_global::<AppStore, _>(|store, _| {
            store.permission_window = None;
        });
        gpui_compat::close_windows_deferred(vec![window.window_handle()], cx);
    }
}

impl Render for PermissionDialogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.ime_suppressed {
            self.ime_suppressed = true;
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
                s.permission_dialog.clone(),
                s.settings.perm_granted.clone(),
                s.settings.perm_denied.clone(),
                ThemePalette::resolve(store.config.general.theme),
            )
        };
        let is_granted = self.status == PermissionState::Granted;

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
                            .child(dlg.body),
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
                        div()
                            .px_3()
                            .py_1p5()
                            .rounded_sm()
                            .text_xs()
                            .bg(palette.surface)
                            .text_color(palette.text_secondary)
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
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
                            .bg(palette.surface)
                            .text_color(palette.text_primary)
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    let perms = Arc::clone(
                                        &cx.global::<AppServices>().platform.permissions,
                                    );
                                    this.status = perms.check(PermissionKind::ScreenRecording);
                                    if this.status == PermissionState::Granted {
                                        Self::close_self(window, cx);
                                    } else {
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(dlg.recheck),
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
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                let perms =
                                    Arc::clone(&cx.global::<AppServices>().platform.permissions);
                                let _ =
                                    perms.request_or_open_settings(PermissionKind::ScreenRecording);
                            })
                            .child(dlg.open_settings),
                    ),
            )
    }
}
