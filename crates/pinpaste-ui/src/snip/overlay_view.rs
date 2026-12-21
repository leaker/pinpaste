use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, CursorStyle, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, Pixels, Point, Render,
    RenderImage, ScrollEvent, Styled, StyledImage, UTF16Selection, Window, canvas, div, img, point,
    px, rgb, rgba, size,
};
use pinpaste_core::annotation::{
    AnnotationHandle, AnnotationStyle, AnnotationTool, MosaicEffect, ShapeFillMode, TextBackground,
    TextEffect, color_distance, contrasting_text_effect_color, estimate_text_line_width,
    rotate_vec2,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::geometry::{LogicalPoint, LogicalRect, MonitorInfo, Vec2};
use pinpaste_core::snip::{
    BgraFrame, ResizeHandle, SnipDragMode, SnipPhase, SnipSession, TextDraft,
    hit_test_resize_handle,
};

use crate::actions::{
    CTX_SNIP_OVERLAY, CTX_SNIP_TEXT_INPUT, CancelSnip, CommitCopy, CommitOcr, CommitPin,
    CommitSave, CommitSaveAs, CopyColor, CopySnipImmediate, DeleteSelectedAnnotation, HistoryNext,
    HistoryPrev, NudgeDown, NudgeDownFast, NudgeLeft, NudgeLeftFast, NudgeRight, NudgeRightFast,
    NudgeUp, NudgeUpFast, RedoAnnotation, SelectFullscreen, SelectToolArrow, SelectToolBlur,
    SelectToolBrush, SelectToolEllipse, SelectToolEraser, SelectToolHighlighter, SelectToolLine,
    SelectToolMosaic, SelectToolRect, SelectToolSelect, SelectToolSpotlight, SelectToolStepNumber,
    SelectToolText, ToggleColorFormat, UndoAnnotation,
};
use crate::color_picker::{ColorPickerState, HexCommit, HexKeyOutcome};
use crate::cursor::{
    annotation_handle_cursor, render_live_tool_reticle, resize_handle_cursor, tool_canvas_cursor,
    tool_reticle_spec,
};
use crate::gpui_compat;
use crate::scrubber::{
    ScrubKeyOutcome, ScrubPointerEnd, ScrubberSpec, ScrubberState, scroll_delta_y,
};
use crate::snip::canvas_layer::{
    LiveRedactionPreview, LiveTextEffectsCache, render_annotation_layers,
};
use crate::snip::magnifier::render_magnifier;
use crate::snip::toolbar::{
    ColorTarget, SnipScrubberId, render_snip_toolbar, resolve_active_color_target,
};
use crate::state::{AppServices, AppStore, SnipCommitMode, SnipCoordinator};
use crate::theme::ThemePalette;
use crate::toast::ToastManager;
use pinpaste_platform::window_ext::CursorReticleSpec;

/// Per-display frozen fullscreen overlay sharing a single `Entity<SnipSession>`.
pub struct SnipOverlayView {
    // The session uses one desktop grid. Each overlay paints in native GPUI points.
    monitor: MonitorInfo,
    viewport: MonitorInfo,
    units_per_point: f32,
    source_frame: Arc<BgraFrame>,
    frozen_image: Option<Arc<RenderImage>>,
    redaction_preview: LiveRedactionPreview,
    text_fx_cache: LiveTextEffectsCache,
    session: Entity<SnipSession>,
    focus_handle: FocusHandle,
    scrubber: ScrubberState<SnipScrubberId>,
    color_picker: ColorPickerState,
    color_target: ColorTarget,
    toolbar_hover_mask: u8,
    last_ime_enabled: bool,
    was_editing_text: bool,
    caret_visible: bool,
    caret_blink_gen: u64,
    ui_hit_test_pending: bool,
    last_ui_hit_test: Instant,
    native_reticle_supported: bool,
    last_native_reticle: Option<CursorReticleSpec>,
    last_rendered_cursor: CursorStyle,
    last_hovered_corner_rotate: Option<ResizeHandle>,
    last_backdrop_state: Option<(SnipPhase, bool)>,
    last_focus_request: Instant,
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
        Self::new_with_image(monitor, frame, frozen_image, session, window, cx)
    }

    pub fn new_with_image(
        monitor: MonitorInfo,
        frame: BgraFrame,
        frozen_image: Option<Arc<RenderImage>>,
        session: Entity<SnipSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        // Always focus this overlay's root focus handle so actions (Esc/Enter/Cmd+C/Cmd+T/WASD)
        // dispatch immediately whenever this monitor's overlay receives key events.
        window.focus(&focus_handle, cx);
        let cfg = cx.global::<AppStore>().config.clone();
        let native_reticle_supported = cx
            .global::<AppServices>()
            .platform
            .window_ext
            .supports_native_reticle_cursor();
        cx.observe(&cfg, |this, _, cx| {
            this.last_backdrop_state = None;
            cx.notify();
        })
        .detach();
        cx.observe(&session, |this, session, cx| {
            let next_state = this.static_backdrop_state(session.read(cx));
            // Skip redundant full-screen repaints on sibling monitors whose entire viewport
            // remains a pure static dimmed backdrop while the user draws on another display.
            if let Some((prev_phase, true)) = this.last_backdrop_state
                && next_state == (prev_phase, true)
                && !this.color_picker.open
                && !this.scrubber.is_typing()
            {
                return;
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active()
                && this.session.read(cx).space_pressed
                && cx.global::<AppStore>().snip.read(cx).focused_display() == Some(this.monitor.id)
            {
                this.session.update(cx, |s, cx| {
                    s.space_pressed = false;
                    cx.notify();
                });
            }
        })
        .detach();
        let viewport = monitor;
        let monitor = session
            .read(cx)
            .displays
            .get(&viewport.id)
            .map(|d| d.monitor.clone())
            .unwrap_or_else(|| viewport.clone());
        let units_per_point = viewport.scale_factor / monitor.scale_factor;
        let mut view = Self {
            monitor,
            viewport,
            units_per_point,
            source_frame: Arc::new(frame),
            frozen_image,
            redaction_preview: LiveRedactionPreview::default(),
            text_fx_cache: LiveTextEffectsCache::default(),
            session,
            focus_handle,
            scrubber: ScrubberState::default(),
            color_picker: ColorPickerState::default(),
            color_target: ColorTarget::Stroke,
            toolbar_hover_mask: 0,
            last_ime_enabled: false,
            was_editing_text: false,
            caret_visible: true,
            caret_blink_gen: 0,
            ui_hit_test_pending: false,
            last_ui_hit_test: Instant::now() - Duration::from_secs(1),
            native_reticle_supported,
            last_native_reticle: None,
            last_rendered_cursor: CursorStyle::Arrow,
            last_hovered_corner_rotate: None,
            last_backdrop_state: None,
            last_focus_request: Instant::now() - Duration::from_secs(1),
        };
        if view
            .monitor
            .logical_bounds
            .contains(view.session.read(cx).cursor_pos)
        {
            view.maybe_probe_control(cx);
        }
        view
    }

    fn static_backdrop_state(&self, s: &SnipSession) -> (SnipPhase, bool) {
        let mon = self.monitor.logical_bounds;
        let active_rect = s.selection.or(s.active_hover_rect);
        let touches_rect = active_rect.is_some_and(|r| {
            let padded =
                LogicalRect::new(r.x - 80.0, r.y - 80.0, r.width + 160.0, r.height + 160.0);
            padded.intersect(mon).is_some()
        });
        let owns_toolbar =
            s.phase == SnipPhase::Editing && s.toolbar_owner_display() == Some(self.monitor.id);
        let owns_badge =
            active_rect.is_some_and(|r| s.badge_owner_display(r) == Some(self.monitor.id));
        let cursor_here = mon.contains(s.cursor_pos);
        let is_pure_static = !touches_rect && !owns_toolbar && !owns_badge && !cursor_here;
        (s.phase, is_pure_static)
    }

    fn sync_ime_state(&mut self, desired: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.last_ime_enabled == desired {
            return;
        }
        self.last_ime_enabled = desired;
        let handle = window.window_handle();
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        gpui_compat::schedule_native_window_op(handle, cx, move |raw| {
            let _ = ext.set_ime_enabled(raw, desired);
        });
    }

    fn desired_reticle_spec(
        &self,
        canvas_cursor: CursorStyle,
        cx: &Context<Self>,
    ) -> Option<CursorReticleSpec> {
        let s = self.session.read(cx);
        if canvas_cursor != CursorStyle::Crosshair
            || self.toolbar_hover_mask != 0
            || self.color_picker.open
            || self.scrubber.is_dragging()
            || s.space_pressed
        {
            return None;
        }
        if s.phase != SnipPhase::Editing || s.is_editing_text() {
            return None;
        }
        if !self.monitor.logical_bounds.contains(s.cursor_pos) {
            return None;
        }
        let actively_drawing = matches!(
            s.drag_mode,
            Some(SnipDragMode::DrawAnnotation | SnipDragMode::EraseAnnotation)
        );
        let sel = s.selection?;
        if !actively_drawing && !sel.contains(s.cursor_pos) {
            return None;
        }
        let tool = s.active_tool?;
        tool_reticle_spec(tool, s.current_style, 1.0)
    }

    fn hovered_corner_rotate_now(&self, cx: &Context<Self>) -> Option<ResizeHandle> {
        let s = self.session.read(cx);
        if s.space_pressed || self.toolbar_hover_mask != 0 {
            return None;
        }
        if s.phase != SnipPhase::Editing || s.drag_mode.is_some() || s.is_editing_text() {
            return None;
        }
        let sel = s.selection?;
        let sid = s.annotations.selected_id?;
        let sel_it = s.annotations.items.iter().find(|i| i.id == sid)?;
        let local = Vec2::new(s.cursor_pos.x - sel.x, s.cursor_pos.y - sel.y);
        match sel_it.hit_test_handle(local, 10.0) {
            Some(AnnotationHandle::CornerRotate(c)) => Some(c),
            _ => None,
        }
    }

    fn sync_native_reticle(
        &mut self,
        desired: Option<CursorReticleSpec>,
        fallback_crosshair: bool,
        force_reapply: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.native_reticle_supported {
            self.last_native_reticle = desired;
            return;
        }
        if desired == self.last_native_reticle && !(force_reapply && desired.is_some()) {
            return;
        }
        self.last_native_reticle = desired;
        let handle = window.window_handle();
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        gpui_compat::schedule_native_window_op(handle, cx, move |raw| {
            let _ = ext.set_custom_reticle_cursor(raw, desired, fallback_crosshair);
        });
    }

    fn reset_caret_blink(&mut self, cx: &mut Context<Self>) {
        self.caret_visible = true;
        self.caret_blink_gen = self.caret_blink_gen.wrapping_add(1);
        let gen_id = self.caret_blink_gen;
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;
                let keep_going = weak
                    .update(cx, |this, cx| {
                        if this.caret_blink_gen != gen_id
                            || !this.session.read(cx).is_editing_text()
                        {
                            return false;
                        }
                        this.caret_visible = !this.caret_visible;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn stop_caret_blink(&mut self) {
        self.caret_blink_gen = self.caret_blink_gen.wrapping_add(1);
        self.caret_visible = true;
    }

    fn active_inspector_tool(&self, cx: &Context<Self>) -> Option<AnnotationTool> {
        let s = self.session.read(cx);
        if s.is_editing_text() {
            return Some(AnnotationTool::Text);
        }
        match s.active_tool {
            Some(AnnotationTool::Select) => s
                .annotations
                .selected_id
                .and_then(|sid| s.annotations.items.iter().find(|i| i.id == sid))
                .map(|it| it.tool_kind()),
            Some(AnnotationTool::Eraser) => None,
            other => other,
        }
    }

    pub fn is_primary_monitor(&self) -> bool {
        self.monitor.is_primary
    }

    pub(crate) fn set_toolbar_row_hover(&mut self, bit: u8, over: bool, cx: &mut Context<Self>) {
        let next = if over {
            self.toolbar_hover_mask | bit
        } else {
            self.toolbar_hover_mask & !bit
        };
        if self.toolbar_hover_mask != next {
            self.toolbar_hover_mask = next;
            cx.notify();
        }
    }

    pub(crate) fn reset_fill_target_if_hidden(&mut self, cx: &mut Context<Self>) {
        if self.color_target == ColorTarget::Fill {
            self.set_color_target(ColorTarget::Stroke, cx);
        }
    }

    fn resolve_canvas_cursor(&self, cx: &Context<Self>) -> CursorStyle {
        if self.scrubber.is_dragging() {
            return CursorStyle::ResizeUpDown;
        }
        if self.color_picker.is_dragging() {
            return CursorStyle::Crosshair;
        }
        let s = self.session.read(cx);
        match s.phase {
            SnipPhase::HoverDetect | SnipPhase::DragSelecting => CursorStyle::Crosshair,
            SnipPhase::Editing => {
                let Some(sel) = s.selection else {
                    return CursorStyle::Crosshair;
                };
                if let Some(dm) = s.drag_mode {
                    return match dm {
                        SnipDragMode::MoveSelection | SnipDragMode::MoveAnnotation => {
                            CursorStyle::ClosedHand
                        }
                        SnipDragMode::ResizeSelection(h) => resize_handle_cursor(h, 0.0),
                        SnipDragMode::TransformAnnotation(handle) => {
                            let rot = s
                                .annotations
                                .selected_id
                                .and_then(|sid| s.annotations.items.iter().find(|i| i.id == sid))
                                .map(|it| it.rotation_rad)
                                .unwrap_or(0.0);
                            annotation_handle_cursor(handle, rot, true)
                        }
                        SnipDragMode::DrawAnnotation => s
                            .active_tool
                            .map(tool_canvas_cursor)
                            .unwrap_or(CursorStyle::Crosshair),
                        SnipDragMode::NewSelection | SnipDragMode::EraseAnnotation => {
                            CursorStyle::Crosshair
                        }
                    };
                }

                let cursor = s.cursor_pos;
                if s.space_pressed && !s.is_editing_text() {
                    return CursorStyle::OpenHand;
                }
                match s.active_tool {
                    None => {
                        if let Some(h) = hit_test_resize_handle(sel, cursor, 8.0) {
                            resize_handle_cursor(h, 0.0)
                        } else if sel.contains(cursor) {
                            CursorStyle::OpenHand
                        } else {
                            CursorStyle::Crosshair
                        }
                    }
                    Some(tool) => {
                        if tool == AnnotationTool::Select && s.is_editing_text() {
                            return CursorStyle::IBeam;
                        }
                        if !s.is_editing_text() && tool != AnnotationTool::Eraser {
                            let local = Vec2::new(cursor.x - sel.x, cursor.y - sel.y);
                            if let Some(sid) = s.annotations.selected_id
                                && let Some(item) = s.annotations.items.iter().find(|i| i.id == sid)
                            {
                                if let Some(handle) = item.hit_test_handle(local, 10.0) {
                                    return annotation_handle_cursor(
                                        handle,
                                        item.rotation_rad,
                                        false,
                                    );
                                }
                                if item.hit_test(local, 10.0) {
                                    return CursorStyle::OpenHand;
                                }
                            }
                        }
                        // Always-active 8 selection border/corner resize handles (Photoshop Crop!).
                        if let Some(h) = hit_test_resize_handle(sel, cursor, 8.0) {
                            return resize_handle_cursor(h, 0.0);
                        }
                        if !s.is_editing_text() && tool == AnnotationTool::Select {
                            let local = Vec2::new(cursor.x - sel.x, cursor.y - sel.y);
                            if s.hit_test_visual_topmost(local, 10.0).is_some() {
                                return CursorStyle::OpenHand;
                            }
                            if sel.contains(cursor) {
                                return CursorStyle::OpenHand;
                            }
                        }
                        tool_canvas_cursor(tool)
                    }
                }
            }
            SnipPhase::Committing => CursorStyle::Arrow,
        }
    }

    fn resolved_color_target(&self, tool: AnnotationTool, cx: &Context<Self>) -> ColorTarget {
        let s = self.session.read(cx);
        let st = if s.active_tool == Some(AnnotationTool::Select) && !s.is_editing_text() {
            s.annotations
                .selected_id
                .and_then(|sid| s.annotations.items.iter().find(|i| i.id == sid))
                .map(|it| it.style)
                .unwrap_or(s.current_style)
        } else {
            s.current_style
        };
        resolve_active_color_target(self.color_target, tool, &st)
    }

    pub(crate) fn set_color_target(&mut self, target: ColorTarget, cx: &mut Context<Self>) {
        // Commit any active HEX typing on the PREVIOUS target before switching channels!
        self.commit_pending_inputs(cx);
        self.color_target = target;
        if self.color_picker.open {
            let s = self.session.read(cx);
            let st = if s.active_tool == Some(AnnotationTool::Select) && !s.is_editing_text() {
                s.annotations
                    .selected_id
                    .and_then(|sid| s.annotations.items.iter().find(|i| i.id == sid))
                    .map(|it| it.style)
                    .unwrap_or(s.current_style)
            } else {
                s.current_style
            };
            let c = match target {
                ColorTarget::Stroke => st.color,
                ColorTarget::Fill => st.fill_color,
                ColorTarget::Outline => st.outline_color,
            };
            self.color_picker.sync_external_color(c);
        }
        cx.notify();
    }

    /// Apply a chosen color to `Stroke`, `Fill`, or `Outline` (used by both preset swatches and the
    /// interactive HSV Color Picker): auto-enables `TextBackground::Filled` / `ShapeFillMode::StrokeAndFill`
    /// when editing Fill on a hollow item, and prevents hard-outline same-color blobs.
    pub(crate) fn apply_color_for_target(
        &mut self,
        tool: AnnotationTool,
        target: ColorTarget,
        color: Rgba8,
        persist: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some((id, val)) = self.scrubber.commit_typing() {
            self.apply_scrubber_value(id, val, true, cx);
        }
        self.session.update(cx, |s, cx| {
            s.update_active_style(move |st| match target {
                ColorTarget::Stroke => {
                    let prev = st.color;
                    st.color = color;
                    let has_hard_outline = (st.outline_width > 0.5
                        || matches!(st.text_effect, TextEffect::Outline | TextEffect::Emboss3d))
                        && st.text_effect != TextEffect::Glow;
                    if has_hard_outline && color_distance(st.color, st.outline_color) < 90 {
                        if color_distance(st.color, prev) >= 90 {
                            st.outline_color = prev;
                        } else {
                            st.outline_color = contrasting_text_effect_color(
                                st.color,
                                TextEffect::Outline,
                                st.outline_color,
                            );
                        }
                    }
                }
                ColorTarget::Fill => {
                    let prev_fill = st.fill_color;
                    st.fill_color = color;
                    if tool == AnnotationTool::Text && st.text_bg == TextBackground::None {
                        st.text_bg = TextBackground::Filled;
                    } else if matches!(tool, AnnotationTool::Rect | AnnotationTool::Ellipse)
                        && !st.has_fill()
                    {
                        st.set_fill_mode(ShapeFillMode::StrokeAndFill);
                    }
                    if matches!(tool, AnnotationTool::Rect | AnnotationTool::Ellipse)
                        && !st.has_stroke()
                        && st.outline_width > 0.5
                        && color_distance(st.fill_color, st.outline_color) < 90
                    {
                        if color_distance(st.fill_color, prev_fill) >= 90 {
                            st.outline_color = prev_fill;
                        } else {
                            st.outline_color = contrasting_text_effect_color(
                                st.fill_color,
                                TextEffect::Outline,
                                st.outline_color,
                            );
                        }
                    }
                }
                ColorTarget::Outline => {
                    let prev = st.outline_color;
                    st.outline_color = color;
                    if st.outline_width < 0.5 && st.text_effect == TextEffect::None {
                        st.outline_width = if tool == AnnotationTool::Text {
                            st.text_effect = TextEffect::Outline;
                            3.0
                        } else {
                            2.0
                        };
                    }
                    if (tool == AnnotationTool::Text || st.has_stroke())
                        && st.text_effect != TextEffect::Glow
                        && color_distance(st.color, st.outline_color) < 90
                    {
                        if color_distance(st.outline_color, prev) >= 90 {
                            st.color = prev;
                        } else {
                            st.color = contrasting_text_effect_color(
                                st.outline_color,
                                TextEffect::Outline,
                                st.color,
                            );
                        }
                    } else if matches!(tool, AnnotationTool::Rect | AnnotationTool::Ellipse)
                        && !st.has_stroke()
                        && color_distance(st.fill_color, st.outline_color) < 90
                    {
                        if color_distance(st.outline_color, prev) >= 90 {
                            st.fill_color = prev;
                        } else {
                            st.fill_color = contrasting_text_effect_color(
                                st.outline_color,
                                TextEffect::Outline,
                                st.fill_color,
                            );
                        }
                    }
                }
            });
            cx.notify();
        });
        if self.color_picker.open {
            self.color_picker.sync_external_color(color);
        }
        if self.session.read(cx).is_editing_text() {
            self.reset_caret_blink(cx);
        }
        if persist {
            SnipCoordinator::persist_tool_styles(&self.session, cx);
        }
    }

    /// Programmatically toggle the HSV color picker popover (used by toolbar & visual audit).
    pub fn open_color_picker_for_target(&mut self, target: ColorTarget, cx: &mut Context<Self>) {
        self.color_target = target;
        let st = self.session.read(cx).current_style;
        let active_color = match target {
            ColorTarget::Stroke => st.color,
            ColorTarget::Fill => st.fill_color,
            ColorTarget::Outline => st.outline_color,
        };
        self.color_picker.open_with(active_color);
        cx.notify();
    }

    /// Apply a color programmatically through the exact same path as clicking a toolbar swatch.
    pub fn apply_toolbar_color(
        &mut self,
        tool: AnnotationTool,
        target: ColorTarget,
        color: Rgba8,
        cx: &mut Context<Self>,
    ) {
        self.commit_pending_inputs(cx);
        self.color_target = target;
        self.apply_color_for_target(tool, target, color, true, cx);
    }

    pub(crate) fn toggle_color_picker(&mut self, active_color: Rgba8, cx: &mut Context<Self>) {
        self.commit_pending_inputs(cx);
        self.color_picker.toggle(active_color);
        cx.notify();
    }

    pub(crate) fn close_color_picker(&mut self, cx: &mut Context<Self>) {
        self.commit_pending_inputs(cx);
        self.color_picker.close();
        cx.notify();
    }

    pub(crate) fn begin_color_picker_sv(
        &mut self,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_focused(window, cx);
        self.commit_pending_inputs(cx);
        if let Some(color) = self.color_picker.begin_sv_drag(pos)
            && let Some(tool) = self.active_inspector_tool(cx)
        {
            let target = self.resolved_color_target(tool, cx);
            self.session.update(cx, |s, _| {
                s.style_coalesce_active = false;
            });
            self.apply_color_for_target(tool, target, color, false, cx);
            self.session.update(cx, |s, _| {
                s.style_coalesce_active = true;
            });
        }
        cx.notify();
    }

    pub(crate) fn begin_color_picker_hue(
        &mut self,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_focused(window, cx);
        self.commit_pending_inputs(cx);
        if let Some(color) = self.color_picker.begin_hue_drag(pos)
            && let Some(tool) = self.active_inspector_tool(cx)
        {
            let target = self.resolved_color_target(tool, cx);
            self.session.update(cx, |s, _| {
                s.style_coalesce_active = false;
            });
            self.apply_color_for_target(tool, target, color, false, cx);
            self.session.update(cx, |s, _| {
                s.style_coalesce_active = true;
            });
        }
        cx.notify();
    }

    pub(crate) fn finish_color_picker_drag_if_active(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(color) = self.color_picker.finish_drag() else {
            return false;
        };
        if let Some(tool) = self.active_inspector_tool(cx) {
            let target = self.resolved_color_target(tool, cx);
            self.session.update(cx, |s, _| {
                s.record_custom_color(tool, color);
            });
            self.apply_color_for_target(tool, target, color, true, cx);
        }
        self.session.update(cx, |s, _| {
            s.style_coalesce_active = false;
        });
        cx.notify();
        true
    }

    pub(crate) fn begin_color_picker_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_focused(window, cx);
        self.session.update(cx, |s, _| {
            if let Some(ref mut td) = s.text_draft {
                td.commit_marked();
            }
        });
        self.color_picker.begin_hex_typing();
        cx.notify();
    }

    pub(crate) fn pick_saved_custom_color(&mut self, color: Rgba8, cx: &mut Context<Self>) {
        self.commit_pending_inputs(cx);
        self.color_picker.sync_external_color(color);
        if let Some(tool) = self.active_inspector_tool(cx) {
            let target = self.resolved_color_target(tool, cx);
            // Apply color without reordering the MRU swatch row under the user's cursor!
            self.apply_color_for_target(tool, target, color, true, cx);
        }
        cx.notify();
    }

    /// Commit any active scrubber numeric typing or color-picker hex typing without side effects.
    /// Returns `true` if an active text/number input was committed and dismissed.
    pub(crate) fn commit_pending_inputs(&mut self, cx: &mut Context<Self>) -> bool {
        let mut committed = false;
        if let Some((id, val)) = self.scrubber.commit_typing() {
            self.apply_scrubber_value(id, val, true, cx);
            committed = true;
        }
        match self.color_picker.commit_hex_typing() {
            HexCommit::Unchanged => {}
            HexCommit::Committed(hex_col) => {
                if let Some(tool) = self.active_inspector_tool(cx) {
                    let target = self.resolved_color_target(tool, cx);
                    self.session.update(cx, |s, _| {
                        s.record_custom_color(tool, hex_col);
                    });
                    self.apply_color_for_target(tool, target, hex_col, true, cx);
                }
                committed = true;
            }
            HexCommit::Reverted(orig_col) => {
                if let Some(tool) = self.active_inspector_tool(cx) {
                    let target = self.resolved_color_target(tool, cx);
                    self.apply_color_for_target(tool, target, orig_col, false, cx);
                }
                committed = true;
            }
        }
        committed
    }

    /// Finish any active color-picker drag, numeric scrubber drag/click, or canvas drag cleanly
    /// regardless of whether the pointer was released over the canvas, toolbar, or popover.
    pub(crate) fn finish_all_pointer_drags(
        &mut self,
        event: &MouseUpEvent,
        cx: &mut Context<Self>,
    ) {
        if self.finish_color_picker_drag_if_active(cx) {
            return;
        }
        if self.finish_scrubber_if_active(cx) {
            return;
        }
        if self.session.read(cx).drag_mode.is_some() || self.session.read(cx).drag_anchor.is_some()
        {
            let end = self.to_global_point(event.position);
            let ready_for_quick_copy = self.session.update(cx, |session, cx| {
                session.finish_drag_at(end, event.modifiers.shift, event.modifiers.alt);
                cx.notify();
                session.phase == SnipPhase::Editing && session.selection.is_some()
            });
            if ready_for_quick_copy {
                let coord = cx.global::<AppStore>().snip.clone();
                if coord.update(cx, |c, _| c.take_auto_copy_next_selection()) {
                    self.commit_snip_mode(SnipCommitMode::CopyToClipboard, cx);
                }
            }
        }
    }

    pub(crate) fn undo_annotation(&mut self, cx: &mut Context<Self>) {
        self.scrubber.cancel_all();
        self.color_picker.close();
        let mut stopped_text = false;
        self.session.update(cx, |s, cx| {
            s.style_coalesce_active = false;
            if s.is_editing_text() {
                s.cancel_text_draft();
                stopped_text = true;
                cx.notify();
                return;
            }
            if s.undo_last_polyline_vertex() {
                cx.notify();
                return;
            }
            if s.undo_committed_annotation() {
                cx.notify();
            }
        });
        if stopped_text {
            self.stop_caret_blink();
        }
    }

    pub(crate) fn redo_annotation(&mut self, cx: &mut Context<Self>) {
        self.scrubber.cancel_all();
        self.color_picker.close();
        self.session.update(cx, |s, cx| {
            s.style_coalesce_active = false;
            if s.redo_committed_annotation() {
                cx.notify();
            }
        });
    }

    pub(crate) fn delete_selected_annotation(&mut self, cx: &mut Context<Self>) {
        self.scrubber.cancel_all();
        self.color_picker.close();
        let mut stopped_text = false;
        self.session.update(cx, |s, cx| {
            let was_editing = s.is_editing_text();
            if s.undo_last_polyline_vertex() || s.delete_selected_annotation() {
                if was_editing && !s.is_editing_text() {
                    stopped_text = true;
                }
                cx.notify();
            }
        });
        if stopped_text {
            self.stop_caret_blink();
        }
    }

    pub fn finish_active_polyline(&mut self, cx: &mut Context<Self>) {
        self.commit_pending_inputs(cx);
        self.session.update(cx, |s, cx| {
            if s.polyline_building {
                s.commit_polyline_draft();
                cx.notify();
            }
        });
    }

    pub(crate) fn commit_snip_mode(&mut self, mode: SnipCommitMode, cx: &mut Context<Self>) {
        self.commit_pending_inputs(cx);
        self.color_picker.close();
        let coord = cx.global::<AppStore>().snip.clone();
        SnipCoordinator::commit_snip(coord, mode, cx);
    }

    fn nudge_active(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        self.session.update(cx, |s, cx| {
            let scale = s
                .selection
                .map_or(1.0, |rect| s.effective_scale_for_rect(rect));
            let (dx, dy) = (dx / scale, dy / scale);
            if !s.nudge_selected_annotation(dx, dy) {
                s.nudge_selection(dx, dy);
            }
            cx.notify();
        });
    }

    pub(crate) fn update_style_and_persist(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut AnnotationStyle),
    ) {
        self.commit_pending_inputs(cx);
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
                        let prev_w = st.outline_width;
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
                        } else if prev_w <= 0.5 && w >= 0.5 {
                            let ref_color = if st.has_stroke() {
                                st.color
                            } else {
                                st.effective_fill_color()
                            };
                            if color_distance(ref_color, st.outline_color) < 90 {
                                st.outline_color = contrasting_text_effect_color(
                                    ref_color,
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
                    let selected_is_step = s
                        .annotations
                        .selected_id
                        .and_then(|sid| s.annotations.items.iter().find(|i| i.id == sid))
                        .is_some_and(|i| i.tool_kind() == AnnotationTool::StepNumber);
                    if selected_is_step {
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
        self.session.update(cx, |s, _| {
            s.style_coalesce_active = false;
            if let Some(ref mut td) = s.text_draft {
                td.commit_marked();
            }
        });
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
                self.session.update(cx, |s, _| {
                    s.style_coalesce_active = false;
                });
                cx.notify();
                true
            }
            ScrubPointerEnd::FinishedDrag(id) => {
                self.session.update(cx, |s, _| {
                    s.style_coalesce_active = false;
                });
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
            self.monitor.logical_bounds.x + f32::from(pos.x) * self.units_per_point,
            self.monitor.logical_bounds.y + f32::from(pos.y) * self.units_per_point,
        )
    }

    /// Hand off keyboard focus smoothly when the cursor enters this monitor's overlay,
    /// scheduling the AppKit `makeKeyAndOrderFront` outside any GPUI `App` borrow.
    fn ensure_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let coord = cx.global::<AppStore>().snip.clone();
        let already_focused_here = coord.read(cx).focused_display() == Some(self.monitor.id);
        if already_focused_here
            && (window.is_window_active()
                || self.last_focus_request.elapsed() < Duration::from_millis(120))
        {
            return;
        }
        self.last_focus_request = Instant::now();
        coord.update(cx, |c, _| c.set_focused_display(self.monitor.id));
        window.focus(&self.focus_handle, cx);

        if !window.is_window_active() {
            let handle = window.window_handle();
            let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
            gpui_compat::schedule_native_window_op(handle, cx, move |raw| {
                let _ = ext.focus_window(raw);
            });
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Clicking outside an active numeric scrubber pill or hex input ONLY commits & blurs
        // that input — NEVER fall through to canvas drag/deselect!
        if self.commit_pending_inputs(cx) {
            if self.color_picker.open {
                self.color_picker.close();
            }
            cx.notify();
            return;
        }
        if self.color_picker.open {
            self.color_picker.close();
            cx.notify();
            return;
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
                let cursor = self.to_global_point(event.position);
                self.session.update(cx, |s, cx| {
                    s.cursor_pos = cursor;
                    s.clear_selection();
                    cx.notify();
                });
                self.maybe_probe_control(cx);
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
        // Select or Text mode, or (when no tool active) copies & exits.
        if event.click_count >= 2 && event.button == MouseButton::Left {
            let (is_poly, can_reedit_text, should_commit) = {
                let s = self.session.read(cx);
                (
                    s.polyline_building,
                    s.phase == SnipPhase::Editing
                        && matches!(
                            s.active_tool,
                            Some(AnnotationTool::Select | AnnotationTool::Text)
                        ),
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
            if can_reedit_text {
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
        let space_pan = self.session.read(cx).space_pressed;
        self.session.update(cx, |session, cx| {
            session.begin_drag_with_modifiers(global, space_pan, event.modifiers.shift);
            cx.notify();
        });
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !event.dragging()
            && (self.session.read(cx).drag_anchor.is_some()
                || self.color_picker.is_dragging()
                || self.scrubber.is_dragging())
        {
            return;
        }
        if self.color_picker.is_dragging() {
            if let Some(color) = self.color_picker.update_drag(event.position)
                && let Some(tool) = self.active_inspector_tool(cx)
            {
                let target = self.resolved_color_target(tool, cx);
                self.apply_color_for_target(tool, target, color, false, cx);
            }
            cx.notify();
            return;
        }
        if self.scrubber.is_dragging() {
            if let Some((id, val)) = self.scrubber.update_pointer(
                f32::from(event.position.x),
                f32::from(event.position.y),
                event.modifiers.shift,
            ) {
                self.apply_scrubber_value(id, val, false, cx);
                self.session.update(cx, |s, _| {
                    s.style_coalesce_active = true;
                });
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
        let (editing_idle_hover, hover_detect_local_only) =
            self.session.update(cx, |session, cx| {
                let prev_cursor = session.cursor_pos;
                let crossed_monitor = !self.monitor.logical_bounds.contains(prev_cursor)
                    && self.monitor.logical_bounds.contains(global);
                if session.drag_anchor.is_some() {
                    if session.update_drag_with_modifiers_changed(global, shift, alt) {
                        cx.notify();
                    }
                    (false, false)
                } else if session.phase == SnipPhase::Editing && !session.polyline_building {
                    // Idle pointer glide in Editing mode: notify sibling displays ONLY when crossing
                    // monitor boundaries so the previous display clears its custom reticle cursor rect!
                    session.update_hover_with_modifiers(global, shift);
                    if crossed_monitor {
                        cx.notify();
                        (false, false)
                    } else {
                        (true, false)
                    }
                } else {
                    let prev_hover_rect = session.active_hover_rect;
                    session.update_hover_with_modifiers(global, shift);
                    should_probe_ui_element = session.phase == SnipPhase::HoverDetect;
                    let stayed_on_this_monitor = !crossed_monitor
                        && self.monitor.logical_bounds.contains(prev_cursor)
                        && self.monitor.logical_bounds.contains(global);
                    if session.phase == SnipPhase::HoverDetect
                        && session.active_hover_rect == prev_hover_rect
                        && stayed_on_this_monitor
                    {
                        // Magnifier moved within THIS display only; avoid stalling sibling displays.
                        (false, true)
                    } else {
                        cx.notify();
                        (false, false)
                    }
                }
            });

        if hover_detect_local_only {
            cx.notify();
        } else if editing_idle_hover {
            let next_cursor = self.resolve_canvas_cursor(cx);
            let next_corner = self.hovered_corner_rotate_now(cx);
            let next_reticle = self.desired_reticle_spec(next_cursor, cx);
            let needs_software_reticle_frame = !self.native_reticle_supported
                && (next_reticle.is_some() || self.last_native_reticle.is_some());
            if next_cursor != self.last_rendered_cursor
                || next_corner != self.last_hovered_corner_rotate
                || needs_software_reticle_frame
            {
                // Repaint ONLY this monitor (never sibling displays) when cursor/affordance changes.
                cx.notify();
            } else if self.native_reticle_supported && next_reticle != self.last_native_reticle {
                self.sync_native_reticle(
                    next_reticle,
                    next_cursor == CursorStyle::Crosshair,
                    false,
                    window,
                    cx,
                );
            }
        }

        if should_probe_ui_element {
            self.maybe_probe_control(cx);
        }
    }

    fn maybe_probe_control(&mut self, cx: &mut Context<Self>) {
        if cfg!(all(target_os = "macos", not(feature = "mas")))
            && !self.ui_hit_test_pending
            && cx
                .global::<AppStore>()
                .config
                .read(cx)
                .config
                .snip
                .auto_detect_ui_elements
        {
            self.schedule_ui_hit_test(cx);
        }
    }

    // Keep one AX query in flight per overlay. Read the latest position after the
    // throttle delay so the final mouse move is processed even if input stops.
    fn schedule_ui_hit_test(&mut self, cx: &mut Context<Self>) {
        self.ui_hit_test_pending = true;
        let delay = Duration::from_millis(50).saturating_sub(self.last_ui_hit_test.elapsed());
        cx.spawn(async move |weak, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let Ok(Some((pos, parent, inspector))) = weak.update(cx, |this, cx| {
                let session = this.session.read(cx);
                let pos = session.cursor_pos;
                let parent = session.topmost_window_at(pos);
                if session.phase != SnipPhase::HoverDetect
                    || !this.monitor.logical_bounds.contains(pos)
                    || parent.is_some_and(|(pid, _)| pid == std::process::id())
                {
                    this.ui_hit_test_pending = false;
                    return None;
                }
                this.last_ui_hit_test = Instant::now();
                Some((
                    pos,
                    parent,
                    Arc::clone(&cx.global::<AppServices>().platform.inspector),
                ))
            }) else {
                return;
            };
            let hit = cx
                .background_executor()
                .spawn(async move {
                    inspector.hit_test_ui_element(
                        pos,
                        parent.map(|(pid, _)| pid),
                        std::process::id(),
                    )
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.ui_hit_test_pending = false;
                let session = this.session.read(cx);
                if session.phase != SnipPhase::HoverDetect
                    || !this.monitor.logical_bounds.contains(session.cursor_pos)
                {
                    return;
                }
                let moved = session.cursor_pos != pos;
                let control = hit
                    .and_then(|el| match parent {
                        Some((_, win)) => el.bounds_logical.intersect(win),
                        None => Some(el.bounds_logical),
                    })
                    .filter(|rect| rect.width >= 12. && rect.height >= 12. && rect.contains(pos));
                this.session.update(cx, |s, cx| {
                    let previous = s.active_hover_rect;
                    s.apply_control_probe(pos, control);
                    if previous != s.active_hover_rect {
                        cx.notify();
                    }
                });
                if moved {
                    this.schedule_ui_hit_test(cx);
                }
            });
        })
        .detach();
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.finish_all_pointer_drags(event, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.color_picker.is_hex_typing() {
            let clip = Arc::clone(&cx.global::<AppServices>().platform.clipboard);
            let outcome = self.color_picker.handle_hex_key(
                event.keystroke.key.as_str(),
                event.keystroke.key_char.as_deref(),
                event.keystroke.modifiers,
                || clip.read_text().ok().flatten(),
                |txt| {
                    let _ = clip.write_text(txt);
                },
            );
            match outcome {
                HexKeyOutcome::LiveUpdate(c) => {
                    if let Some(tool) = self.active_inspector_tool(cx) {
                        let target = self.resolved_color_target(tool, cx);
                        self.apply_color_for_target(tool, target, c, false, cx);
                    }
                }
                HexKeyOutcome::Committed(c) => {
                    if let Some(tool) = self.active_inspector_tool(cx) {
                        let target = self.resolved_color_target(tool, cx);
                        self.session.update(cx, |s, _| {
                            s.record_custom_color(tool, c);
                        });
                        self.apply_color_for_target(tool, target, c, true, cx);
                    }
                }
                HexKeyOutcome::Cancelled(orig) => {
                    if let Some(tool) = self.active_inspector_tool(cx) {
                        let target = self.resolved_color_target(tool, cx);
                        self.apply_color_for_target(tool, target, orig, false, cx);
                    }
                }
                HexKeyOutcome::Editing => cx.notify(),
                HexKeyOutcome::Ignored => {}
            }
            cx.stop_propagation();
            return;
        }

        if self.scrubber.is_typing() {
            let clip = Arc::clone(&cx.global::<AppServices>().platform.clipboard);
            let outcome = self.scrubber.handle_key_down(
                event.keystroke.key.as_str(),
                event.keystroke.key_char.as_deref(),
                event.keystroke.modifiers,
                || clip.read_text().ok().flatten(),
                |txt| {
                    let _ = clip.write_text(txt);
                },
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
            cx.stop_propagation();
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
            // Plain Enter finishes an active multi-vertex Polyline instead of committing the snip.
            if event.keystroke.key.as_str() == "enter"
                && !event.keystroke.modifiers.platform
                && !event.keystroke.modifiers.control
                && self.session.read(cx).polyline_building
            {
                self.session.update(cx, |s, cx| {
                    s.commit_polyline_draft();
                    cx.notify();
                });
                cx.stop_propagation();
                return;
            }
            // Photoshop Spacebar Hand Tool: hold Space to pan/move the screenshot selection anytime.
            if event.keystroke.key.as_str() == "space"
                && !event.keystroke.modifiers.platform
                && !event.keystroke.modifiers.control
            {
                if !self.session.read(cx).space_pressed {
                    self.session.update(cx, |s, cx| {
                        s.space_pressed = true;
                        cx.notify();
                    });
                }
                cx.stop_propagation();
                return;
            }
            // Block unbound keys from falling through into OS IME (`NSTextInputContext::handleEvent:`).
            if !event.keystroke.modifiers.platform && !event.keystroke.modifiers.control {
                cx.stop_propagation();
            }
            return;
        }

        let key_owned = event.keystroke.key.to_ascii_lowercase();
        let key = key_owned.as_str();
        let mods = event.keystroke.modifiers;
        let is_macos = cfg!(target_os = "macos");
        let cmd_mod = if is_macos {
            mods.platform
        } else {
            mods.control
        };
        let word_mod = if is_macos { mods.alt } else { mods.control };

        if key == "escape" {
            self.session.update(cx, |s, cx| {
                s.cancel_text_draft();
                cx.notify();
            });
            self.stop_caret_blink();
            cx.stop_propagation();
            return;
        }

        if has_marked {
            return;
        }

        // VSCode-standard inline text editing: cursor navigation, Shift-selection, word/line jumps,
        // word/line deletions, and Cmd/Ctrl+A/C/X/V clipboard actions.
        let mut handled = true;
        match key {
            "enter" => {
                if mods.shift {
                    self.session.update(cx, |s, cx| {
                        if let Some(ref mut td) = s.text_draft {
                            td.insert_str("\n");
                            cx.notify();
                        }
                    });
                } else {
                    self.session.update(cx, |s, cx| {
                        s.commit_text_draft();
                        cx.notify();
                    });
                    self.stop_caret_blink();
                    cx.stop_propagation();
                    return;
                }
            }
            "left" => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        if is_macos && mods.platform {
                            td.move_line_start(mods.shift);
                        } else if word_mod {
                            td.move_word_left(mods.shift);
                        } else {
                            td.move_left(mods.shift);
                        }
                        cx.notify();
                    }
                });
            }
            "right" => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        if is_macos && mods.platform {
                            td.move_line_end(mods.shift);
                        } else if word_mod {
                            td.move_word_right(mods.shift);
                        } else {
                            td.move_right(mods.shift);
                        }
                        cx.notify();
                    }
                });
            }
            "up" => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        if is_macos && mods.platform {
                            td.move_doc_start(mods.shift);
                        } else {
                            td.move_up(mods.shift);
                        }
                        cx.notify();
                    }
                });
            }
            "down" => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        if is_macos && mods.platform {
                            td.move_doc_end(mods.shift);
                        } else {
                            td.move_down(mods.shift);
                        }
                        cx.notify();
                    }
                });
            }
            "home" => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        if cmd_mod {
                            td.move_doc_start(mods.shift);
                        } else {
                            td.move_line_start(mods.shift);
                        }
                        cx.notify();
                    }
                });
            }
            "end" => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        if cmd_mod {
                            td.move_doc_end(mods.shift);
                        } else {
                            td.move_line_end(mods.shift);
                        }
                        cx.notify();
                    }
                });
            }
            "backspace" => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        if is_macos && mods.platform {
                            td.delete_to_line_start();
                        } else if word_mod {
                            td.delete_word_backward();
                        } else {
                            td.backspace();
                        }
                        cx.notify();
                    }
                });
            }
            "delete" => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        if is_macos && mods.platform {
                            td.delete_to_line_end();
                        } else if word_mod {
                            td.delete_word_forward();
                        } else {
                            td.delete_forward();
                        }
                        cx.notify();
                    }
                });
            }
            "z" if cmd_mod && !mods.shift => {
                let mut exited = false;
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft
                        && !td.content.is_empty()
                        && td.editing_item.is_none()
                    {
                        td.content.clear();
                        td.cursor = 0;
                        td.selection_anchor = None;
                    } else {
                        s.cancel_text_draft();
                        exited = true;
                    }
                    cx.notify();
                });
                if exited {
                    self.stop_caret_blink();
                }
            }
            "a" if cmd_mod => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        td.select_all();
                        cx.notify();
                    }
                });
            }
            "c" if cmd_mod => {
                let to_copy = self
                    .session
                    .read(cx)
                    .text_draft
                    .as_ref()
                    .and_then(|td| td.selected_text().map(str::to_string));
                if let Some(txt) = to_copy {
                    let clip = Arc::clone(&cx.global::<AppServices>().platform.clipboard);
                    let _ = clip.write_text(&txt);
                }
            }
            "x" if cmd_mod => {
                let cut = self.session.update(cx, |s, cx| {
                    let td = s.text_draft.as_mut()?;
                    let txt = td.selected_text().map(str::to_string)?;
                    td.delete_selection();
                    cx.notify();
                    Some(txt)
                });
                if let Some(txt) = cut {
                    let clip = Arc::clone(&cx.global::<AppServices>().platform.clipboard);
                    let _ = clip.write_text(&txt);
                }
            }
            "v" if cmd_mod => {
                let clip = Arc::clone(&cx.global::<AppServices>().platform.clipboard);
                if let Ok(Some(raw)) = clip.read_text() {
                    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
                    self.session.update(cx, |s, cx| {
                        if let Some(ref mut td) = s.text_draft {
                            td.insert_str(&normalized);
                            cx.notify();
                        }
                    });
                }
            }
            "k" if is_macos && mods.control => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        td.delete_to_line_end();
                        cx.notify();
                    }
                });
            }
            "a" if is_macos && mods.control => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        td.move_line_start(mods.shift);
                        cx.notify();
                    }
                });
            }
            "e" if is_macos && mods.control => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        td.move_line_end(mods.shift);
                        cx.notify();
                    }
                });
            }
            "b" if is_macos && mods.control => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        td.move_left(mods.shift);
                        cx.notify();
                    }
                });
            }
            "f" if is_macos && mods.control => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        td.move_right(mods.shift);
                        cx.notify();
                    }
                });
            }
            "h" if is_macos && mods.control => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        td.backspace();
                        cx.notify();
                    }
                });
            }
            "d" if is_macos && mods.control => {
                self.session.update(cx, |s, cx| {
                    if let Some(ref mut td) = s.text_draft {
                        td.delete_forward();
                        cx.notify();
                    }
                });
            }
            _ => {
                handled = false;
            }
        }

        if handled {
            self.reset_caret_blink(cx);
            cx.stop_propagation();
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

    fn on_key_up(&mut self, event: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key.as_str() == "space" && self.session.read(cx).space_pressed {
            self.session.update(cx, |s, cx| {
                s.space_pressed = false;
                cx.notify();
            });
        }
    }

    pub(crate) fn select_tool(&mut self, tool: AnnotationTool, cx: &mut Context<Self>) {
        self.commit_pending_inputs(cx);
        self.scrubber.cancel_all();
        self.color_picker.close();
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
        self.session.read(cx).is_editing_text()
            && !self.scrubber.is_typing()
            && !self.color_picker.is_hex_typing()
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
        let (full, _, _, _) = td.display_snapshot();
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
        let (full, caret_byte, _, sel_range) = td.display_snapshot();
        if let Some((sb, eb)) = sel_range {
            let su = TextDraft::utf8_to_utf16(&full, sb);
            let eu = TextDraft::utf8_to_utf16(&full, eb);
            let reversed = td.normalized_cursor() < td.selection_anchor.unwrap_or(0);
            Some(UTF16Selection {
                range: su..eu,
                reversed,
            })
        } else {
            let cu = TextDraft::utf8_to_utf16(&full, caret_byte);
            Some(UTF16Selection {
                range: cu..cu,
                reversed: false,
            })
        }
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let s = self.session.read(cx);
        let td = s.text_draft.as_ref()?;
        let (full, _, marked_range, _) = td.display_snapshot();
        let (ms, me) = marked_range?;
        let su = TextDraft::utf8_to_utf16(&full, ms);
        let eu = TextDraft::utf8_to_utf16(&full, me);
        Some(su..eu)
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |s, cx| {
            if let Some(ref mut td) = s.text_draft {
                td.commit_marked();
                cx.notify();
            }
        });
        self.reset_caret_blink(cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scrubber.is_typing() || self.color_picker.is_hex_typing() {
            return;
        }
        let text = text.to_string();
        let r_tuple = range.map(|r| (r.start, r.end));
        self.session.update(cx, |s, cx| {
            if let Some(ref mut td) = s.text_draft {
                td.replace_utf16_range(r_tuple, &text);
                cx.notify();
            }
        });
        self.reset_caret_blink(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scrubber.is_typing() || self.color_picker.is_hex_typing() {
            return;
        }
        let r_tuple = range.map(|r| (r.start, r.end));
        let marked = new_text.to_string();
        self.session.update(cx, |s, cx| {
            if let Some(ref mut td) = s.text_draft {
                td.replace_and_mark_utf16_range(r_tuple, &marked);
                cx.notify();
            }
        });
        self.reset_caret_blink(cx);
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
        let (full, caret_byte, _, _) = td.display_snapshot();
        let (line_idx, col_byte) = TextDraft::line_col_in_text(&full, caret_byte);
        let line_str = full.split('\n').nth(line_idx).unwrap_or("");
        let prefix = line_str.get(..col_byte.min(line_str.len())).unwrap_or("");
        let fs = s.current_style.font_size.max(10.0);
        let line_h = fs * 1.35;
        let (pad_x, pad_y) = match s.current_style.text_bg {
            TextBackground::Filled => ((fs * 0.45).max(7.0), (fs * 0.22).max(4.0)),
            TextBackground::Bordered => ((fs * 0.45).max(7.0) + 2.0, (fs * 0.22).max(4.0) + 2.0),
            TextBackground::None => (0.0, 0.0),
        };
        let caret_dx = if prefix.is_empty() {
            0.0
        } else {
            estimate_text_line_width(prefix, fs, td.bold)
        };
        let mut local_pt = Vec2::new(
            td.origin.x + pad_x + caret_dx,
            td.origin.y + pad_y + line_idx as f32 * line_h,
        );
        if let Some(ref editing) = td.editing_item
            && editing.rotation_rad.abs() > 1e-4
            && let Some(pivot) = editing.pivot()
        {
            local_pt = rotate_vec2(local_pt, pivot, editing.rotation_rad);
        }
        let x = (sel.x - self.monitor.logical_bounds.x + local_pt.x) / self.units_per_point;
        let y = (sel.y - self.monitor.logical_bounds.y + local_pt.y) / self.units_per_point;
        Some(Bounds::new(
            point(
                element_bounds.origin.x + px(x),
                element_bounds.origin.y + px(y),
            ),
            size(px(80.0), px(line_h.max(24.0))),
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
        let (full, caret_byte, _, _) = td.display_snapshot();
        Some(TextDraft::utf8_to_utf16(&full, caret_byte))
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
            selected_id,
            is_editing_text,
            backdrop_state,
            show_magnifier,
            mask_opacity,
            border_color_rgb,
            theme_mode,
        ) = {
            let session = self.session.read(cx);
            let backdrop_state = self.static_backdrop_state(session);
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
                session.annotations.selected_id,
                session.is_editing_text(),
                backdrop_state,
                cfg.show_magnifier,
                cfg.mask_opacity,
                bc_hex,
                cfg_store.config.general.theme,
            )
        };
        self.last_backdrop_state = Some(backdrop_state);
        let palette = ThemePalette::resolve(theme_mode);

        let mon_bounds = self.viewport.logical_bounds;
        let units = self.units_per_point;
        let desktop_rect = active_rect;
        let active_rect = active_rect.map(|r| r.divided_by(units));
        let selection = selection.map(|r| r.divided_by(units));
        let cursor_pos = LogicalPoint::new(cursor_pos.x / units, cursor_pos.y / units);
        let local_rect = active_rect.and_then(|r| r.intersect(mon_bounds));
        // Drive OS IME strictly from the currently active input's IME policy:
        // ASCII-only inputs (HEX color picker, numeric scrubbers) ALWAYS suppress CJK IME,
        // while inline canvas `TextDraft` enables full multilingual IME composition.
        let desired_ime = if self.color_picker.is_hex_typing() {
            self.color_picker.hex_allows_ime()
        } else if self.scrubber.is_typing() {
            self.scrubber.typing_allows_ime()
        } else {
            is_editing_text
        };
        self.sync_ime_state(desired_ime, window, cx);
        if is_editing_text && !self.was_editing_text {
            self.was_editing_text = true;
            self.reset_caret_blink(cx);
        } else if !is_editing_text && self.was_editing_text {
            self.was_editing_text = false;
            self.stop_caret_blink();
        }
        let key_ctx =
            if is_editing_text || self.scrubber.is_typing() || self.color_picker.is_hex_typing() {
                CTX_SNIP_TEXT_INPUT
            } else {
                CTX_SNIP_OVERLAY
            };

        let canvas_cursor = self.resolve_canvas_cursor(cx);
        let desired_reticle = self.desired_reticle_spec(canvas_cursor, cx);
        let cursor_changed = canvas_cursor != self.last_rendered_cursor;
        self.last_rendered_cursor = canvas_cursor;
        self.sync_native_reticle(
            desired_reticle,
            canvas_cursor == CursorStyle::Crosshair,
            cursor_changed,
            window,
            cx,
        );
        let root_cursor = if self.native_reticle_supported && desired_reticle.is_some() {
            CursorStyle::Arrow
        } else {
            canvas_cursor
        };
        let mut root = div()
            .key_context(key_ctx)
            .track_focus(&self.focus_handle)
            .cursor(root_cursor)
            .relative()
            .size_full()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_action(cx.listener(|this, _: &CancelSnip, _, cx| {
                if this.color_picker.open {
                    this.close_color_picker(cx);
                    return;
                }
                if this.session.read(cx).polyline_building {
                    this.session.update(cx, |s, cx| {
                        s.commit_polyline_draft();
                        cx.notify();
                    });
                    return;
                }
                let coord = cx.global::<AppStore>().snip.clone();
                SnipCoordinator::cancel_snip(coord, cx);
            }))
            .on_action(cx.listener(|this, _: &CommitCopy, _, cx| {
                if this.session.read(cx).polyline_building {
                    this.finish_active_polyline(cx);
                    return;
                }
                this.commit_snip_mode(SnipCommitMode::CopyToClipboard, cx);
            }))
            .on_action(cx.listener(|this, _: &CopySnipImmediate, _, cx| {
                this.commit_snip_mode(SnipCommitMode::CopyToClipboard, cx);
            }))
            .on_action(cx.listener(|this, _: &CommitSave, _, cx| {
                this.commit_snip_mode(SnipCommitMode::QuickSave, cx);
            }))
            .on_action(cx.listener(|this, _: &CommitSaveAs, _, cx| {
                this.commit_snip_mode(SnipCommitMode::SaveAs, cx);
            }))
            .on_action(cx.listener(|this, _: &CommitPin, _, cx| {
                this.commit_snip_mode(SnipCommitMode::PinToScreen, cx);
            }))
            .on_action(cx.listener(|this, _: &CommitOcr, _, cx| {
                this.commit_snip_mode(SnipCommitMode::OcrToClipboard, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyColor, _, cx| {
                this.copy_color_under_cursor(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectFullscreen, _, cx| {
                let fallback = this.monitor.logical_bounds;
                this.session.update(cx, |s, cx| {
                    let bounds = s
                        .displays
                        .values()
                        .find(|d| d.monitor.logical_bounds.contains(s.cursor_pos))
                        .map(|d| d.monitor.logical_bounds)
                        .unwrap_or(fallback);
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
                this.undo_annotation(cx);
            }))
            .on_action(cx.listener(|this, _: &RedoAnnotation, _, cx| {
                this.redo_annotation(cx);
            }))
            .on_action(cx.listener(|this, _: &NudgeUp, _, cx| {
                this.nudge_active(0.0, -1.0, cx);
            }))
            .on_action(cx.listener(|this, _: &NudgeDown, _, cx| {
                this.nudge_active(0.0, 1.0, cx);
            }))
            .on_action(cx.listener(|this, _: &NudgeLeft, _, cx| {
                this.nudge_active(-1.0, 0.0, cx);
            }))
            .on_action(cx.listener(|this, _: &NudgeRight, _, cx| {
                this.nudge_active(1.0, 0.0, cx);
            }))
            .on_action(cx.listener(|this, _: &NudgeUpFast, _, cx| {
                this.nudge_active(0.0, -10.0, cx);
            }))
            .on_action(cx.listener(|this, _: &NudgeDownFast, _, cx| {
                this.nudge_active(0.0, 10.0, cx);
            }))
            .on_action(cx.listener(|this, _: &NudgeLeftFast, _, cx| {
                this.nudge_active(-10.0, 0.0, cx);
            }))
            .on_action(cx.listener(|this, _: &NudgeRightFast, _, cx| {
                this.nudge_active(10.0, 0.0, cx);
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
                this.delete_selected_annotation(cx);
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

        // Live O(1)-incremental GPU redaction layers + vector/text layers (zero deep cloning!).
        let active_rotate_handle = match drag_mode {
            Some(SnipDragMode::TransformAnnotation(
                h @ (AnnotationHandle::Rotate | AnnotationHandle::CornerRotate(_)),
            )) => Some(h),
            _ => None,
        };
        let hovered_corner_rotate = if active_rotate_handle.is_none() {
            self.hovered_corner_rotate_now(cx)
        } else {
            None
        };
        self.last_hovered_corner_rotate = hovered_corner_rotate;

        if let Some(sel) = selection {
            let padded_sel = LogicalRect::new(
                sel.x - 80.0,
                sel.y - 80.0,
                sel.width + 160.0,
                sel.height + 160.0,
            );
            if padded_sel.intersect(mon_bounds).is_some() {
                let (redaction_imgs, vector_layers) = {
                    let s_ref = self.session.read(cx);
                    let layer = &s_ref.annotations;
                    let scaled_items;
                    let scaled_draft;
                    let scaled_text;
                    let mut style = current_style;
                    let (items, draft, text) = if units == 1. {
                        (
                            layer.items.as_slice(),
                            layer.draft.as_ref(),
                            s_ref.text_draft.as_ref(),
                        )
                    } else {
                        let ratio = units.recip();
                        scaled_items = layer
                            .items
                            .iter()
                            .map(|item| item.scaled(ratio))
                            .collect::<Vec<_>>();
                        scaled_draft = layer.draft.as_ref().map(|item| item.scaled(ratio));
                        scaled_text = s_ref.text_draft.clone().map(|mut text| {
                            text.origin.x *= ratio;
                            text.origin.y *= ratio;
                            text.editing_item = text.editing_item.map(|item| item.scaled(ratio));
                            text
                        });
                        style.font_size *= ratio;
                        style.outline_width *= ratio;
                        (
                            scaled_items.as_slice(),
                            scaled_draft.as_ref(),
                            scaled_text.as_ref(),
                        )
                    };
                    let redactions = self.redaction_preview.render_for_snip(
                        &self.source_frame,
                        &self.viewport,
                        sel,
                        matches!(
                            drag_mode,
                            Some(SnipDragMode::MoveSelection | SnipDragMode::ResizeSelection(_))
                        ),
                        items,
                        draft,
                        selected_id,
                        window,
                    );
                    let vectors = render_annotation_layers(
                        &self.viewport,
                        sel,
                        items,
                        draft,
                        selected_id,
                        text,
                        style,
                        active_rotate_handle,
                        hovered_corner_rotate,
                        self.caret_visible,
                        &mut self.text_fx_cache,
                        window,
                    );
                    (redactions, vectors)
                };
                for redaction_img in redaction_imgs {
                    root = root.child(redaction_img);
                }
                for layer in vector_layers {
                    root = root.child(layer);
                }
            } else {
                self.text_fx_cache.clear_all(window);
            }
        } else {
            self.text_fx_cache.clear_all(window);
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

            // Show dimension badge deterministically on ONE monitor (`badge_owner_display`),
            // using the exact export backing scale (`effective_scale_for_rect`) so multi-DPI
            // selections always display the exact exported pixel dimensions and never vanish when panned!
            let (owns_badge, eff_scale) = {
                let s = self.session.read(cx);
                (
                    s.badge_owner_display(desktop_rect.unwrap_or(full_sel))
                        == Some(self.monitor.id),
                    s.effective_scale_for_rect(desktop_rect.unwrap_or(full_sel)) * units,
                )
            };
            if owns_badge {
                // Place badge inside the top-left corner (`+6px`) when near the top monitor edge OR
                // when a bottom-of-screen selection places the floating toolbar directly ABOVE `rel_y`!
                let toolbar_sits_above = phase == SnipPhase::Editing
                    && (rel_y + rel_h + 120.0 > mon_bounds.height - 8.0)
                    && rel_y >= 84.0;
                let badge_top = if rel_y >= 28.0 && !toolbar_sits_above {
                    -26.0
                } else {
                    6.0
                };
                let phys_w = (full_sel.width * eff_scale).round() as u32;
                let phys_h = (full_sel.height * eff_scale).round() as u32;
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

            // Always render 8 interactive resize handles in Editing mode (Photoshop Crop!),
            // slightly sleeker when an annotation tool is active so resizing stays effortless.
            if phase == SnipPhase::Editing {
                let dot_sz = if active_tool.is_none() { 8.0 } else { 7.0 };
                let half = dot_sz * 0.5;
                for handle in ResizeHandle::ALL {
                    let pt = handle.anchor_point(full_sel);
                    if mon_bounds.contains(pt) {
                        let hx = pt.x - mon_bounds.x - half;
                        let hy = pt.y - mon_bounds.y - half;
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(hx))
                                .top(px(hy))
                                .w(px(dot_sz))
                                .h(px(dot_sz))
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

        // Register native OS IME input handler ONLY while actively editing inline Text (never during scrubbers/hex).
        if desired_ime {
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
        if show_mag_now {
            let mag_el = {
                let mag_strings = &cx.global::<AppStore>().config.read(cx).strings.magnifier;
                render_magnifier(
                    &self.viewport,
                    &self.source_frame,
                    cursor_pos,
                    color_format,
                    &mag_strings.hint,
                    &mag_strings.select_hint,
                    palette,
                )
            };
            if let Some(mag) = mag_el {
                root = root.child(mag);
            }
        }

        // Software fallback cursor reticle (only on platforms without native hardware `NSCursor`).
        if !self.native_reticle_supported
            && desired_reticle.is_some()
            && let Some(tool) = active_tool
            && let Some(reticle) = render_live_tool_reticle(
                cursor_pos.x - mon_bounds.x,
                cursor_pos.y - mon_bounds.y,
                tool,
                current_style,
                1.0,
            )
        {
            root = root.child(reticle);
        }

        // Floating annotation toolbar once a selection is established in Editing phase.
        if phase == SnipPhase::Editing
            && let Some(sel) = selection
            && let Some(toolbar) = render_snip_toolbar(
                &self.viewport,
                sel,
                &self.session,
                &self.scrubber,
                &mut self.color_picker,
                self.color_target,
                palette,
                window,
                cx,
            )
        {
            root = root.child(toolbar);
        }

        root
    }
}
