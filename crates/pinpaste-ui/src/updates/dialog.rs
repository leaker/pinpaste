use super::{Updater, install, request_check, strings};
use crate::{state::AppStore, theme::ThemePalette};
use gpui::{
    App, AppContext, AsyncApp, Bounds, Context, FocusHandle, FontWeight, Image, ImageFormat,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, WindowBounds, WindowOptions, div, img, px, rgb,
    size,
};
use std::sync::Arc;

pub(super) struct UpdateDialog {
    icon: Arc<Image>,
    focus: FocusHandle,
}

pub(super) fn visible(cx: &App) -> bool {
    let state = cx.global::<Updater>();
    state.opening_dialog || state.dialog.is_some_and(|h| h.read(cx).is_ok())
}

pub(super) fn show(cx: &mut App) {
    let state = cx.default_global::<Updater>();
    if state.opening_dialog {
        return;
    }
    if let Some(handle) = state.dialog
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        cx.activate(true);
        return;
    }
    cx.global_mut::<Updater>().opening_dialog = true;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(360.), px(238.)),
            cx,
        ))),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(strings(cx).check_update.into()),
            ..Default::default()
        }),
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let task = cx.open_window(options, |window, cx| {
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            let bytes: &[u8] = if palette(cx).is_dark {
                include_bytes!("../../../../assets/icons/pinpaste.png")
            } else {
                include_bytes!("../../../../assets/icons/pinpaste-light.png")
            };
            UpdateDialog {
                focus,
                icon: Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec())),
            }
        })
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let result = task.await;
        cx.update(|cx| {
            cx.global_mut::<Updater>().opening_dialog = false;
            match result {
                Ok(handle) => {
                    cx.global_mut::<Updater>().dialog = Some(handle);
                    cx.activate(true);
                }
                Err(err) => {
                    tracing::warn!(%err, "cannot open update dialog");
                    AppStore::open_or_focus_settings(cx);
                }
            }
        });
    })
    .detach();
}

fn palette(cx: &App) -> ThemePalette {
    ThemePalette::resolve(cx.global::<AppStore>().config.read(cx).config.general.theme)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Close,
    Retry,
    Install,
}

impl Render for UpdateDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let st = strings(cx);
        let state = cx.global::<Updater>();
        let palette = palette(cx);
        let current = format!("PinPaste v{}", env!("CARGO_PKG_VERSION"));
        let (title, detail, action, label) = if state.checking {
            (st.checking_update, current, Action::Close, st.close)
        } else if state.check_failed {
            (
                st.update_check_failed,
                current,
                Action::Retry,
                st.retry_update,
            )
        } else if let Some(next) = &state.available {
            let detail = format!("{current}  →  v{}", next.version());
            if state.installing {
                let title = if state.waiting && !state.committing {
                    st.update_waiting
                } else if let Some(t) = &state.transfer {
                    format!("{} {}%", st.installing_update, t.percent())
                } else {
                    st.installing_update
                };
                (title, detail, Action::Close, st.close)
            } else if state.failed {
                (st.update_failed, detail, Action::Install, st.retry_update)
            } else {
                (
                    st.update_found_title,
                    detail,
                    Action::Install,
                    st.install_update,
                )
            }
        } else {
            (
                st.update_current_title,
                current,
                Action::Close,
                st.update_ok,
            )
        };
        let execute = move |window: &mut Window, cx: &mut App| match action {
            Action::Close => window.remove_window(),
            Action::Retry => request_check(cx, true),
            Action::Install => install(cx),
        };
        let button = || {
            div()
                .flex_1()
                .py_2()
                .rounded_lg()
                .text_center()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            .bg(palette.window_bg)
            .text_color(palette.text_primary)
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .p_5()
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => window.remove_window(),
                    "enter" if !event.is_held => execute(window, cx),
                    _ => {}
                }
            })
            .child(img(self.icon.clone()).size(px(60.)).flex_shrink_0())
            .child(
                div()
                    .w_full()
                    .text_center()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_secondary)
                    .child(detail),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap_2()
                    .children((action != Action::Close).then(|| {
                        button()
                            .id("dismiss-update")
                            .bg(palette.surface)
                            .hover(move |s| s.bg(palette.surface_hover))
                            .child(st.cancel_update)
                            .on_click(|_, window, _| window.remove_window())
                    }))
                    .child(
                        button()
                            .id("confirm-update")
                            .bg(rgb(0x006dde))
                            .text_color(rgb(0xffffff))
                            .hover(|s| s.bg(rgb(0x005fc5)))
                            .child(label)
                            .on_click(move |_, window, cx| execute(window, cx)),
                    ),
            )
    }
}
