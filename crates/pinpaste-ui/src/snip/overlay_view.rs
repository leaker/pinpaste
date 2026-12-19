use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ObjectFit, ParentElement, Pixels, Point, Render, RenderImage, ScrollEvent,
    Styled, StyledImage, UTF16Selection, Window, canvas, div, img, point, px, rgb, rgba, size,
};
use pinpaste_core::annotation::{
    AnnotationStyle, AnnotationTool, MosaicEffect, ShapeFillMode, TextEffect,
    contrasting_text_effect_color,
};
use pinpaste_core::geometry::{LogicalPoint, MonitorInfo};
use pinpaste_core::snip::{BgraFrame, ResizeHandle, SnipDragMode, SnipPhase, SnipSession};

use crate::actions::{
    CTX_SNIP_OVERLAY, CTX_SNIP_TEXT_INPUT, CancelSnip, CommitCopy, CommitOcr, CommitPin,
    CommitSave, CommitSaveAs, CopyColor, DeleteSelectedAnnotation, HistoryNext, HistoryPrev,
    NudgeDown, NudgeDownFast, NudgeLeft, NudgeLeftFast, NudgeRight, NudgeRightFast, NudgeUp,
    NudgeUpFast, RedoAnnotation, SelectFullscreen, SelectToolArrow, SelectToolBlur,
    SelectToolBrush, SelectToolEllipse, SelectToolEraser, SelectToolHighlighter, SelectToolLine,
    SelectToolMosaic, SelectToolRect, SelectToolSelect, SelectToolSpotlight, SelectToolStepNumber,
    SelectToolText, ToggleColorFormat, UndoAnnotation,
};
use crate::gpui_compat;
use crate::scrubber::{
    ScrubKeyOutcome, ScrubPointerEnd, ScrubberSpec, ScrubberState, scroll_delta_y,
};
use crate::snip::canvas_layer::{
    LiveRedactionPreview, LiveTextEffectsCache, render_annotation_layers,
};
use crate::snip::magnifier::render_magnifier;
use crate::snip::toolbar::{ColorTarget, SnipScrubberId, render_snip_toolbar};
use crate::state::{AppServices, AppStore, SnipCommitMode, SnipCoordinator};
use crate::theme::ThemePalette;
use crate::toast::ToastManager;

/// Per-display frozen fullscreen overlay sharing a single `Entity<SnipSession>`.
pub struct SnipOverlayView {
    monitor: MonitorInfo,
    source_frame: Arc<BgraFrame>,
    frozen_image: Option<Arc<RenderImage>>,
    redaction_preview: LiveRedactionPreview,
    text_fx_cache: LiveTextEffectsCache,
    session: Entity<SnipSession>,
    focus_handle: FocusHandle,
    scrubber: ScrubberState<SnipScrubberId>,
    color_target: ColorTarget,
    ui_hit_test_gen: u64,
    last_ui_hit_test: Instant,
}

