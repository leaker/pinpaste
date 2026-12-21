use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, AppContext, AsyncApp, Context, Entity, FontWeight, IntoElement, ParentElement, Render,
    Styled, Window, WindowHandle, div, px, rgb, rgba,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::geometry::{LogicalRect, MonitorInfo};

use crate::gpui_compat::{self, toast_window_options};
use crate::state::{AppServices, AppStore};
use crate::theme::ThemePalette;

pub const TOAST_WIDTH: f32 = 380.0;
pub const TOAST_HEIGHT: f32 = 60.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Info,
    Progress,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct ToastMessage {
    pub kind: ToastKind,
    pub title: String,
    pub detail: Option<String>,
    pub swatch: Option<Rgba8>,
    pub duration_ms: u64,
}

impl ToastMessage {
    pub fn success(title: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            kind: ToastKind::Success,
            title: title.into(),
            detail,
            swatch: None,
            duration_ms: 2100,
        }
    }

    pub fn info(title: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            kind: ToastKind::Info,
            title: title.into(),
            detail,
            swatch: None,
            duration_ms: 2000,
        }
    }

    pub fn progress(title: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            kind: ToastKind::Progress,
            title: title.into(),
            detail,
            swatch: None,
            duration_ms: 15_000,
        }
    }

    pub fn warning(title: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            kind: ToastKind::Warning,
            title: title.into(),
            detail,
            swatch: None,
            duration_ms: 2800,
        }
    }

    pub fn error(title: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            kind: ToastKind::Error,
            title: title.into(),
            detail,
            swatch: None,
            duration_ms: 3200,
        }
    }

    pub fn color_swatch(title: impl Into<String>, color_text: String, color: Rgba8) -> Self {
        Self {
            kind: ToastKind::Success,
            title: title.into(),
            detail: Some(color_text),
            swatch: Some(color),
            duration_ms: 2200,
        }
    }
}

/// Collapse multiline OCR / path text into a crisp single-line preview for toast subtitles.
pub fn truncate_preview(raw: &str, max_chars: usize) -> String {
    let single_line: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single_line.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Non-activating, click-through floating HUD toast view rendered on the monitor under the cursor.
pub struct ToastWindowView {
    message: Entity<ToastMessage>,
}

impl ToastWindowView {
    pub fn new(message: Entity<ToastMessage>, cx: &mut Context<Self>) -> Self {
        let cfg = cx.global::<AppStore>().config.clone();
        cx.observe(&cfg, |_, _, cx| cx.notify()).detach();
        cx.observe(&message, |_, _, cx| cx.notify()).detach();
        Self { message }
    }
}

impl Render for ToastWindowView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette =
            ThemePalette::resolve(cx.global::<AppStore>().config.read(cx).config.general.theme);
        let msg = self.message.read(cx).clone();
        let (accent_rgb, badge_bg, icon_text) = match msg.kind {
            ToastKind::Success => (0x28A766, 0x28A76626, "✓"),
            ToastKind::Info => (0xA1A1AA, 0xA1A1AA26, "i"),
            ToastKind::Progress => (0xD4D4D8, 0xD4D4D826, "…"),
            ToastKind::Warning => (0xEAB308, 0xEAB30826, "!"),
            ToastKind::Error => (0xEF4444, 0xEF444426, "✕"),
        };

        let leading = if let Some(c) = msg.swatch {
            let swatch_hex = ((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32);
            div()
                .w(px(24.0))
                .h(px(24.0))
                .rounded_md()
                .border_2()
                .border_color(palette.panel_border)
                .bg(rgb(swatch_hex))
        } else {
            div()
                .w(px(24.0))
                .h(px(24.0))
                .rounded_full()
                .bg(rgba(badge_bg))
                .border_1()
                .border_color(rgb(accent_rgb))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(accent_rgb))
                .child(icon_text)
        };

        let mut text_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .justify_center()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(msg.title),
            );

        if let Some(detail) = msg.detail.filter(|s| !s.is_empty()) {
            text_col = text_col.child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(detail),
            );
        }

        div()
            .size_full()
            .px_3p5()
            .py_2()
            .rounded_xl()
            .bg(palette.toast_bg)
            .border_1()
            .border_color(palette.toast_border)
            .shadow_md()
            .flex()
            .items_center()
            .gap_2p5()
            .child(leading)
            .child(text_col)
    }
}

/// Singleton global manager controlling the reusable non-intrusive floating feedback HUD.
/// Keeps one lightweight OS window hidden off-screen (`orderOut`) when idle so rapid sequential
/// operations never destroy/recreate Metal swapchains or race macOS CVDisplayLink callbacks.
#[derive(Default)]
pub struct ToastManager {
    current: Option<Entity<ToastMessage>>,
    window: Option<WindowHandle<ToastWindowView>>,
    visible: bool,
    opening: bool,
    generation: u64,
    last_message: Option<ToastMessage>,
}