impl SnipOverlayView {
    pub fn new(
        monitor: MonitorInfo,
        frame: BgraFrame,
        session: Entity<SnipSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let frozen_image = gpui_compat::bgra_frame_to_render_image(&frame);
        let focus_handle = cx.focus_handle();
        // Always focus this overlay's root focus handle so actions (Esc/Enter/Cmd+C/Cmd+T/WASD)
        // dispatch immediately whenever this monitor's overlay receives key events.
        window.focus(&focus_handle, cx);
        let cfg = cx.global::<AppStore>().config.clone();
        cx.observe(&cfg, |_, _, cx| cx.notify()).detach();
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            monitor,
            source_frame: Arc::new(frame),
            frozen_image,
            redaction_preview: LiveRedactionPreview::default(),
            text_fx_cache: LiveTextEffectsCache::default(),
            session,
            focus_handle,
            scrubber: ScrubberState::default(),
            color_target: ColorTarget::Stroke,
            ui_hit_test_gen: 0,
            last_ui_hit_test: Instant::now() - Duration::from_secs(1),
        }
    }

    pub(crate) fn set_color_target(&mut self, target: ColorTarget, cx: &mut Context<Self>) {
        self.color_target = target;
        cx.notify();
    }

    pub(crate) fn update_style_and_persist(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut AnnotationStyle),
    ) {
        self.session.update(cx, |s, cx| {
            s.update_active_style(f);
            cx.notify();
        });
        SnipCoordinator::persist_tool_styles(&self.session, cx);
    }

    pub(crate) fn apply_scrubber_value(
        &mut self,
        id: SnipScrubberId,
        val: f32,
        persist: bool,
        cx: &mut Context<Self>,
    ) {
        self.session.update(cx, |s, cx| {
            match id {
                SnipScrubberId::StrokeWidth => s.update_active_style(|st| {
                    st.stroke_width = val.clamp(1.0, 64.0);
                }),
                SnipScrubberId::FontSize => s.update_active_style(|st| {
                    st.font_size = val.clamp(10.0, 120.0);
                }),
                SnipScrubberId::Opacity => s.update_active_style(|st| {
                    st.opacity = (val / 100.0).clamp(0.1, 1.0);
                }),
                SnipScrubberId::CornerRadius => s.update_active_style(|st| {
                    st.corner_radius = val.clamp(0.0, 48.0);
                }),
                SnipScrubberId::OutlineWidth => {
                    let is_text_ctx = s.active_tool == Some(AnnotationTool::Text)
                        || s.text_draft.is_some()
                        || (s.active_tool == Some(AnnotationTool::Select)
                            && s.annotations
                                .selected_id
                                .and_then(|sid| s.annotations.items.iter().find(|i| i.id == sid))
                                .is_some_and(|i| i.tool_kind() == AnnotationTool::Text));
                    s.update_active_style(|st| {
                        let w = val.clamp(0.0, 16.0);
                        st.outline_width = w;
                        if is_text_ctx {
                            if w < 0.5 && st.text_effect == TextEffect::Outline {
                                st.text_effect = TextEffect::None;
                            } else if w >= 0.5 && st.text_effect == TextEffect::None {
                                st.text_effect = TextEffect::Outline;
                                st.outline_color = contrasting_text_effect_color(
                                    st.color,
                                    TextEffect::Outline,
                                    st.outline_color,
                                );
                            }
                        }
                    });
                }
                SnipScrubberId::RotationDeg => {
                    s.set_selected_rotation_deg(val);
                }
                SnipScrubberId::MosaicBlock => s.update_active_style(|st| {
                    st.mosaic_block_size = val.round().clamp(3.0, 24.0) as u32;
                }),
                SnipScrubberId::BlurSigma => s.update_active_style(|st| {
                    st.blur_sigma = val.clamp(1.0, 24.0);
                }),
                SnipScrubberId::StepNext => {
                    let num = val.round().clamp(1.0, 99.0) as u32;
                    if s.active_tool == Some(AnnotationTool::Select)
                        && s.annotations.selected_id.is_some()
                    {
                        s.set_selected_step_number(num);
                    } else {
                        s.step_counter = num;
                    }
                }
            }
            cx.notify();
        });
        if persist && !matches!(id, SnipScrubberId::StepNext | SnipScrubberId::RotationDeg) {
            SnipCoordinator::persist_tool_styles(&self.session, cx);
        }
    }

    pub(crate) fn begin_scrubber(
        &mut self,
        id: SnipScrubberId,
        pos: Point<Pixels>,
        current_value: f32,
        spec: ScrubberSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_focused(window, cx);
        if let Some((prev_id, prev_val)) =
            self.scrubber
                .begin_pointer(id, f32::from(pos.x), f32::from(pos.y), current_value, spec)
        {
            self.apply_scrubber_value(prev_id, prev_val, true, cx);
        }
        cx.notify();
    }

    pub(crate) fn finish_scrubber_if_active(&mut self, cx: &mut Context<Self>) -> bool {
        match self.scrubber.finish_pointer() {
            ScrubPointerEnd::None => false,
            ScrubPointerEnd::EnteredTyping(_) => {
                cx.notify();
                true
            }
            ScrubPointerEnd::FinishedDrag(id) => {
                if !matches!(id, SnipScrubberId::StepNext | SnipScrubberId::RotationDeg) {
                    SnipCoordinator::persist_tool_styles(&self.session, cx);
                }
                cx.notify();
                true
            }
        }
    }

    pub(crate) fn scroll_scrubber(
        &mut self,
        id: SnipScrubberId,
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

    fn to_global_point(&self, pos: gpui::Point<gpui::Pixels>) -> LogicalPoint {
        LogicalPoint::new(
            self.monitor.logical_bounds.x + f32::from(pos.x),
            self.monitor.logical_bounds.y + f32::from(pos.y),
        )
    }

    /// Hand off keyboard focus smoothly when the cursor enters this monitor's overlay,
    /// scheduling the AppKit `makeKeyAndOrderFront` outside any GPUI `App` borrow.
    fn ensure_focused(&self, window: &mut Window, cx: &mut Context<Self>) {
        let coord = cx.global::<AppStore>().snip.clone();
        let already_focused_here = coord.read(cx).focused_display() == Some(self.monitor.id);
        if already_focused_here && window.is_window_active() {
            return;
        }
        coord.update(cx, |c, _| c.set_focused_display(self.monitor.id));
        window.focus(&self.focus_handle, cx);

        let handle = window.window_handle();
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        gpui_compat::schedule_native_window_op(handle, cx, move |raw| {
            let _ = ext.focus_window(raw);
        });
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((id, val)) = self.scrubber.commit_typing() {
            self.apply_scrubber_value(id, val, true, cx);
        }
        if event.button == MouseButton::Right {
            let (is_text, is_poly, has_tool, has_selection) = {
                let s = self.session.read(cx);
                (
                    s.is_editing_text(),
                    s.polyline_building,
                    s.active_tool.is_some(),
                    s.selection.is_some(),
                )
            };
            if is_text {
                self.session.update(cx, |s, cx| {
                    s.cancel_text_draft();
                    cx.notify();
                });
            } else if is_poly {
                self.session.update(cx, |s, cx| {
                    s.commit_polyline_draft();
                    cx.notify();
                });
            } else if has_tool {
                self.session.update(cx, |s, cx| {
                    s.set_active_tool(None);
                    cx.notify();
                });
            } else if has_selection {
                self.ensure_focused(window, cx);
                self.session.update(cx, |s, cx| {
                    s.clear_selection();
                    cx.notify();
                });
            } else {
                let coord = cx.global::<AppStore>().snip.clone();
                SnipCoordinator::cancel_snip(coord, cx);
            }
            return;
        }
        if event.button == MouseButton::Middle {
            let coord = cx.global::<AppStore>().snip.clone();
            SnipCoordinator::commit_snip(coord, SnipCommitMode::PinToScreen, cx);
            return;
        }

        let global = self.to_global_point(event.position);

        // Double-click finishes a multi-vertex polyline, re-edits an existing Text annotation in
        // Select mode, or (when no tool active) copies & exits.
        if event.click_count >= 2 && event.button == MouseButton::Left {
            let (is_poly, is_select_mode, should_commit) = {
                let s = self.session.read(cx);
                (
                    s.polyline_building,
                    s.phase == SnipPhase::Editing && s.active_tool == Some(AnnotationTool::Select),
                    s.phase == SnipPhase::Editing
                        && s.active_tool.is_none()
                        && s.selection.is_some_and(|r| r.contains(global)),
                )
            };
            if is_poly {
                self.session.update(cx, |s, cx| {
                    s.commit_polyline_draft();
                    cx.notify();
                });
                return;
            }
            if is_select_mode {
                let opened = self.session.update(cx, |s, cx| {
                    let ok = s.begin_edit_text_at(global);
                    if ok {
                        cx.notify();
                    }
                    ok
                });
                if opened {
                    self.ensure_focused(window, cx);
                    return;
                }
            }
            if should_commit {
                let coord = cx.global::<AppStore>().snip.clone();
                SnipCoordinator::commit_snip(coord, SnipCommitMode::CopyToClipboard, cx);
                return;
            }
        }

        self.ensure_focused(window, cx);
        self.session.update(cx, |session, cx| {
            session.begin_drag(global);
            cx.notify();
        });
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scrubber.is_dragging() {
            if let Some((id, val)) = self.scrubber.update_pointer(
                f32::from(event.position.x),
                f32::from(event.position.y),
                event.modifiers.shift,
            ) {
                self.apply_scrubber_value(id, val, false, cx);
            }
            return;
        }

        let is_dragging = self.session.read(cx).drag_anchor.is_some();
        if !is_dragging {
            self.ensure_focused(window, cx);
        }

        let global = self.to_global_point(event.position);
        let shift = event.modifiers.shift;
        let alt = event.modifiers.alt;
        let mut should_probe_ui_element = false;
        self.session.update(cx, |session, cx| {
            if session.drag_anchor.is_some() {
                session.update_drag_with_modifiers(global, shift, alt);
            } else {
                session.update_hover_with_modifiers(global, shift);
                should_probe_ui_element = session.phase == SnipPhase::HoverDetect;
            }
            cx.notify();
        });

        // Throttled background child UI element snapping (macOS AXUIElement when granted).
        if should_probe_ui_element
            && self.last_ui_hit_test.elapsed() >= Duration::from_millis(50)
            && cx
                .global::<AppStore>()
                .config
                .read(cx)
                .config
                .snip
                .auto_detect_ui_elements
        {
            self.last_ui_hit_test = Instant::now();
            self.ui_hit_test_gen = self.ui_hit_test_gen.wrapping_add(1);
            let gen_id = self.ui_hit_test_gen;
            let inspector = Arc::clone(&cx.global::<AppServices>().platform.inspector);
            let session_entity = self.session.clone();
            let own_pid = std::process::id();

            cx.spawn(async move |weak, cx| {
                let hit = cx
                    .background_executor()
                    .spawn(async move { inspector.hit_test_ui_element(global, own_pid) })
                    .await;
                if let Some(el) = hit {
                    let _ = weak.update(cx, |this, cx| {
                        if this.ui_hit_test_gen != gen_id {
                            return;
                        }
                        session_entity.update(cx, |s, cx| {
                            if s.phase == SnipPhase::HoverDetect {
                                // Only refine hover to a child UI control when smaller than the
                                // top-level window (never enlarge beyond window bounds).
                                let smaller = s.active_hover_rect.is_none_or(|win| {
                                    el.bounds_logical.width <= win.width + 2.0
                                        && el.bounds_logical.height <= win.height + 2.0
                                });
                                if smaller {
                                    s.active_hover_rect = Some(el.bounds_logical);
                                    cx.notify();
                                }
                            }
                        });
                    });
                }
            })
            .detach();
        }
    }

    fn on_mouse_up(&mut self, _event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.finish_scrubber_if_active(cx) {
            return;
        }
        self.session.update(cx, |session, cx| {
            session.finish_drag();
            cx.notify();
        });
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.scrubber.is_typing() {
            let outcome = self.scrubber.handle_key_down(
                event.keystroke.key.as_str(),
                event.keystroke.key_char.as_deref(),
                event.keystroke.modifiers.shift,
            );
            match outcome {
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
            return;
        }

        let (is_editing, has_marked) = {
            let s = self.session.read(cx);
            (
                s.is_editing_text(),
                s.text_draft
                    .as_ref()
                    .and_then(|td| td.marked_text.as_ref())
                    .is_some(),
            )
        };
        if !is_editing {
            return;
        }
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => {
                self.session.update(cx, |s, cx| {
                    s.cancel_text_draft();
                    cx.notify();
                });
            }
            "enter" if !has_marked => {
                if event.keystroke.modifiers.shift {
                    self.session.update(cx, |s, cx| {
                        if let Some(ref mut td) = s.text_draft {
                            td.content.push('\n');
                            cx.notify();
                        }
                    });
                } else {
                    self.session.update(cx, |s, cx| {
                        s.commit_text_draft();
                        cx.notify();
                    });
                }
            }
            "backspace" if !has_marked => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        td.content.pop();
                        cx.notify();
                    }
                });
            }
            _ => {}
        }
    }

    fn copy_color_under_cursor(&self, cx: &mut Context<Self>) {
        let (cursor, format) = {
            let s = self.session.read(cx);
            (s.cursor_pos, s.color_format)
        };
        let sampled = self
            .session
            .read(cx)
            .sample_pixel_at(cursor)
            .map(|(c, _, _)| (c, c.format(format)));
        if let Some((color, formatted)) = sampled {
            let clipboard = Arc::clone(&cx.global::<AppServices>().platform.clipboard);
            let write_res = clipboard.write_text(&formatted);
            tracing::info!(color = %formatted, "copied color under cursor");
            let coord = cx.global::<AppStore>().snip.clone();
            SnipCoordinator::cancel_snip(coord, cx);
            let t = cx
                .global::<AppStore>()
                .config
                .read(cx)
                .strings
                .toast
                .clone();
            if let Err(err) = write_res {
                ToastManager::error(t.snip_copy_failed, Some(err.to_string()), cx);
            } else {
                ToastManager::color(t.color_copied, formatted, color, cx);
            }
        }
    }

    pub(crate) fn select_tool(&mut self, tool: AnnotationTool, cx: &mut Context<Self>) {
        if let Some((id, val)) = self.scrubber.commit_typing() {
            self.apply_scrubber_value(id, val, true, cx);
        }
        self.scrubber.cancel_all();
        self.session.update(cx, |s, cx| {
            if s.selection.is_some() {
                s.phase = SnipPhase::Editing;
                s.set_active_tool(Some(tool));
                cx.notify();
            }
        });
        let next_target = {
            let s = self.session.read(cx);
            if matches!(
                s.active_tool,
                Some(AnnotationTool::Rect | AnnotationTool::Ellipse)
            ) && s.current_style.effective_fill_mode() == ShapeFillMode::Filled
            {
                ColorTarget::Fill
            } else {
                ColorTarget::Stroke
            }
        };
        self.color_target = next_target;
        cx.notify();
    }
}

impl Focusable for SnipOverlayView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for SnipOverlayView {
    fn accepts_text_input(&self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.session.read(cx).is_editing_text() && !self.scrubber.is_typing()
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let s = self.session.read(cx);
        let td = s.text_draft.as_ref()?;
        let mut full = td.content.clone();
        if let Some(ref m) = td.marked_text {
            full.push_str(m);
        }
        let utf16: Vec<u16> = full.encode_utf16().collect();
        let start = range.start.min(utf16.len());
        let end = range.end.min(utf16.len());
        *adjusted_range = Some(start..end);
        String::from_utf16(&utf16[start..end]).ok()
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let s = self.session.read(cx);
        let td = s.text_draft.as_ref()?;
        let mut len = td.content.encode_utf16().count();
        if let Some(ref m) = td.marked_text {
            len += m.encode_utf16().count();
        }
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let s = self.session.read(cx);
        let td = s.text_draft.as_ref()?;
        let marked = td.marked_text.as_ref()?;
        let start = td.content.encode_utf16().count();
        let end = start + marked.encode_utf16().count();
        Some(start..end)
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |s, cx| {
            if let Some(ref mut td) = s.text_draft
                && let Some(m) = td.marked_text.take()
            {
                td.content.push_str(&m);
                cx.notify();
            }
        });
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scrubber.is_typing() {
            return;
        }
        let text = text.to_string();
        self.session.update(cx, |s, cx| {
            if let Some(ref mut td) = s.text_draft {
                td.marked_text = None;
                td.content.push_str(&text);
                cx.notify();
            }
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scrubber.is_typing() {
            return;
        }
        let marked = if new_text.is_empty() {
            None
        } else {
            Some(new_text.to_string())
        };
        self.session.update(cx, |s, cx| {
            if let Some(ref mut td) = s.text_draft {
                td.marked_text = marked;
                cx.notify();
            }
        });
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let s = self.session.read(cx);
        let sel = s.selection?;
        let td = s.text_draft.as_ref()?;
        let x = sel.x - self.monitor.logical_bounds.x + td.origin.x;
        let y = sel.y - self.monitor.logical_bounds.y + td.origin.y;
        let h = (s.current_style.font_size + 10.0).max(24.0);
        Some(Bounds::new(
            point(
                element_bounds.origin.x + px(x),
                element_bounds.origin.y + px(y),
            ),
            size(px(120.0), px(h)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let s = self.session.read(cx);
        let td = s.text_draft.as_ref()?;
        Some(td.content.encode_utf16().count())
    }
}

impl Render for SnipOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            phase,
            active_rect,
            selection,
            drag_mode,
            cursor_pos,
            color_format,
            active_tool,
            current_style,
            items,
            draft,
            selected_id,
            text_draft,
            is_editing_text,
            show_magnifier,
            mask_opacity,
            border_color_rgb,
            mag_hint,
            theme_mode,
        ) = {
            let session = self.session.read(cx);
            let cfg_store = cx.global::<AppStore>().config.read(cx);
            let cfg = &cfg_store.config.snip;
            let bc = cfg.border_color;
            let bc_hex = ((bc.r as u32) << 16) | ((bc.g as u32) << 8) | (bc.b as u32);
            (
                session.phase,
                session.selection.or(session.active_hover_rect),
                session.selection,
                session.drag_mode,
                session.cursor_pos,
                session.color_format,
                session.active_tool,
                session.current_style,
                session.annotations.items.clone(),
                session.annotations.draft.clone(),
                session.annotations.selected_id,
                session.text_draft.clone(),
                session.is_editing_text(),
                cfg.show_magnifier,
                cfg.mask_opacity,
                bc_hex,
                cfg_store.strings.magnifier.hint.clone(),
                cfg_store.config.general.theme,
            )
        };
        let palette = ThemePalette::resolve(theme_mode);

        let mon_bounds = self.monitor.logical_bounds;
        let local_rect = active_rect.and_then(|r| r.intersect(mon_bounds));
        let key_ctx = if is_editing_text || self.scrubber.is_typing() {
            CTX_SNIP_TEXT_INPUT
        } else {
            CTX_SNIP_OVERLAY
        };

        let mut root = div()
            .key_context(key_ctx)
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(|_: &CancelSnip, _, cx| {
                let coord = cx.global::<AppStore>().snip.clone();
                SnipCoordinator::cancel_snip(coord, cx);
            })
            .on_action(|_: &CommitCopy, _, cx| {
                let coord = cx.global::<AppStore>().snip.clone();
                SnipCoordinator::commit_snip(coord, SnipCommitMode::CopyToClipboard, cx);
            })
            .on_action(|_: &CommitSave, _, cx| {
                let coord = cx.global::<AppStore>().snip.clone();
                SnipCoordinator::commit_snip(coord, SnipCommitMode::QuickSave, cx);
            })
            .on_action(|_: &CommitSaveAs, _, cx| {
                let coord = cx.global::<AppStore>().snip.clone();
                SnipCoordinator::commit_snip(coord, SnipCommitMode::SaveAs, cx);
            })
            .on_action(|_: &CommitPin, _, cx| {
                let coord = cx.global::<AppStore>().snip.clone();
                SnipCoordinator::commit_snip(coord, SnipCommitMode::PinToScreen, cx);
            })
            .on_action(|_: &CommitOcr, _, cx| {
                let coord = cx.global::<AppStore>().snip.clone();
                SnipCoordinator::commit_snip(coord, SnipCommitMode::OcrToClipboard, cx);
            })
            .on_action(cx.listener(|this, _: &CopyColor, _, cx| {
                this.copy_color_under_cursor(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectFullscreen, _, cx| {
                let bounds = this.monitor.logical_bounds;
                this.session.update(cx, |s, cx| {
                    s.select_rect(bounds);
                    cx.notify();
                });
            }))
            .on_action(|_: &HistoryPrev, _, cx| {
                let coord = cx.global::<AppStore>().snip.clone();
                SnipCoordinator::replay_history(coord, -1, cx);
            })
            .on_action(|_: &HistoryNext, _, cx| {
                let coord = cx.global::<AppStore>().snip.clone();
                SnipCoordinator::replay_history(coord, 1, cx);
            })
            .on_action(cx.listener(|this, _: &UndoAnnotation, _, cx| {
                this.session.update(cx, |s, cx| {
                    if s.annotations.undo() {
                        cx.notify();
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &RedoAnnotation, _, cx| {
                this.session.update(cx, |s, cx| {
                    if s.annotations.redo() {
                        cx.notify();
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &NudgeUp, _, cx| {
                this.session.update(cx, |s, cx| {
                    s.nudge_selection(0.0, -1.0);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &NudgeDown, _, cx| {
                this.session.update(cx, |s, cx| {
                    s.nudge_selection(0.0, 1.0);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &NudgeLeft, _, cx| {
                this.session.update(cx, |s, cx| {
                    s.nudge_selection(-1.0, 0.0);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &NudgeRight, _, cx| {
                this.session.update(cx, |s, cx| {
                    s.nudge_selection(1.0, 0.0);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &NudgeUpFast, _, cx| {
                this.session.update(cx, |s, cx| {
                    s.nudge_selection(0.0, -10.0);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &NudgeDownFast, _, cx| {
                this.session.update(cx, |s, cx| {
                    s.nudge_selection(0.0, 10.0);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &NudgeLeftFast, _, cx| {
                this.session.update(cx, |s, cx| {
                    s.nudge_selection(-10.0, 0.0);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &NudgeRightFast, _, cx| {
                this.session.update(cx, |s, cx| {
                    s.nudge_selection(10.0, 0.0);
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &ToggleColorFormat, _, cx| {
                this.session.update(cx, |s, cx| {
                    s.color_format = s.color_format.next();
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &SelectToolSelect, _, cx| {
                this.select_tool(AnnotationTool::Select, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolRect, _, cx| {
                this.select_tool(AnnotationTool::Rect, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolEllipse, _, cx| {
                this.select_tool(AnnotationTool::Ellipse, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolArrow, _, cx| {
                this.select_tool(AnnotationTool::Arrow, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolLine, _, cx| {
                this.select_tool(AnnotationTool::Polyline, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolBrush, _, cx| {
                this.select_tool(AnnotationTool::Brush, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolHighlighter, _, cx| {
                this.select_tool(AnnotationTool::Highlighter, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolSpotlight, _, cx| {
                this.select_tool(AnnotationTool::Spotlight, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolStepNumber, _, cx| {
                this.select_tool(AnnotationTool::StepNumber, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolMosaic, _, cx| {
                this.select_tool(AnnotationTool::Mosaic, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolBlur, _, cx| {
                if this.session.read(cx).active_tool != Some(AnnotationTool::Mosaic) {
                    this.select_tool(AnnotationTool::Mosaic, cx);
                }
                this.update_style_and_persist(cx, |st| {
                    st.mosaic_effect = MosaicEffect::Blur;
                });
            }))
            .on_action(cx.listener(|this, _: &SelectToolText, _, cx| {
                this.select_tool(AnnotationTool::Text, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolEraser, _, cx| {
                this.select_tool(AnnotationTool::Eraser, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteSelectedAnnotation, _, cx| {
                this.session.update(cx, |s, cx| {
                    if s.delete_selected_annotation() {
                        cx.notify();
                    }
                });
            }));

        // 1:1 frozen display backdrop with Fill (never Contain) to prevent letterboxing drift.
        if let Some(image) = self.frozen_image.clone() {
            root = root.child(
                img(image)
                    .object_fit(ObjectFit::Fill)
                    .absolute()
                    .inset_0()
                    .size_full(),
            );
        }

        // Live O(1)-incremental GPU redaction layers (committed + active draft, 1:1 with export).
        if let Some(sel) = selection {
            for redaction_img in self.redaction_preview.render_for_snip(
                &self.source_frame,
                &self.monitor,
                sel,
                &items,
                draft.as_ref(),
                window,
            ) {
                root = root.child(redaction_img);
            }
        }

        // Live vector/spotlight/step/text annotations + Photoshop transform handles inside selection.
        let is_rotating = matches!(
            drag_mode,
            Some(SnipDragMode::TransformAnnotation(
                pinpaste_core::annotation::AnnotationHandle::Rotate
            ))
        );
        if let Some(sel) = selection {
            for layer in render_annotation_layers(
                &self.monitor,
                sel,
                &items,
                draft.as_ref(),
                selected_id,
                text_draft.as_ref(),
                current_style,
                is_rotating,
                &mut self.text_fx_cache,
                window,
            ) {
                root = root.child(layer);
            }
        }

        let mask_alpha = (mask_opacity.clamp(0.1, 0.85) * 255.0).round() as u32;
        let mask_color = rgba(mask_alpha);

        if let (Some(full_sel), Some(rect)) = (active_rect, local_rect) {
            let rel_x = (rect.x - mon_bounds.x).max(0.0);
            let rel_y = (rect.y - mon_bounds.y).max(0.0);
            let rel_w = rect.width.max(0.0);
            let rel_h = rect.height.max(0.0);
            let right_w = (mon_bounds.width - (rel_x + rel_w)).max(0.0);
            let bottom_h = (mon_bounds.height - (rel_y + rel_h)).max(0.0);

            // 4-rect outside dimming mask so the selected/hovered area stays 100% clear & bright.
            if rel_y > 0.0 {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .w_full()
                        .h(px(rel_y))
                        .bg(mask_color),
                );
            }
            if bottom_h > 0.0 {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(rel_y + rel_h))
                        .w_full()
                        .h(px(bottom_h))
                        .bg(mask_color),
                );
            }
            if rel_x > 0.0 && rel_h > 0.0 {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(rel_y))
                        .w(px(rel_x))
                        .h(px(rel_h))
                        .bg(mask_color),
                );
            }
            if right_w > 0.0 && rel_h > 0.0 {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(rel_x + rel_w))
                        .top(px(rel_y))
                        .w(px(right_w))
                        .h(px(rel_h))
                        .bg(mask_color),
                );
            }

            // Draw only outer edges belonging to `full_sel` so cross-screen selections have no seam line.
            let mut frame_box = div()
                .absolute()
                .left(px(rel_x))
                .top(px(rel_y))
                .w(px(rel_w))
                .h(px(rel_h))
                .border_color(rgb(border_color_rgb));

            if (rect.y - full_sel.y).abs() < 1.5 {
                frame_box = frame_box.border_t_2();
            }
            if (rect.bottom() - full_sel.bottom()).abs() < 1.5 {
                frame_box = frame_box.border_b_2();
            }
            if (rect.x - full_sel.x).abs() < 1.5 {
                frame_box = frame_box.border_l_2();
            }
            if (rect.right() - full_sel.right()).abs() < 1.5 {
                frame_box = frame_box.border_r_2();
            }

            // Show dimension badge only on the monitor containing the selection's top-left corner.
            let owns_badge = (rect.x - full_sel.x).abs() < 1.5 && (rect.y - full_sel.y).abs() < 1.5;
            if owns_badge {
                let badge_top = if rel_y >= 28.0 { -26.0 } else { 6.0 };
                let phys_w = (full_sel.width * self.monitor.scale_factor).round() as u32;
                let phys_h = (full_sel.height * self.monitor.scale_factor).round() as u32;
                let label = format!("{phys_w} × {phys_h}");
                frame_box = frame_box.child(
                    div()
                        .absolute()
                        .top(px(badge_top))
                        .left(px(4.0))
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .border_1()
                        .border_color(palette.toolbar_border)
                        .bg(palette.toolbar_bg)
                        .text_xs()
                        .text_color(palette.text_primary)
                        .child(label),
                );
            }

            root = root.child(frame_box);

            // Render 8 interactive resize handle dots in Editing mode when no annotation tool is selected.
            if phase == SnipPhase::Editing && active_tool.is_none() {
                for handle in ResizeHandle::ALL {
                    let pt = handle.anchor_point(full_sel);
                    if mon_bounds.contains(pt) {
                        let hx = pt.x - mon_bounds.x - 4.0;
                        let hy = pt.y - mon_bounds.y - 4.0;
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(hx))
                                .top(px(hy))
                                .w(px(8.0))
                                .h(px(8.0))
                                .rounded_full()
                                .bg(rgb(0xFFFFFF))
                                .border_2()
                                .border_color(rgb(border_color_rgb)),
                        );
                    }
                }
            }
        } else {
            root = root.child(div().absolute().inset_0().bg(mask_color));
        }

        // Register native OS IME input handler while inline Text annotation is being edited.
        if is_editing_text {
            let focus_handle = self.focus_handle.clone();
            let view_entity = cx.entity();
            root = root.child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &focus_handle,
                            ElementInputHandler::new(bounds, view_entity.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            );
        }

        // Pixel magnifier + color picker during hover, selection drag, or resize handle drag.
        let show_mag_now = show_magnifier
            && matches!(
                (phase, drag_mode),
                (SnipPhase::HoverDetect, _)
                    | (SnipPhase::DragSelecting, _)
                    | (_, Some(SnipDragMode::ResizeSelection(_)))
            );
        if show_mag_now
            && let Some(mag) = render_magnifier(
                &self.monitor,
                &self.source_frame,
                cursor_pos,
                color_format,
                &mag_hint,
                palette,
            )
        {
            root = root.child(mag);
        }

        // Floating annotation toolbar once a selection is established in Editing phase.
        if phase == SnipPhase::Editing
            && let Some(sel) = selection
            && let Some(toolbar) = render_snip_toolbar(
                &self.monitor,
                sel,
                &self.session,
                &self.scrubber,
                self.color_target,
                palette,
                cx,
            )
        {
            root = root.child(toolbar);
        }

        root
    }
}