impl ToastManager {
    pub fn last_message(&self) -> Option<&ToastMessage> {
        self.last_message.as_ref()
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn success(title: impl Into<String>, detail: Option<String>, cx: &mut App) {
        Self::show(ToastMessage::success(title, detail), cx);
    }

    pub fn info(title: impl Into<String>, detail: Option<String>, cx: &mut App) {
        Self::show(ToastMessage::info(title, detail), cx);
    }

    pub fn progress(title: impl Into<String>, detail: Option<String>, cx: &mut App) {
        Self::show(ToastMessage::progress(title, detail), cx);
    }

    pub fn warning(title: impl Into<String>, detail: Option<String>, cx: &mut App) {
        Self::show(ToastMessage::warning(title, detail), cx);
    }

    pub fn error(title: impl Into<String>, detail: Option<String>, cx: &mut App) {
        Self::show(ToastMessage::error(title, detail), cx);
    }

    pub fn color(title: impl Into<String>, color_text: String, color: Rgba8, cx: &mut App) {
        Self::show(ToastMessage::color_swatch(title, color_text, color), cx);
    }

    pub fn dismiss(cx: &mut App) {
        let entity = cx.global::<AppStore>().toast.clone();
        let existing = entity.update(cx, |this, _| {
            this.generation = this.generation.wrapping_add(1);
            this.visible = false;
            this.window
        });
        if let Some(handle) = existing {
            let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
            gpui_compat::schedule_native_window_op(handle.into(), cx, move |raw| {
                let _ = ext.hide_toast_window(raw);
            });
        }
    }

    pub fn show(message: ToastMessage, cx: &mut App) {
        let entity = cx.global::<AppStore>().toast.clone();
        let duration_ms = message.duration_ms.max(400);

        let (gen_id, existing_handle, need_open, msg_entity) = entity.update(cx, |this, cx| {
            this.generation = this.generation.wrapping_add(1);
            this.visible = true;
            this.last_message = Some(message.clone());

            let msg_entity = if let Some(existing) = this.current.clone() {
                existing.update(cx, |m, cx| {
                    *m = message;
                    cx.notify();
                });
                existing
            } else {
                let created = cx.new(|_| message);
                this.current = Some(created.clone());
                created
            };

            let need_open = this.window.is_none() && !this.opening;
            if need_open {
                this.opening = true;
            }
            (this.generation, this.window, need_open, msg_entity)
        });

        let platform = Arc::clone(&cx.global::<AppServices>().platform);
        let monitors = platform.capturer.list_monitors().unwrap_or_default();
        let cursor = platform.cursor_position();
        let target_mon = pick_toast_monitor(&monitors, cursor);
        let bounds = toast_bounds_for_monitor(target_mon.as_ref());
        let ext = Arc::clone(&platform.window_ext);

        // Schedule auto-hide timer tied to `gen_id` so newer toasts cleanly extend lifetime.
        let dismiss_entity = entity.clone();
        let ext_hide = Arc::clone(&ext);
        cx.spawn(async move |cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(duration_ms))
                .await;
            let to_hide = cx.update(|cx| {
                dismiss_entity.update(cx, |this, _| {
                    if this.generation != gen_id {
                        return None;
                    }
                    this.visible = false;
                    this.window
                })
            });
            if let Some(handle) = to_hide {
                gpui_compat::apply_native_window_op_async(handle.into(), cx, move |raw| {
                    let _ = ext_hide.hide_toast_window(raw);
                });
            }
        })
        .detach();

        // Fast path: reuse existing hidden/visible window (<0.2ms, zero GPU allocation).
        if let Some(handle) = existing_handle {
            gpui_compat::schedule_native_window_op(handle.into(), cx, move |raw| {
                let _ = ext.configure_toast_window(raw, bounds);
            });
            return;
        }

        if !need_open {
            return;
        }

        let options = toast_window_options(bounds, target_mon.as_ref());
        let open_task = cx.open_window(options, move |window, cx| {
            window.set_window_title(pinpaste_platform::inspector::TOAST_WINDOW_TITLE);
            cx.new(|cx| ToastWindowView::new(msg_entity, cx))
        });

        cx.spawn(async move |cx: &mut AsyncApp| match open_task.await {
            Ok(handle) => {
                let should_show = cx.update(|cx| {
                    entity.update(cx, |this, _| {
                        this.opening = false;
                        this.window = Some(handle);
                        this.visible
                    })
                });
                gpui_compat::apply_native_window_op_async(handle.into(), cx, move |raw| {
                    if should_show {
                        if let Err(err) = ext.configure_toast_window(raw, bounds) {
                            tracing::debug!(%err, "failed to configure native toast window");
                        }
                    } else {
                        let _ = ext.hide_toast_window(raw);
                    }
                });
            }
            Err(err) => {
                tracing::debug!(%err, "failed to open feedback toast window");
                cx.update(|cx| {
                    entity.update(cx, |this, _| this.opening = false);
                });
            }
        })
        .detach();
    }
}

fn pick_toast_monitor(
    monitors: &[MonitorInfo],
    cursor: Option<pinpaste_core::geometry::LogicalPoint>,
) -> Option<MonitorInfo> {
    if let Some(pt) = cursor
        && let Some(mon) = monitors.iter().find(|m| m.logical_bounds.contains(pt))
    {
        return Some(mon.clone());
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
        .cloned()
}

fn toast_bounds_for_monitor(monitor: Option<&MonitorInfo>) -> LogicalRect {
    match monitor {
        Some(m) => {
            let x = m.logical_bounds.x + (m.logical_bounds.width - TOAST_WIDTH) * 0.5;
            let y = m.logical_bounds.bottom() - TOAST_HEIGHT - 64.0;
            LogicalRect::new(x, y, TOAST_WIDTH, TOAST_HEIGHT).clamp_within(m.logical_bounds)
        }
        None => LogicalRect::new(400.0, 680.0, TOAST_WIDTH, TOAST_HEIGHT),
    }
}
