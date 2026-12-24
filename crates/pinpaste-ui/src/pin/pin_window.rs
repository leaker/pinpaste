use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, Context, CursorStyle, Entity, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ObjectFit, ParentElement, Render, RenderImage, ScrollDelta, ScrollEvent,
    StatefulInteractiveElement, Styled, StyledImage, WeakEntity, Window, div, img, px, rgb, rgba,
};
use pinpaste_core::annotation::{
    AnnotationGeometry, AnnotationHandle, AnnotationId, AnnotationItem, AnnotationStyle,
    AnnotationTool, MosaicEffect, MosaicShape, StrokePoint, TextEffect, color_distance,
    constrain_point_square, contrasting_text_effect_color, snap_point_45_deg, step_badge_radius,
};
use pinpaste_core::color::{ColorFormat, Rgba8};
use pinpaste_core::config::{
    OutputImageFormat, PinDoubleClickAction, format_output_filename_with_offset,
};
use pinpaste_core::geometry::{LogicalPoint, LogicalRect, Vec2};
use pinpaste_core::pin::{ImageStorage, PinContent, PinItem};
use pinpaste_core::rich_text::{RichBlock, RichDocument, RichSpan};
use pinpaste_core::snip::BgraFrame;
use pinpaste_render::codec::encode_frame;
use pinpaste_render::compositor::OffscreenCompositor;

use crate::actions::{
    CTX_PIN_ANNOTATE, CTX_PIN_WINDOW, ClosePin, CopyPin, CopyPinColor, DeleteSelectedAnnotation,
    FlipPinHorizontal, FlipPinVertical, HidePin, OcrPin, PinNudgeDown, PinNudgeDownFast,
    PinNudgeLeft, PinNudgeLeftFast, PinNudgeRight, PinNudgeRightFast, PinNudgeUp, PinNudgeUpFast,
    PinOpacityDown, PinOpacityUp, RedoPinAnnotation, ResetPinScale, RotatePinCcw, RotatePinCw,
    SavePin, SavePinAs, SelectToolArrow, SelectToolBlur, SelectToolBrush, SelectToolEllipse,
    SelectToolEraser, SelectToolMosaic, SelectToolRect, SelectToolSelect, SelectToolStepNumber,
    TogglePinAnnotate, TogglePinColorFormat, TogglePinColorPicker, TogglePinThumbnail,
    UndoPinAnnotation,
};
use crate::cursor::{
    annotation_handle_cursor, render_live_tool_reticle, tool_canvas_cursor, tool_reticle_spec,
};
use crate::gpui_compat;
use crate::icons::{Icon, build_tooltip};
use crate::snip::canvas_layer::{LiveTextEffectsCache, render_pin_annotation_layers};
use crate::snip::redaction_preview::LiveRedactionPreview;
use crate::state::{AppServices, AppStore, PinManager, format_from_path};
use crate::theme::ThemePalette;
use crate::toast::{ToastManager, truncate_preview};
use pinpaste_platform::window_ext::CursorReticleSpec;

const PIN_MINI_COLORS: [Rgba8; 6] = [
    Rgba8::rgb(239, 68, 68),   // Red
    Rgba8::rgb(234, 179, 8),   // Yellow
    Rgba8::rgb(34, 197, 94),   // Green
    Rgba8::rgb(6, 182, 212),   // Cyan
    Rgba8::rgb(168, 85, 247),  // Purple
    Rgba8::rgb(255, 255, 255), // Pure White
];

/// Frameless always-on-top floating window displaying a pinned image, text, HTML, or color swatch.
/// Supports in-place non-destructive re-annotation (`Space`) with 1:1 composited export.
pub struct PinWindowView {
    pin: Entity<PinItem>,
    manager: WeakEntity<PinManager>,
    cached_frame: Option<Arc<BgraFrame>>,
    cached_image: Option<Arc<RenderImage>>,
    /// The picture with these annotations, while a color is picked from it.
    picker_frame: Option<(Vec<AnnotationItem>, Arc<BgraFrame>)>,
    redaction_preview: LiveRedactionPreview,
    text_fx_cache: LiveTextEffectsCache,
    hover_local: Option<(f32, f32)>,
    bar_hovered: bool,
    hud_message: Option<String>,
    hud_generation: u64,
    annotating: bool,
    active_tool: AnnotationTool,
    annotate_style: AnnotationStyle,
    annotate_drag_start: Option<Vec2>,
    moving_before: Option<AnnotationItem>,
    transform_handle: Option<AnnotationHandle>,
    native_reticle_supported: bool,
    last_native_reticle: Option<CursorReticleSpec>,
    last_rendered_cursor: CursorStyle,
    pending_zoom_factor: f32,
    zoom_task_active: bool,
    focus_handle: FocusHandle,
}

impl PinWindowView {
    pub fn new(
        pin: Entity<PinItem>,
        manager: WeakEntity<PinManager>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (cached_frame, cached_image) = build_transformed_assets(pin.read(cx));
        let focus_handle = cx.focus_handle();
        // Pre-focus the pin root inside its own window so Esc/Space/R/1/2/Cmd+C work immediately
        // as soon as the window becomes key without requiring a separate inner click.
        window.focus(&focus_handle, cx);
        let cfg = cx.global::<AppStore>().config.clone();
        let initial_style = cfg
            .read(cx)
            .config
            .snip
            .style_for_tool(AnnotationTool::Arrow);
        let native_reticle_supported = cx
            .global::<AppServices>()
            .platform
            .window_ext
            .supports_native_reticle_cursor();
        cx.observe(&cfg, |_, _, cx| cx.notify()).detach();
        cx.observe(&pin, |_, _, cx| cx.notify()).detach();
        // A native titleless drag can consume mouse-up. Debounce moves independently
        // of pointer events so the final native origin is included in the backup.
        let mut previous = window.bounds().origin;
        cx.observe_window_bounds(window, move |this, window, cx| {
            let origin = window.bounds().origin;
            if origin != previous {
                previous = origin;
                if let Some(manager) = this.manager.upgrade() {
                    PinManager::schedule_backup(manager, cx);
                }
            }
        })
        .detach();
        Self {
            pin,
            manager,
            cached_frame,
            cached_image,
            picker_frame: None,
            redaction_preview: LiveRedactionPreview::default(),
            text_fx_cache: LiveTextEffectsCache::default(),
            hover_local: None,
            bar_hovered: false,
            hud_message: None,
            hud_generation: 0,
            annotating: false,
            active_tool: AnnotationTool::Arrow,
            annotate_style: initial_style,
            annotate_drag_start: None,
            moving_before: None,
            transform_handle: None,
            native_reticle_supported,
            last_native_reticle: None,
            last_rendered_cursor: CursorStyle::OpenHand,
            pending_zoom_factor: 1.0,
            zoom_task_active: false,
            focus_handle,
        }
    }

    pub fn pin_entity(&self) -> Entity<PinItem> {
        self.pin.clone()
    }

    pub fn update_busy(&self) -> bool {
        self.annotating || self.zoom_task_active || self.annotate_drag_start.is_some()
    }

    pub fn is_annotating(&self) -> bool {
        self.annotating
    }

    fn is_image_pin(&self, cx: &Context<Self>) -> bool {
        matches!(
            self.pin.read(cx).content,
            PinContent::Image { .. } | PinContent::ImageFile { .. }
        )
    }

    fn viewport_to_base(
        &self,
        pos: gpui::Point<gpui::Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec2 {
        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width).max(1.0);
        let vp_h = f32::from(vp.height).max(1.0);
        let (base_w, base_h) = self.pin.read(cx).turned_base_size();
        Vec2::new(
            (f32::from(pos.x) / vp_w) * base_w,
            (f32::from(pos.y) / vp_h) * base_h,
        )
    }

    fn rebuild_transformed_image(&mut self, cx: &mut Context<Self>) {
        let (frame, img_opt) = build_transformed_assets(self.pin.read(cx));
        self.cached_frame = frame;
        self.cached_image = img_opt;
        self.picker_frame = None;
    }

    fn show_hud(&mut self, msg: String, cx: &mut Context<Self>) {
        self.hud_generation = self.hud_generation.wrapping_add(1);
        let gen_id = self.hud_generation;
        self.hud_message = Some(msg);
        cx.notify();

        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1250))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.hud_generation == gen_id {
                    this.hud_message = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn toggle_annotate_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_image_pin(cx) {
            return;
        }
        if let Some(mgr) = self.manager.upgrade() {
            PinManager::close_context_menu(mgr, cx);
        }

        let entering = !self.annotating;
        self.annotating = entering;
        self.annotate_drag_start = None;
        self.moving_before = None;
        self.transform_handle = None;
        self.pin.update(cx, |p, cx| {
            p.annotations.draft = None;
            p.annotations.selected_id = None;
            if entering {
                p.color_picker_active = false;
            }
            cx.notify();
        });

        // Automatically exit thumbnail mode if entering annotation mode.
        if entering && self.pin.read(cx).thumbnail_mode {
            self.toggle_thumbnail(window, cx);
        }

        let (hud, toast) = {
            let s = &cx.global::<AppStore>().config.read(cx).strings;
            (s.hud.clone(), s.toast.clone())
        };
        if entering {
            cx.global::<AppServices>()
                .platform
                .window_ext
                .set_high_rate_mouse_input(true);
            self.show_hud(hud.annotate_on, cx);
            ToastManager::info(toast.pin_annotate_on, Some(toast.pin_annotate_hint), cx);
        } else {
            self.show_hud(hud.annotate_off, cx);
            ToastManager::info(toast.pin_annotate_off, None, cx);
            if let Some(mgr) = self.manager.upgrade() {
                PinManager::schedule_backup(mgr, cx);
            }
            cx.defer(AppStore::sync_high_rate_mouse_input);
        }
        cx.notify();
    }

    fn select_pin_tool(&mut self, tool: AnnotationTool, cx: &mut Context<Self>) {
        if !self.annotating {
            return;
        }
        self.active_tool = tool;
        if tool.has_persistent_style() {
            let snip_cfg = &cx.global::<AppStore>().config.read(cx).config.snip;
            self.annotate_style = snip_cfg.style_for_tool(tool);
        }
        self.pin.update(cx, |p, cx| {
            p.annotations.selected_id = None;
            cx.notify();
        });
        cx.notify();
    }

    fn select_pin_redaction(&mut self, effect: MosaicEffect, cx: &mut Context<Self>) {
        self.select_pin_tool(AnnotationTool::Mosaic, cx);
        if self.annotating {
            self.change_redaction_style(|style| style.mosaic_effect = effect, cx);
        }
    }

    /// The style of the redaction that is selected, or of the next one to be drawn.
    fn redaction_style(&self, cx: &Context<Self>) -> Option<AnnotationStyle> {
        let annotations = &self.pin.read(cx).annotations;
        let selected = annotations
            .items
            .iter()
            .find(|item| Some(item.id) == annotations.selected_id);
        match selected {
            Some(item) => item.is_redaction().then_some(item.style),
            None => (self.active_tool == AnnotationTool::Mosaic).then_some(self.annotate_style),
        }
    }

    fn change_redaction_style(
        &mut self,
        change: impl Fn(&mut AnnotationStyle),
        cx: &mut Context<Self>,
    ) {
        change(&mut self.annotate_style);
        self.restyle_selected(change, cx);
        if self.active_tool == AnnotationTool::Mosaic {
            // Snips and pins share what the tool did last.
            let style = self.annotate_style;
            let config = cx.global::<AppStore>().config.clone();
            config.update(cx, |store, _| {
                let mut styles = store.config.snip.tool_styles.clone();
                styles.insert(AnnotationTool::Mosaic.config_key().into(), style);
                store.save_tool_styles(styles);
            });
        }
        cx.notify();
    }

    fn restyle_selected(&mut self, change: impl Fn(&mut AnnotationStyle), cx: &mut Context<Self>) {
        let changed = self.pin.update(cx, |p, cx| {
            let annotations = &mut p.annotations;
            let selected = annotations
                .items
                .iter()
                .find(|item| Some(item.id) == annotations.selected_id)
                .cloned();
            let Some(before) = selected else {
                return false;
            };
            let mut after = before.clone();
            let mut style = after.style;
            change(&mut style);
            after.apply_style_sync(style);
            annotations.commit_modify(before.id, before, after);
            cx.notify();
            true
        });
        if changed && let Some(mgr) = self.manager.upgrade() {
            PinManager::schedule_backup(mgr, cx);
        }
    }

    fn delete_selected_pin_annotation(&mut self, cx: &mut Context<Self>) -> bool {
        let removed = self.pin.update(cx, |p, cx| {
            if let Some(id) = p.annotations.selected_id
                && p.annotations.remove_by_id(id)
            {
                cx.notify();
                true
            } else {
                false
            }
        });
        if removed && let Some(mgr) = self.manager.upgrade() {
            PinManager::schedule_backup(mgr, cx);
        }
        removed
    }

    fn hit_tolerance(&self, window: &Window, cx: &Context<Self>) -> f32 {
        let vp_w = f32::from(window.viewport_size().width).max(1.0);
        let (base_w, _) = self.pin.read(cx).turned_base_size();
        let display_scale = (vp_w / base_w.max(1.0)).max(0.05);
        (10.0 / display_scale).clamp(4.0, 24.0)
    }

    fn begin_pin_annotation(&mut self, local: Vec2, tol: f32, cx: &mut Context<Self>) {
        // The style may come from an older annotation, and the setting may have changed since the
        // tool was chosen.
        let snip = &cx.global::<AppStore>().config.read(cx).config.snip;
        self.annotate_style.mosaic_from_original = snip.mosaic_from_original;
        let style = self.annotate_style;
        let tool = self.active_tool;

        // Allow grabbing handles or body of the currently selected shape right after drawing,
        // without forcing a switch to the Select tool.
        if tool != AnnotationTool::Eraser {
            let selected_hit = self.pin.read(cx).annotations.selected_id.and_then(|sid| {
                let item = self
                    .pin
                    .read(cx)
                    .annotations
                    .items
                    .iter()
                    .find(|i| i.id == sid)?
                    .clone();
                if let Some(h) = item.hit_test_handle(local, tol) {
                    return Some((item, Some(h)));
                }
                if tool != AnnotationTool::Select && item.hit_test(local, tol) {
                    return Some((item, None));
                }
                None
            });
            if let Some((item, handle)) = selected_hit {
                self.annotate_style = item.style;
                self.moving_before = Some(item);
                self.transform_handle = handle;
                self.annotate_drag_start = Some(local);
                return;
            }
        }
        self.transform_handle = None;

        match tool {
            AnnotationTool::Select => {
                let hit = self.pin.update(cx, |p, cx| {
                    let found = hit_test_pin_visual_topmost(&p.annotations.items, local, tol);
                    p.annotations.selected_id = found.as_ref().map(|i| i.id);
                    cx.notify();
                    found
                });
                if let Some(item) = hit {
                    self.annotate_style = item.style;
                    self.moving_before = Some(item);
                    self.annotate_drag_start = Some(local);
                } else {
                    self.moving_before = None;
                    self.annotate_drag_start = None;
                }
            }
            AnnotationTool::StepNumber => {
                self.pin.update(cx, |p, cx| {
                    let num = p.annotations.next_step_number();
                    let radius = step_badge_radius(style.font_size);
                    p.annotations.push_item(AnnotationItem {
                        id: AnnotationId(0),
                        style,
                        geometry: AnnotationGeometry::StepNumber {
                            center: local,
                            number: num,
                            radius,
                        },
                        z_index: 0,
                        rotation_rad: 0.0,
                    });
                    cx.notify();
                });
                if let Some(mgr) = self.manager.upgrade() {
                    PinManager::schedule_backup(mgr, cx);
                }
            }
            AnnotationTool::Eraser => {
                self.annotate_drag_start = Some(local);
                self.erase_pin_annotation_at(local, tol, cx);
            }
            _ => {
                let geom = match tool {
                    AnnotationTool::Rect => AnnotationGeometry::Rect {
                        min: local,
                        max: local,
                        corner_radius: style.corner_radius.max(0.0),
                    },
                    AnnotationTool::Spotlight => AnnotationGeometry::Spotlight {
                        min: local,
                        max: local,
                        corner_radius: style.corner_radius.max(0.0),
                    },
                    AnnotationTool::Ellipse => AnnotationGeometry::Ellipse {
                        center: local,
                        radii: Vec2::new(0.0, 0.0),
                    },
                    AnnotationTool::Arrow => AnnotationGeometry::Arrow {
                        start: local,
                        end: local,
                        head_size: (style.stroke_width * 4.2).max(14.0),
                    },
                    AnnotationTool::Polyline => AnnotationGeometry::Polyline {
                        points: vec![local, local],
                    },
                    AnnotationTool::Brush => AnnotationGeometry::Freehand {
                        points: vec![StrokePoint {
                            pos: local,
                            pressure: 1.0,
                        }],
                        is_highlighter: false,
                    },
                    AnnotationTool::Highlighter => AnnotationGeometry::Freehand {
                        points: vec![StrokePoint {
                            pos: local,
                            pressure: 1.0,
                        }],
                        is_highlighter: true,
                    },
                    AnnotationTool::Mosaic => {
                        if style.mosaic_shape == MosaicShape::Rect {
                            AnnotationGeometry::RedactRect {
                                min: local,
                                max: local,
                                effect: style.mosaic_effect,
                                block_size: style.mosaic_block_size.clamp(3, 32),
                                sigma: style.blur_sigma.clamp(1.0, 30.0),
                            }
                        } else if style.mosaic_effect == MosaicEffect::Blur {
                            AnnotationGeometry::GaussianBlur {
                                strokes: vec![local],
                                brush_radius: (style.stroke_width * 0.5).clamp(3.0, 48.0),
                                sigma: style.blur_sigma.clamp(1.0, 30.0),
                            }
                        } else {
                            AnnotationGeometry::Mosaic {
                                strokes: vec![local],
                                brush_radius: (style.stroke_width * 0.5).clamp(3.0, 48.0),
                                block_size: style.mosaic_block_size.clamp(3, 32),
                            }
                        }
                    }
                    AnnotationTool::GaussianBlur => AnnotationGeometry::GaussianBlur {
                        strokes: vec![local],
                        brush_radius: (style.stroke_width * 0.5).clamp(3.0, 48.0),
                        sigma: style.blur_sigma.clamp(1.0, 30.0),
                    },
                    AnnotationTool::Select
                    | AnnotationTool::StepNumber
                    | AnnotationTool::Text
                    | AnnotationTool::Eraser => return,
                };
                self.annotate_drag_start = Some(local);
                self.pin.update(cx, |p, cx| {
                    p.annotations.selected_id = None;
                    p.annotations.draft = Some(AnnotationItem {
                        id: AnnotationId(0),
                        style,
                        geometry: geom,
                        z_index: 0,
                        rotation_rad: 0.0,
                    });
                    cx.notify();
                });
            }
        }
    }

    fn update_pin_annotation(
        &mut self,
        local: Vec2,
        tol: f32,
        shift: bool,
        alt: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(anchor) = self.annotate_drag_start else {
            return;
        };
        if let Some(ref before) = self.moving_before {
            let next_item = if let Some(handle) = self.transform_handle {
                match handle {
                    AnnotationHandle::Box(rh) => {
                        AnnotationItem::resize_with_handle(before, rh, local, shift, alt)
                    }
                    AnnotationHandle::Rotate | AnnotationHandle::CornerRotate(_) => {
                        AnnotationItem::rotate_by_drag(before, anchor, local, shift)
                    }
                    AnnotationHandle::ArrowStart
                    | AnnotationHandle::ArrowEnd
                    | AnnotationHandle::PolylineVertex(_) => {
                        AnnotationItem::move_endpoint_handle(before, handle, local, shift)
                    }
                }
            } else {
                let dx = local.x - anchor.x;
                let dy = local.y - anchor.y;
                let mut moved = before.clone();
                moved.translate(dx, dy);
                moved
            };
            let id = before.id;
            self.pin.update(cx, |p, cx| {
                if let Some(item) = p.annotations.items.iter_mut().find(|i| i.id == id)
                    && *item != next_item
                {
                    *item = next_item;
                    cx.notify();
                }
            });
            return;
        }
        match self.active_tool {
            AnnotationTool::Select => {}
            AnnotationTool::Eraser => {
                self.erase_pin_annotation_at(local, tol, cx);
            }
            _ => {
                self.pin.update(cx, |p, cx| {
                    if let Some(ref mut draft) = p.annotations.draft {
                        let changed = match &mut draft.geometry {
                            AnnotationGeometry::Rect { min, max, .. }
                            | AnnotationGeometry::Spotlight { min, max, .. }
                            | AnnotationGeometry::RedactRect { min, max, .. } => {
                                let end = if shift {
                                    constrain_point_square(anchor, local)
                                } else {
                                    local
                                };
                                let nmin = Vec2::new(anchor.x.min(end.x), anchor.y.min(end.y));
                                let nmax = Vec2::new(anchor.x.max(end.x), anchor.y.max(end.y));
                                if *min == nmin && *max == nmax {
                                    false
                                } else {
                                    *min = nmin;
                                    *max = nmax;
                                    true
                                }
                            }
                            AnnotationGeometry::Ellipse { center, radii } => {
                                let end = if shift {
                                    constrain_point_square(anchor, local)
                                } else {
                                    local
                                };
                                let nc =
                                    Vec2::new((anchor.x + end.x) * 0.5, (anchor.y + end.y) * 0.5);
                                let nr = Vec2::new(
                                    (end.x - anchor.x).abs() * 0.5,
                                    (end.y - anchor.y).abs() * 0.5,
                                );
                                if *center == nc && *radii == nr {
                                    false
                                } else {
                                    *center = nc;
                                    *radii = nr;
                                    true
                                }
                            }
                            AnnotationGeometry::Arrow { start, end, .. } => {
                                let ne = if shift {
                                    snap_point_45_deg(*start, local)
                                } else {
                                    local
                                };
                                if *end == ne {
                                    false
                                } else {
                                    *end = ne;
                                    true
                                }
                            }
                            AnnotationGeometry::Polyline { points } => {
                                let local = if shift {
                                    snap_point_45_deg(anchor, local)
                                } else {
                                    local
                                };
                                if let Some(last) = points.last_mut()
                                    && *last != local
                                {
                                    *last = local;
                                    true
                                } else {
                                    false
                                }
                            }
                            AnnotationGeometry::Freehand { points, .. } => match points.len() {
                                0 => {
                                    points.push(StrokePoint {
                                        pos: local,
                                        pressure: 1.0,
                                    });
                                    true
                                }
                                1 => {
                                    if (points[0].pos.x - local.x).hypot(points[0].pos.y - local.y)
                                        >= 0.4
                                    {
                                        points.push(StrokePoint {
                                            pos: local,
                                            pressure: 1.0,
                                        });
                                        true
                                    } else {
                                        false
                                    }
                                }
                                n => {
                                    let tip = points[n - 1].pos;
                                    if (tip.x - local.x).hypot(tip.y - local.y) < 0.25 {
                                        false
                                    } else {
                                        let anchor_pt = points[n - 2].pos;
                                        if (anchor_pt.x - tip.x).hypot(anchor_pt.y - tip.y) >= 1.5 {
                                            points.push(StrokePoint {
                                                pos: local,
                                                pressure: 1.0,
                                            });
                                        } else {
                                            points[n - 1].pos = local;
                                        }
                                        true
                                    }
                                }
                            },
                            AnnotationGeometry::Mosaic { strokes, .. }
                            | AnnotationGeometry::GaussianBlur { strokes, .. } => {
                                let far = strokes.last().is_none_or(|prev| {
                                    (prev.x - local.x).hypot(prev.y - local.y) >= 1.5
                                });
                                if far {
                                    strokes.push(local);
                                    true
                                } else {
                                    false
                                }
                            }
                            _ => false,
                        };
                        if changed {
                            cx.notify();
                        }
                    }
                });
            }
        }
    }

    fn finish_pin_annotation(&mut self, cx: &mut Context<Self>) {
        self.transform_handle = None;
        if self.annotate_drag_start.take().is_none() {
            return;
        }
        let mut mutated = false;
        if let Some(before) = self.moving_before.take() {
            let id = before.id;
            self.pin.update(cx, |p, cx| {
                if let Some(after) = p.annotations.items.iter().find(|i| i.id == id).cloned()
                    && after != before
                {
                    p.annotations.commit_modify(id, before, after);
                    mutated = true;
                    cx.notify();
                }
            });
        } else {
            self.pin.update(cx, |p, cx| {
                if let Some(draft) = p.annotations.draft.take()
                    && is_non_trivial_pin_annotation(&draft)
                {
                    let kind = draft.tool_kind();
                    let id = p.annotations.push_item(draft);
                    if kind.selects_after_draw() {
                        p.annotations.selected_id = Some(id);
                    }
                    mutated = true;
                    cx.notify();
                }
            });
        }
        if mutated && let Some(mgr) = self.manager.upgrade() {
            PinManager::schedule_backup(mgr, cx);
        }
    }

    fn erase_pin_annotation_at(&mut self, local: Vec2, tol: f32, cx: &mut Context<Self>) {
        let erased = self.pin.update(cx, |p, cx| {
            let hit_id =
                hit_test_pin_visual_topmost(&p.annotations.items, local, tol).map(|i| i.id);
            if let Some(id) = hit_id {
                let removed = p.annotations.remove_by_id(id);
                if removed {
                    cx.notify();
                }
                removed
            } else {
                false
            }
        });
        if erased && let Some(mgr) = self.manager.upgrade() {
            PinManager::schedule_backup(mgr, cx);
        }
    }

    fn sample_color_under_cursor(
        &mut self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<(Rgba8, u32, u32)> {
        let pin = self.pin.read(cx);
        let picture = picture_in_window(pin, window);
        if let PinContent::ColorSwatch { color, .. } = &pin.content {
            return Some((*color, 0, 0));
        }
        let annotations = &pin.annotations.items;
        if !matches!(&self.picker_frame, Some((items, _)) if items == annotations) {
            let frame = if annotations.is_empty() {
                self.cached_frame.clone()
            } else {
                composited_export_frame(pin).map(Arc::new)
            };
            self.picker_frame = frame.map(|frame| (annotations.clone(), frame));
        }
        let (_, frame) = self.picker_frame.as_ref()?;
        if frame.width == 0 || frame.height == 0 {
            return None;
        }
        let (norm_x, norm_y) = self.hover_local.map_or((0.5, 0.5), |(x, y)| {
            let x = (x - picture.x) / picture.width.max(1.0);
            let y = (y - picture.y) / picture.height.max(1.0);
            (x.clamp(0.0, 0.9999), y.clamp(0.0, 0.9999))
        });
        let px_x = (norm_x * frame.width as f32).floor() as u32;
        let px_y = (norm_y * frame.height as f32).floor() as u32;
        let color = frame.pixel_at(px_x, px_y)?;
        Some((color, px_x, px_y))
    }

    fn desired_pin_reticle(
        &self,
        pin_cursor: CursorStyle,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<CursorReticleSpec> {
        if !self.annotating
            || (self.bar_hovered && self.annotate_drag_start.is_none())
            || pin_cursor != CursorStyle::Crosshair
        {
            return None;
        }
        let pin = self.pin.read(cx);
        if pin.thumbnail_mode || pin.click_through {
            return None;
        }
        let vp_w = f32::from(window.viewport_size().width).max(1.0);
        let (eff_base_w, _) = pin.turned_base_size();
        let display_scale = (vp_w / eff_base_w.max(1.0)).max(0.05);
        tool_reticle_spec(self.active_tool, self.annotate_style, display_scale)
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

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.annotate_drag_start.is_some() && !event.dragging() {
            return;
        }
        self.hover_local = Some((f32::from(event.position.x), f32::from(event.position.y)));
        if self.annotating && self.annotate_drag_start.is_some() {
            let local = self.viewport_to_base(event.position, window, cx);
            let tol = self.hit_tolerance(window, cx);
            self.update_pin_annotation(local, tol, event.modifiers.shift, event.modifiers.alt, cx);
            return;
        }
        if self.pin.read(cx).color_picker_active {
            cx.notify();
            return;
        }
        if self.annotating {
            let next_cursor = self.resolve_pin_cursor(window, cx);
            let next_reticle = self.desired_pin_reticle(next_cursor, window, cx);
            let needs_software_reticle = !self.native_reticle_supported
                && (next_reticle.is_some() || self.last_native_reticle.is_some());
            if next_cursor != self.last_rendered_cursor || needs_software_reticle {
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
    }

    fn resolve_pin_cursor(&self, window: &Window, cx: &Context<Self>) -> CursorStyle {
        let pin = self.pin.read(cx);
        if pin.click_through {
            return CursorStyle::Arrow;
        }
        if pin.color_picker_active && !pin.thumbnail_mode && !self.annotating {
            return CursorStyle::Crosshair;
        }
        if self.annotating && !pin.thumbnail_mode {
            if self.annotate_drag_start.is_some() {
                if let Some(handle) = self.transform_handle {
                    let rot = self
                        .moving_before
                        .as_ref()
                        .map(|it| it.rotation_rad)
                        .unwrap_or(0.0);
                    return annotation_handle_cursor(handle, rot, true);
                }
                if self.moving_before.is_some() {
                    return CursorStyle::ClosedHand;
                }
                return tool_canvas_cursor(self.active_tool);
            }
            if self.active_tool != AnnotationTool::Eraser
                && let Some((hx, hy)) = self.hover_local
            {
                let vp_w = f32::from(window.viewport_size().width).max(1.0);
                let (base_w, _) = pin.turned_base_size();
                let display_scale = (vp_w / base_w.max(1.0)).max(0.05);
                let local = Vec2::new(hx / display_scale, hy / display_scale);
                let tol = (10.0 / display_scale).clamp(4.0, 24.0);
                if let Some(sid) = pin.annotations.selected_id
                    && let Some(item) = pin.annotations.items.iter().find(|i| i.id == sid)
                {
                    if let Some(handle) = item.hit_test_handle(local, tol) {
                        return annotation_handle_cursor(handle, item.rotation_rad, false);
                    }
                    if item.hit_test(local, tol) {
                        return CursorStyle::OpenHand;
                    }
                }
                if self.active_tool == AnnotationTool::Select
                    && hit_test_pin_visual_topmost(&pin.annotations.items, local, tol).is_some()
                {
                    return CursorStyle::OpenHand;
                }
            }
            return tool_canvas_cursor(self.active_tool);
        }
        CursorStyle::OpenHand
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotating && self.annotate_drag_start.is_some() {
            let end = (event.position.x.into(), event.position.y.into());
            if self.hover_local != Some(end) {
                self.hover_local = Some(end);
                let local = self.viewport_to_base(event.position, window, cx);
                let tol = self.hit_tolerance(window, cx);
                self.update_pin_annotation(
                    local,
                    tol,
                    event.modifiers.shift,
                    event.modifiers.alt,
                    cx,
                );
            }
            self.finish_pin_annotation(cx);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Right {
            window.focus(&self.focus_handle, cx);
            let pin_id = self.pin.read(cx).id;
            let anchor = cx
                .global::<AppServices>()
                .platform
                .cursor_position()
                .unwrap_or_else(|| {
                    let origin = self.pin.read(cx).transform.origin;
                    LogicalPoint::new(
                        origin.x + f32::from(event.position.x),
                        origin.y + f32::from(event.position.y),
                    )
                });
            if let Some(mgr) = self.manager.upgrade() {
                PinManager::open_context_menu(mgr, pin_id, anchor, cx);
            }
            return;
        }

        if let Some(mgr) = self.manager.upgrade() {
            PinManager::close_context_menu(mgr, cx);
        }

        if self.annotating && event.button == MouseButton::Left {
            window.focus(&self.focus_handle, cx);
            let local = self.viewport_to_base(event.position, window, cx);
            let tol = self.hit_tolerance(window, cx);
            self.hover_local = Some((event.position.x.into(), event.position.y.into()));
            self.begin_pin_annotation(local, tol, cx);
            return;
        }

        // Left-clicking while the live Pin Color Picker is active samples & copies the pixel
        // under the cursor and exits picker mode cleanly instead of dragging or double-clicking!
        if event.button == MouseButton::Left && self.pin.read(cx).color_picker_active {
            window.focus(&self.focus_handle, cx);
            self.hover_local = Some((f32::from(event.position.x), f32::from(event.position.y)));
            self.copy_color_from_pin(window, cx);
            self.pin.update(cx, |p, cx| {
                p.color_picker_active = false;
                cx.notify();
            });
            return;
        }

        if event.click_count >= 2 && event.button == MouseButton::Left {
            let action = cx
                .global::<AppStore>()
                .config
                .read(cx)
                .config
                .pin
                .double_click_action;
            match action {
                PinDoubleClickAction::Hide => {
                    self.hide_self(window, cx);
                }
                PinDoubleClickAction::Thumbnail => {
                    self.toggle_thumbnail(window, cx);
                }
                PinDoubleClickAction::Close => {
                    self.close_self(window, cx);
                }
                PinDoubleClickAction::CopyAndClose => {
                    self.copy_pin_to_clipboard(true, cx);
                }
            }
            return;
        }
        if event.button == MouseButton::Left {
            window.focus(&self.focus_handle, cx);
            window.start_window_move();
        }
    }

    fn hide_self(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pin.read(cx).color_picker_active {
            self.pin.update(cx, |p, cx| {
                p.color_picker_active = false;
                cx.notify();
            });
            return;
        }
        if self.annotating {
            self.toggle_annotate_mode(window, cx);
            return;
        }
        let pin_id = self.pin.read(cx).id;
        if let Some(manager) = self.manager.upgrade() {
            PinManager::hide_pin(manager, pin_id, cx);
        } else {
            self.pin.update(cx, |pin, cx| {
                pin.visible = false;
                cx.notify();
            });
            gpui_compat::close_windows_deferred(vec![window.window_handle()], cx);
        }
    }

    fn close_self(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotating {
            let _ = self.delete_selected_pin_annotation(cx);
            return;
        }
        let pin_id = self.pin.read(cx).id;
        if let Some(manager) = self.manager.upgrade() {
            PinManager::close_pin(manager, pin_id, cx);
        } else {
            gpui_compat::close_windows_deferred(vec![window.window_handle()], cx);
        }
    }

    fn toggle_thumbnail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        let pin_entity = self.pin.clone();
        let mgr_weak = self.manager.clone();
        let hud_strings = cx.global::<AppStore>().config.read(cx).strings.hud.clone();

        let entering = self.pin.update(cx, |pin, cx| {
            pin.thumbnail_mode = !pin.thumbnail_mode;
            cx.notify();
            pin.thumbnail_mode
        });
        if entering && self.annotating {
            self.finish_pin_annotation(cx);
            self.annotating = false;
            cx.defer(AppStore::sync_high_rate_mouse_input);
        }
        self.show_hud(
            if entering {
                hud_strings.thumbnail_on
            } else {
                hud_strings.thumbnail_off
            },
            cx,
        );

        cx.spawn(async move |_, cx| {
            let mut origin = None;
            gpui_compat::apply_native_window_op_async(handle, cx, |raw| {
                if let Ok(frame) = ext.window_frame_global(raw) {
                    origin = Some(LogicalPoint::new(frame.x, frame.y));
                }
            });
            let target = cx.update(|cx| {
                let (w, h) = pin_entity.read(cx).target_logical_size();
                let orig = origin.unwrap_or_else(|| pin_entity.read(cx).transform.origin);
                pin_entity.update(cx, |pin, _| pin.transform.origin = orig);
                if let Some(mgr) = mgr_weak.upgrade() {
                    PinManager::schedule_backup(mgr, cx);
                }
                LogicalRect::new(orig.x, orig.y, w, h)
            });
            gpui_compat::apply_native_window_op_async(handle, cx, move |raw| {
                let _ = ext.set_window_frame_global(raw, target);
            });
        })
        .detach();
    }

    fn nudge_pin(&mut self, dx: f32, dy: f32, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotating {
            let vp_w = f32::from(window.viewport_size().width).max(1.0);
            let (base_w, _) = self.pin.read(cx).turned_base_size();
            let display_scale = (vp_w / base_w.max(1.0)).max(0.05);
            let bdx = dx / display_scale;
            let bdy = dy / display_scale;
            let nudged = self.pin.update(cx, |p, cx| {
                let Some(id) = p.annotations.selected_id else {
                    return false;
                };
                let Some(before) = p.annotations.items.iter().find(|i| i.id == id).cloned() else {
                    return false;
                };
                let mut after = before.clone();
                after.translate(bdx, bdy);
                p.annotations.commit_modify(id, before, after);
                cx.notify();
                true
            });
            if nudged {
                if let Some(mgr) = self.manager.upgrade() {
                    PinManager::schedule_backup(mgr, cx);
                }
                return;
            }
        }
        let handle = window.window_handle();
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        let pin_entity = self.pin.clone();
        let mgr_weak = self.manager.clone();

        cx.spawn(async move |_, cx| {
            let mut moved = None;
            gpui_compat::apply_native_window_op_async(handle, cx, |raw| {
                if let Ok(frame) = ext.window_frame_global(raw) {
                    let next = frame.nudge(dx, dy);
                    let _ = ext.set_window_frame_global(raw, next);
                    moved = Some(LogicalPoint::new(next.x, next.y));
                }
            });
            if let Some(origin) = moved {
                cx.update(|cx| {
                    pin_entity.update(cx, |pin, _| pin.transform.origin = origin);
                    if let Some(mgr) = mgr_weak.upgrade() {
                        PinManager::schedule_backup(mgr, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn copy_color_from_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((color, _, _)) = self.sample_color_under_cursor(window, cx) else {
            return;
        };
        let fmt = self.pin.read(cx).color_format;
        let formatted = color.format(fmt);
        let clipboard = Arc::clone(&cx.global::<AppServices>().platform.clipboard);
        let write_res = clipboard.write_text(&formatted);
        let (hud_prefix, t) = {
            let s = &cx.global::<AppStore>().config.read(cx).strings;
            (s.hud.color_copied.clone(), s.toast.clone())
        };
        if let Err(err) = write_res {
            ToastManager::error(t.snip_copy_failed, Some(err.to_string()), cx);
        } else {
            self.show_hud(format!("{hud_prefix} {formatted}"), cx);
            ToastManager::color(t.color_copied, formatted, color, cx);
        }
    }

    fn adjust_opacity(&mut self, delta: f32, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        let platform = Arc::clone(&cx.global::<AppServices>().platform);
        let next_opacity = self.pin.update(cx, |pin, cx| {
            pin.set_opacity(pin.opacity + delta);
            cx.notify();
            pin.opacity
        });
        let pct = (next_opacity * 100.0).round() as u32;
        self.show_hud(format!("{pct}%"), cx);
        gpui_compat::schedule_native_window_op(handle, cx, move |raw| {
            let _ = platform.window_ext.set_window_opacity(raw, next_opacity);
        });
        if let Some(manager) = self.manager.upgrade() {
            PinManager::schedule_backup(manager, cx);
        }
    }

    fn reset_scale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        let pin_entity = self.pin.clone();
        let mgr_weak = self.manager.clone();
        self.show_hud("100%".into(), cx);

        cx.spawn(async move |_, cx| {
            let current = {
                let mut f = None;
                gpui_compat::apply_native_window_op_async(handle, cx, |raw| {
                    f = ext.window_frame_global(raw).ok();
                });
                f
            };
            let Some(frame) = current else {
                return;
            };
            let target = cx.update(|cx| {
                let next = pin_entity.update(cx, |pin, cx| {
                    pin.thumbnail_mode = false;
                    pin.transform.scale = 1.0;
                    let (w, h) = pin.target_logical_size();
                    let cx_pt = frame.x + frame.width * 0.5;
                    let cy_pt = frame.y + frame.height * 0.5;
                    let next = LogicalRect::new(cx_pt - w * 0.5, cy_pt - h * 0.5, w, h);
                    pin.transform.origin = LogicalPoint::new(next.x, next.y);
                    cx.notify();
                    next
                });
                if let Some(mgr) = mgr_weak.upgrade() {
                    PinManager::schedule_backup(mgr, cx);
                }
                next
            });
            gpui_compat::apply_native_window_op_async(handle, cx, move |raw| {
                let _ = ext.set_window_frame_global(raw, target);
            });
        })
        .detach();
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.pin.read(cx).thumbnail_mode {
            return;
        }
        let zoom_step_pct = cx
            .global::<AppStore>()
            .config
            .read(cx)
            .config
            .pin
            .zoom_step_percent
            .clamp(2.0, 50.0);
        let line_base = 1.0 + zoom_step_pct / 100.0;

        let (zoom_factor, opacity_delta) = match event.delta {
            ScrollDelta::Lines(p) => {
                let y = p.y.clamp(-3.0, 3.0);
                if y.abs() < f32::EPSILON {
                    return;
                }
                (line_base.powf(y), y * 0.05)
            }
            ScrollDelta::Pixels(p) => {
                let y = f32::from(p.y).clamp(-120.0, 120.0);
                if y.abs() < 0.1 {
                    return;
                }
                let px_base = 1.0 + (zoom_step_pct / 100.0) * 0.03;
                (px_base.powf(y), y * 0.002)
            }
        };

        if event.modifiers.control || event.modifiers.platform {
            self.adjust_opacity(opacity_delta, window, cx);
            return;
        }

        // Accumulate high-frequency 120Hz trackpad/wheel deltas synchronously and coalesce
        // native `set_window_frame_global` calls into a single serial worker so bursty scroll
        // packets never read stale pre-resize window bounds or flood the main dispatch queue!
        self.pending_zoom_factor = (self.pending_zoom_factor * zoom_factor).clamp(0.05, 20.0);
        if self.zoom_task_active {
            return;
        }
        self.zoom_task_active = true;

        let handle = window.window_handle();
        let platform = Arc::clone(&cx.global::<AppServices>().platform);
        let pin_entity = self.pin.clone();
        let mgr_weak = self.manager.clone();

        let activity = crate::updates::activity();
        cx.spawn(async move |weak, cx| {
            let _activity = activity;
            let ext = Arc::clone(&platform.window_ext);
            let mut last_pct: Option<u32> = None;

            loop {
                let factor = weak
                    .update(cx, |this, _| {
                        let f = this.pending_zoom_factor;
                        this.pending_zoom_factor = 1.0;
                        if (f - 1.0).abs() < 1e-4 {
                            this.zoom_task_active = false;
                            None
                        } else {
                            Some(f)
                        }
                    })
                    .ok()
                    .flatten();
                let Some(factor) = factor else {
                    break;
                };

                let current_frame = {
                    let mut frame = None;
                    gpui_compat::apply_native_window_op_async(handle, cx, |raw| {
                        frame = ext.window_frame_global(raw).ok();
                    });
                    frame
                };
                let Some(current_frame) = current_frame else {
                    let _ = weak.update(cx, |this, _| {
                        this.pending_zoom_factor = 1.0;
                        this.zoom_task_active = false;
                    });
                    break;
                };
                let cursor_global = platform.cursor_position().unwrap_or_else(|| {
                    LogicalPoint::new(
                        current_frame.x + current_frame.width * 0.5,
                        current_frame.y + current_frame.height * 0.5,
                    )
                });

                let (bounds, pct) = cx.update(|cx| {
                    pin_entity.update(cx, |pin, cx| {
                        let bounds = pin.zoom_at(cursor_global, current_frame, factor);
                        let pct = (pin.transform.scale * 100.0).round() as u32;
                        cx.notify();
                        (bounds, pct)
                    })
                });
                last_pct = Some(pct);

                let ext_set = Arc::clone(&ext);
                gpui_compat::apply_native_window_op_async(handle, cx, move |raw| {
                    let _ = ext_set.set_window_frame_global(raw, bounds);
                });
            }

            if let Some(pct) = last_pct {
                let _ = weak.update(cx, |this, cx| {
                    this.show_hud(format!("{pct}%"), cx);
                });
                cx.update(|cx| {
                    if let Some(mgr) = mgr_weak.upgrade() {
                        PinManager::schedule_backup(mgr, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn apply_rotation_swap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rebuild_transformed_image(cx);
        let deg = self.pin.read(cx).transform.rotation_deg;
        self.show_hud(format!("{deg}°"), cx);
        if self.pin.read(cx).thumbnail_mode {
            if let Some(mgr) = self.manager.upgrade() {
                PinManager::schedule_backup(mgr, cx);
            }
            return;
        }

        let handle = window.window_handle();
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        let pin_entity = self.pin.clone();
        let mgr_weak = self.manager.clone();

        cx.spawn(async move |_, cx| {
            let mut swapped_rect = None;
            gpui_compat::apply_native_window_op_async(handle, cx, |raw| {
                if let Ok(frame) = ext.window_frame_global(raw) {
                    let cx_pt = frame.x + frame.width * 0.5;
                    let cy_pt = frame.y + frame.height * 0.5;
                    let swapped = LogicalRect::new(
                        cx_pt - frame.height * 0.5,
                        cy_pt - frame.width * 0.5,
                        frame.height,
                        frame.width,
                    );
                    let _ = ext.set_window_frame_global(raw, swapped);
                    swapped_rect = Some(swapped);
                }
            });
            if let Some(swapped) = swapped_rect {
                cx.update(|cx| {
                    pin_entity.update(cx, |pin, _| {
                        pin.transform.origin = LogicalPoint::new(swapped.x, swapped.y);
                    });
                    if let Some(mgr) = mgr_weak.upgrade() {
                        PinManager::schedule_backup(mgr, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn copy_pin_to_clipboard(&mut self, close_on_success: bool, cx: &mut Context<Self>) {
        let manager = self.manager.clone();
        let pin_id = self.pin.read(cx).id;
        self.finish_pin_annotation(cx);
        let pin = self.pin.read(cx).clone();
        let platform = Arc::clone(&cx.global::<AppServices>().platform);
        let (copied_msg, toast_copied, toast_failed) = {
            let s = &cx.global::<AppStore>().config.read(cx).strings;
            (
                s.hud.copied.clone(),
                s.toast.pin_copied.clone(),
                s.toast.snip_copy_failed.clone(),
            )
        };

        let activity = crate::updates::activity();
        cx.spawn(async move |weak, cx| {
            let _activity = activity;
            let res = cx
                .background_executor()
                .spawn(async move {
                    match &pin.content {
                        PinContent::Image { .. } | PinContent::ImageFile { .. } => {
                            let frame = composited_export_frame(&pin)
                                .ok_or_else(|| "missing image frame".to_string())?;
                            let png = encode_frame(&frame, OutputImageFormat::Png, 92)
                                .map_err(|e| e.to_string())?;
                            platform
                                .clipboard
                                .write_image_png(&png)
                                .map_err(|e| e.to_string())
                        }
                        PinContent::PlainText { text, .. } => platform
                            .clipboard
                            .write_text(text)
                            .map_err(|e| e.to_string()),
                        PinContent::RichHtml { raw_html, document } => platform
                            .clipboard
                            .write_html(raw_html, &document.to_plain_text())
                            .map_err(|e| e.to_string()),
                        PinContent::ColorSwatch { color, source_text } => {
                            let payload = if pin.color_format == ColorFormat::Hex
                                && !source_text.trim().is_empty()
                            {
                                source_text.clone()
                            } else {
                                color.format(pin.color_format)
                            };
                            platform
                                .clipboard
                                .write_text(&payload)
                                .map_err(|e| e.to_string())
                        }
                    }
                })
                .await;
            match res {
                Ok(()) if close_on_success => {
                    cx.update(|cx| {
                        if let Some(manager) = manager.upgrade() {
                            PinManager::close_pin_with_feedback(manager, pin_id, false, cx);
                            let title = cx
                                .global::<AppStore>()
                                .config
                                .read(cx)
                                .strings
                                .toast
                                .pin_copied_destroyed
                                .clone();
                            ToastManager::success(title, None, cx);
                        }
                    });
                }
                Ok(()) => {
                    let _ = weak.update(cx, |this, cx| this.show_hud(copied_msg, cx));
                    cx.update(|cx| ToastManager::success(toast_copied, None, cx));
                }
                Err(err) => {
                    cx.update(|cx| ToastManager::error(toast_failed, Some(err), cx));
                }
            }
        })
        .detach();
    }

    fn save_pin_to_file(&mut self, cx: &mut Context<Self>) {
        if !self.is_image_pin(cx) {
            return;
        }
        self.finish_pin_annotation(cx);
        let pin = self.pin.read(cx).clone();
        let (output_cfg, saved_msg, toast_strings) = {
            let cfg_store = cx.global::<AppStore>().config.read(cx);
            (
                cfg_store.config.output.clone(),
                cfg_store.strings.hud.saved.clone(),
                cfg_store.strings.toast.clone(),
            )
        };
        let activity = crate::updates::activity();
        cx.spawn(async move |weak, cx| {
            let _activity = activity;
            let prep_cfg = output_cfg.clone();
            let encoded = cx
                .background_executor()
                .spawn(async move {
                    let frame = composited_export_frame(&pin)
                        .ok_or_else(|| "missing image frame".to_string())?;
                    let bytes =
                        encode_frame(&frame, prep_cfg.default_format, prep_cfg.jpeg_quality)
                            .map_err(|e| e.to_string())?;
                    let filename = format_output_filename_with_offset(
                        &prep_cfg.filename_template,
                        prep_cfg.default_format,
                        pinpaste_platform::local_utc_offset_secs(),
                        Some("Pin_"),
                    );
                    Ok::<(String, Vec<u8>), String>((filename, bytes))
                })
                .await;

            let res = match encoded {
                Ok((filename, bytes)) => {
                    match crate::state::execute_quick_save(output_cfg, filename.clone(), bytes, cx)
                        .await
                    {
                        Ok(Some(path)) => {
                            let saved_name = path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(&filename)
                                .to_string();
                            tracing::info!(?path, "saved pinned image");
                            Ok(Some(saved_name))
                        }
                        Ok(None) => Ok(None),
                        Err(err) => Err(err),
                    }
                }
                Err(err) => Err(err),
            };

            if matches!(res, Ok(Some(_))) {
                let _ = weak.update(cx, |this, cx| this.show_hud(saved_msg, cx));
            }
            cx.update(|cx| match res {
                Ok(Some(name)) => ToastManager::success(toast_strings.pin_saved, Some(name), cx),
                Ok(None) => {}
                Err(err) => {
                    tracing::error!(%err, "failed to save pinned image");
                    ToastManager::error(toast_strings.snip_save_failed, Some(err), cx);
                }
            });
        })
        .detach();
    }

    fn save_pin_as(&mut self, cx: &mut Context<Self>) {
        if !self.is_image_pin(cx) {
            return;
        }
        self.finish_pin_annotation(cx);
        let pin = self.pin.read(cx).clone();
        let (output_cfg, saved_msg, toast_strings) = {
            let cfg_store = cx.global::<AppStore>().config.read(cx);
            (
                cfg_store.config.output.clone(),
                cfg_store.strings.hud.saved.clone(),
                cfg_store.strings.toast.clone(),
            )
        };
        let initial_dir = crate::state::safe_save_as_initial_dir(&output_cfg);
        let suggested = format_output_filename_with_offset(
            &output_cfg.filename_template,
            output_cfg.default_format,
            pinpaste_platform::local_utc_offset_secs(),
            Some("Pin_"),
        );
        let rx = cx.prompt_for_new_path(&initial_dir, Some(&suggested));
        cx.spawn(async move |weak, cx| {
            if let Ok(Ok(Some(chosen_path))) = rx.await {
                let fmt = format_from_path(&chosen_path, output_cfg.default_format);
                let quality = output_cfg.jpeg_quality;
                let display_name = chosen_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("image")
                    .to_string();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        let frame = composited_export_frame(&pin)
                            .ok_or_else(|| "missing image frame".to_string())?;
                        let bytes =
                            encode_frame(&frame, fmt, quality).map_err(|e| e.to_string())?;
                        std::fs::write(&chosen_path, bytes).map_err(|e| e.to_string())?;
                        tracing::info!(?chosen_path, "saved pinned image via save-as dialog");
                        Ok::<(), String>(())
                    })
                    .await;
                match res {
                    Ok(()) => {
                        let _ = weak.update(cx, |this, cx| this.show_hud(saved_msg, cx));
                        cx.update(|cx| {
                            ToastManager::success(
                                toast_strings.snip_saved_as,
                                Some(display_name),
                                cx,
                            );
                        });
                    }
                    Err(err) => {
                        cx.update(|cx| {
                            ToastManager::error(toast_strings.snip_save_failed, Some(err), cx);
                        });
                    }
                }
            }
        })
        .detach();
    }

    fn ocr_pin(&mut self, cx: &mut Context<Self>) {
        if !self.is_image_pin(cx) {
            return;
        }
        self.finish_pin_annotation(cx);
        let pin = self.pin.read(cx).clone();
        let platform = Arc::clone(&cx.global::<AppServices>().platform);
        let (hud, toast_strings) = {
            let s = &cx.global::<AppStore>().config.read(cx).strings;
            (s.hud.clone(), s.toast.clone())
        };
        self.show_hud(hud.ocr_running, cx);
        ToastManager::progress(
            toast_strings.ocr_running.clone(),
            Some(toast_strings.ocr_running_detail.clone()),
            cx,
        );

        let activity = crate::updates::activity();
        cx.spawn(async move |weak, cx| {
            let _activity = activity;
            let res = cx
                .background_executor()
                .spawn(async move {
                    let frame = composited_export_frame(&pin)
                        .ok_or_else(|| "missing image frame".to_string())?;
                    let png = encode_frame(&frame, OutputImageFormat::Png, 92)
                        .map_err(|e| e.to_string())?;
                    let text = platform
                        .ocr
                        .recognize_text(&png)
                        .map_err(|e| e.to_string())?;
                    if !text.trim().is_empty() {
                        platform
                            .clipboard
                            .write_text(&text)
                            .map_err(|e| e.to_string())?;
                    }
                    Ok::<String, String>(text)
                })
                .await;

            let hud_msg = match &res {
                Ok(text) if !text.trim().is_empty() => {
                    let count = text.chars().count();
                    let preview = truncate_preview(text, 44);
                    tracing::info!(chars = count, "pin OCR copied text");
                    cx.update(|cx| {
                        ToastManager::success(
                            format!("{} ({count})", toast_strings.ocr_success),
                            Some(preview),
                            cx,
                        );
                    });
                    format!("{} ({count})", hud.ocr_copied)
                }
                Ok(_) => {
                    tracing::info!("pin OCR returned empty text");
                    cx.update(|cx| {
                        ToastManager::warning(toast_strings.ocr_empty.clone(), None, cx);
                    });
                    hud.ocr_empty
                }
                Err(err) => {
                    tracing::warn!(%err, "pin OCR failed");
                    cx.update(|cx| {
                        ToastManager::error(
                            toast_strings.ocr_failed.clone(),
                            Some(err.clone()),
                            cx,
                        );
                    });
                    hud.ocr_empty
                }
            };
            let _ = weak.update(cx, |this, cx| this.show_hud(hud_msg, cx));
        })
        .detach();
    }

    fn render_mini_annotate_bar(
        &self,
        vp_w: f32,
        palette: ThemePalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tb = cx
            .global::<AppStore>()
            .config
            .read(cx)
            .strings
            .toolbar
            .clone();
        let (can_undo, can_redo) = {
            let p = self.pin.read(cx);
            (p.annotations.can_undo(), p.annotations.can_redo())
        };
        let active_tool = self.active_tool;
        let active_color = if matches!(active_tool, AnnotationTool::Rect | AnnotationTool::Ellipse)
            && !self.annotate_style.has_stroke()
        {
            self.annotate_style.fill_color
        } else {
            self.annotate_style.color
        };
        let delay = Duration::from_millis(200);
        let compact = vp_w < 360.0;
        let btn_sz = if compact { 20.0 } else { 24.0 };
        let icon_sz = if compact { 12.0 } else { 14.0 };

        let tools: [(AnnotationTool, Icon, String); 8] = [
            (AnnotationTool::Select, Icon::Select, tb.select.clone()),
            (AnnotationTool::Rect, Icon::Rect, tb.rect.clone()),
            (AnnotationTool::Ellipse, Icon::Ellipse, tb.ellipse.clone()),
            (AnnotationTool::Arrow, Icon::Arrow, tb.arrow.clone()),
            (AnnotationTool::Brush, Icon::Brush, tb.brush.clone()),
            (AnnotationTool::Mosaic, Icon::Mosaic, tb.mosaic.clone()),
            (
                AnnotationTool::StepNumber,
                Icon::StepNumber,
                tb.step_number.clone(),
            ),
            (AnnotationTool::Eraser, Icon::Eraser, tb.eraser.clone()),
        ];

        let mut bar = div()
            .id("pin-mini-annotate-bar")
            .absolute()
            .left(px(4.0))
            .right(px(4.0))
            .bottom(px(4.0))
            .px(px(if compact { 4.0 } else { 6.0 }))
            .py(px(if compact { 3.0 } else { 4.0 }))
            .rounded_lg()
            .border_1()
            .border_color(palette.toolbar_border)
            .bg(palette.toolbar_bg)
            .shadow_md()
            .cursor(CursorStyle::Arrow)
            .flex()
            .flex_wrap()
            .items_center()
            .gap_0p5()
            .on_hover(cx.listener(|this, hovered, _, cx| {
                if this.bar_hovered != *hovered {
                    this.bar_hovered = *hovered;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| {
                    this.on_mouse_up(event, window, cx);
                    cx.stop_propagation();
                }),
            );

        type Press = Box<dyn Fn(&mut PinWindowView, &mut Context<PinWindowView>)>;
        let button = |id: (&'static str, usize),
                      icon: Icon,
                      label: String,
                      [bg, hover, fg]: [gpui::Rgba; 3],
                      press: Press,
                      cx: &Context<Self>| {
            div()
                .id(id)
                .w(px(btn_sz))
                .h(px(btn_sz))
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(bg)
                .hover(move |s| s.bg(hover))
                .tooltip_show_delay(delay)
                .tooltip(build_tooltip(label, None, palette))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        press(this, cx);
                    }),
                )
                .child(icon.render(icon_sz, fg))
        };
        let idle = [
            rgba(0x00000000),
            palette.surface_hover,
            palette.text_primary,
        ];
        for (idx, (tool, icon, label)) in tools.into_iter().enumerate() {
            let look = if active_tool == tool {
                [palette.accent, palette.accent_hover, palette.accent_text]
            } else {
                idle
            };
            bar = bar.child(button(
                ("pin-tool", idx),
                icon,
                label,
                look,
                Box::new(move |this, cx| this.select_pin_tool(tool, cx)),
                cx,
            ));
        }

        if !compact {
            bar = bar.child(div().w(px(1.0)).h(px(14.0)).mx_0p5().bg(palette.divider));
        }

        // A redaction has no color of its own, so its choices take the place of the colors.
        let redaction = self.redaction_style(cx);
        if let Some(style) = redaction {
            use MosaicEffect::{Blur, Pixelate};
            type Change = fn(&mut AnnotationStyle);
            let (effect, shape) = (style.mosaic_effect, style.mosaic_shape);
            let effects: [(Icon, &String, bool, Change); 2] = [
                (Icon::Blur, &tb.mosaic_blur, effect == Blur, |st| {
                    st.mosaic_effect = Blur;
                }),
                (
                    Icon::Mosaic,
                    &tb.mosaic_pixelate,
                    effect == Pixelate,
                    |st| {
                        st.mosaic_effect = Pixelate;
                    },
                ),
            ];
            let shapes: [(Icon, &String, bool, Change); 2] = [
                (
                    Icon::Brush,
                    &tb.mosaic_brush,
                    shape == MosaicShape::Brush,
                    |st| {
                        st.mosaic_shape = MosaicShape::Brush;
                    },
                ),
                (
                    Icon::Rect,
                    &tb.mosaic_rect,
                    shape == MosaicShape::Rect,
                    |st| {
                        st.mosaic_shape = MosaicShape::Rect;
                    },
                ),
            ];
            // What has been drawn keeps its shape.
            let mut choices = vec![("pin-mosaic-effect", effects)];
            if active_tool == AnnotationTool::Mosaic {
                choices.push(("pin-mosaic-shape", shapes));
            }
            for (id, options) in choices {
                let mut group = div()
                    .rounded_md()
                    .border_1()
                    .border_color(palette.divider)
                    .bg(palette.track_bg)
                    .flex()
                    .items_center();
                for (idx, (icon, label, chosen, change)) in options.into_iter().enumerate() {
                    let look = if chosen {
                        [
                            palette.control_active,
                            palette.control_active,
                            palette.control_active_text,
                        ]
                    } else {
                        idle
                    };
                    group = group.child(button(
                        (id, idx),
                        icon,
                        label.clone(),
                        look,
                        Box::new(move |this, cx| this.change_redaction_style(change, cx)),
                        cx,
                    ));
                }
                bar = bar.child(group);
            }
        }

        let color_slice: &[Rgba8] = match (redaction, compact) {
            (Some(_), _) => &[],
            (None, true) => &PIN_MINI_COLORS[..4],
            (None, false) => &PIN_MINI_COLORS,
        };
        for (c_idx, &color) in color_slice.iter().enumerate() {
            let selected = color_distance(active_color, color) <= 12;
            let hex = ((color.r as u32) << 16) | ((color.g as u32) << 8) | (color.b as u32);
            let hex_label = format!("#{hex:06X}");
            bar = bar.child(
                div()
                    .id(("pin-color", c_idx))
                    .w(px(if compact { 15.0 } else { 18.0 }))
                    .h(px(if compact { 15.0 } else { 18.0 }))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_2()
                    .border_color(if selected {
                        palette.accent
                    } else {
                        rgba(0x00000000)
                    })
                    .bg(if selected {
                        palette.toolbar_bg
                    } else {
                        rgba(0x00000000)
                    })
                    .tooltip_show_delay(delay)
                    .tooltip(build_tooltip(hex_label, None, palette))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let update_swatch_color = |st: &mut AnnotationStyle| {
                                let filled_only = !st.has_stroke();
                                if filled_only {
                                    let prev_f = st.fill_color;
                                    st.fill_color = color;
                                    if st.outline_width > 0.5
                                        && color_distance(st.fill_color, st.outline_color) < 90
                                    {
                                        if color_distance(st.fill_color, prev_f) >= 90 {
                                            st.outline_color = prev_f;
                                        } else {
                                            st.outline_color = contrasting_text_effect_color(
                                                st.fill_color,
                                                TextEffect::Outline,
                                                st.outline_color,
                                            );
                                        }
                                    }
                                    return;
                                }
                                let prev_c = st.color;
                                st.color = color;
                                let has_hard_outline = (st.outline_width > 0.5
                                    || matches!(
                                        st.text_effect,
                                        TextEffect::Outline | TextEffect::Emboss3d
                                    ))
                                    && st.text_effect != TextEffect::Glow;
                                if has_hard_outline
                                    && color_distance(st.color, st.outline_color) < 90
                                {
                                    if color_distance(st.color, prev_c) >= 90 {
                                        st.outline_color = prev_c;
                                    } else {
                                        st.outline_color = contrasting_text_effect_color(
                                            st.color,
                                            TextEffect::Outline,
                                            st.outline_color,
                                        );
                                    }
                                }
                            };
                            update_swatch_color(&mut this.annotate_style);
                            this.restyle_selected(update_swatch_color, cx);
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .w(px(if selected { 10.0 } else { 13.0 }))
                            .h(px(if selected { 10.0 } else { 13.0 }))
                            .rounded_full()
                            .bg(rgb(hex))
                            .border_1()
                            .border_color(if selected {
                                rgba(0x00000038)
                            } else {
                                palette.panel_border
                            }),
                    ),
            );
        }

        let white = gpui::Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        };
        #[cfg(target_os = "macos")]
        let (k_undo, k_redo) = ("⌘Z", "⇧⌘Z");
        #[cfg(not(target_os = "macos"))]
        let (k_undo, k_redo) = ("Ctrl+Z", "Ctrl+Shift+Z");
        bar = bar
            .child(div().w(px(1.0)).h(px(14.0)).mx_1().bg(palette.divider))
            .child(
                div()
                    .id("pin-undo")
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.surface_hover))
                    .tooltip_show_delay(delay)
                    .tooltip(build_tooltip(tb.undo.clone(), Some(k_undo), palette))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            let changed = this.pin.update(cx, |p, cx| {
                                if p.annotations.undo() {
                                    cx.notify();
                                    true
                                } else {
                                    false
                                }
                            });
                            if changed && let Some(mgr) = this.manager.upgrade() {
                                PinManager::schedule_backup(mgr, cx);
                            }
                        }),
                    )
                    .child(Icon::Undo.render(
                        13.0,
                        if can_undo {
                            palette.text_primary
                        } else {
                            palette.text_muted
                        },
                    )),
            )
            .child(
                div()
                    .id("pin-redo")
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.surface_hover))
                    .tooltip_show_delay(delay)
                    .tooltip(build_tooltip(tb.redo.clone(), Some(k_redo), palette))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            let changed = this.pin.update(cx, |p, cx| {
                                if p.annotations.redo() {
                                    cx.notify();
                                    true
                                } else {
                                    false
                                }
                            });
                            if changed && let Some(mgr) = this.manager.upgrade() {
                                PinManager::schedule_backup(mgr, cx);
                            }
                        }),
                    )
                    .child(Icon::Redo.render(
                        13.0,
                        if can_redo {
                            palette.text_primary
                        } else {
                            palette.text_muted
                        },
                    )),
            )
            .child(
                div()
                    .id("pin-done")
                    .w(px(26.0))
                    .h(px(24.0))
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(palette.success)
                    .hover(|s| s.bg(rgb(0x15803D)))
                    .tooltip_show_delay(delay)
                    .tooltip(build_tooltip(tb.done.clone(), Some("Space"), palette))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.toggle_annotate_mode(window, cx);
                        }),
                    )
                    .child(Icon::Check.render(14.0, white)),
            );

        bar.into_any_element()
    }
}

fn hit_test_pin_visual_topmost(
    items: &[AnnotationItem],
    local: Vec2,
    tolerance: f32,
) -> Option<AnnotationItem> {
    let tier = |it: &AnnotationItem| -> u8 {
        if it.is_redaction() {
            0
        } else if matches!(it.geometry, AnnotationGeometry::Spotlight { .. }) {
            1
        } else {
            2
        }
    };
    for target_tier in [2u8, 1, 0] {
        if let Some(found) = items
            .iter()
            .rev()
            .find(|item| tier(item) == target_tier && item.hit_test(local, tolerance))
        {
            return Some(found.clone());
        }
    }
    None
}

fn is_non_trivial_pin_annotation(item: &AnnotationItem) -> bool {
    match &item.geometry {
        AnnotationGeometry::Rect { min, max, .. }
        | AnnotationGeometry::Spotlight { min, max, .. }
        | AnnotationGeometry::RedactRect { min, max, .. } => {
            (max.x - min.x).abs() >= 3.0 || (max.y - min.y).abs() >= 3.0
        }
        AnnotationGeometry::Ellipse { radii, .. } => radii.x.abs() >= 2.0 || radii.y.abs() >= 2.0,
        AnnotationGeometry::Arrow { start, end, .. } => {
            (end.x - start.x).hypot(end.y - start.y) >= 4.0
        }
        AnnotationGeometry::Polyline { points } => {
            points.len() >= 2
                && points
                    .windows(2)
                    .map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y))
                    .sum::<f32>()
                    >= 3.0
        }
        AnnotationGeometry::Freehand { points, .. } => !points.is_empty(),
        AnnotationGeometry::Mosaic { strokes, .. }
        | AnnotationGeometry::GaussianBlur { strokes, .. } => !strokes.is_empty(),
        AnnotationGeometry::StepNumber { .. } | AnnotationGeometry::Text { .. } => true,
        AnnotationGeometry::AnnotationEraser { .. } => false,
    }
}

/// Raw rotated/flipped backdrop frame (without composited live pin annotations).
fn transformed_frame(pin: &PinItem) -> Option<BgraFrame> {
    let source = match &pin.content {
        PinContent::Image {
            source: ImageStorage::InMemory(frame),
            ..
        }
        | PinContent::ImageFile {
            source: ImageStorage::InMemory(frame),
            ..
        } => frame,
        _ => return None,
    };
    Some(OffscreenCompositor::transform_frame(
        source,
        pin.transform.rotation_deg,
        pin.transform.flip_x,
        pin.transform.flip_y,
    ))
}

/// Export-ready frame combining the transformed pin image WITH any non-destructive pin annotations.
pub(crate) fn composited_export_frame(pin: &PinItem) -> Option<BgraFrame> {
    let base = transformed_frame(pin)?;
    if pin.annotations.items.is_empty() {
        return Some(base);
    }
    let (eff_base_w, _) = pin.turned_base_size();
    let export_scale = (base.width as f32 / eff_base_w.max(1.0)).max(0.25);
    let scaled: Vec<AnnotationItem> = pin
        .annotations
        .items
        .iter()
        .map(|i| i.scaled(export_scale))
        .collect();
    // A failed composite must never expose the unredacted source.
    OffscreenCompositor::composite_with_scale(&base, &scaled, export_scale).ok()
}

fn build_transformed_assets(pin: &PinItem) -> (Option<Arc<BgraFrame>>, Option<Arc<RenderImage>>) {
    let Some(frame) = transformed_frame(pin) else {
        return (None, None);
    };
    let image = gpui_compat::bgra_frame_to_render_image(&frame);
    (Some(Arc::new(frame)), image)
}

/// Where the whole picture of a pin is in its window, whose edges may cut it off. A thumbnail
/// shows the middle of it.
fn picture_in_window(pin: &PinItem, window: &Window) -> LogicalRect {
    let size = window.viewport_size();
    let (width, height) = (f32::from(size.width), f32::from(size.height));
    if !pin.thumbnail_mode {
        return LogicalRect::new(0.0, 0.0, width, height);
    }
    let (base_w, base_h) = pin.turned_base_size();
    let zoom = (width / base_w).max(height / base_h);
    let snap = |at: f32| f32::from(window.pixel_snap(px(at)));
    let start = |window: f32, base: f32| snap((window - base * zoom) * 0.5);
    LogicalRect::new(
        start(width, base_w),
        start(height, base_h),
        snap(base_w * zoom),
        snap(base_h * zoom),
    )
}

fn render_rich_spans(spans: &[RichSpan], palette: ThemePalette) -> AnyElement {
    let mut row = div().flex().flex_wrap().items_baseline();
    for span in spans {
        let mut el = div().child(span.text.clone());
        if span.style.bold {
            el = el
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text_primary);
        }
        if span.style.italic {
            el = el.italic();
        }
        if span.style.code {
            el = el
                .px_1()
                .rounded_sm()
                .bg(palette.surface)
                .text_color(palette.text_primary);
        }
        row = row.child(el);
    }
    row.into_any_element()
}

fn render_rich_document(
    doc: &RichDocument,
    scale: f32,
    thumbnail_mode: bool,
    palette: ThemePalette,
) -> AnyElement {
    let sc = if thumbnail_mode {
        0.72
    } else {
        scale.clamp(0.45, 4.0)
    };
    let mut col = div()
        .size_full()
        .min_w_0()
        .overflow_hidden()
        .p(px((12.0 * sc).round()))
        .bg(palette.pin_text_bg)
        .text_size(px((14.0 * sc).clamp(9.0, 56.0)))
        .line_height(px((20.0 * sc).clamp(13.0, 78.0)))
        .text_color(palette.text_secondary)
        .flex()
        .flex_col()
        .gap(px((6.0 * sc).clamp(2.0, 24.0)));

    for block in &doc.blocks {
        match block {
            RichBlock::Heading { level, spans } => {
                let sz = match level {
                    1 => 20.0 * sc,
                    2 => 17.0 * sc,
                    _ => 15.0 * sc,
                };
                col = col.child(
                    div()
                        .text_size(px(sz.clamp(10.0, 72.0)))
                        .line_height(px((sz * 1.32).clamp(13.0, 96.0)))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child(render_rich_spans(spans, palette)),
                );
            }
            RichBlock::Paragraph { spans } => {
                col = col.child(render_rich_spans(spans, palette));
            }
            RichBlock::ListItem { spans } => {
                col = col.child(
                    div()
                        .flex()
                        .gap_1p5()
                        .child(div().text_color(palette.text_muted).child("•"))
                        .child(render_rich_spans(spans, palette)),
                );
            }
            RichBlock::CodeBlock { code } => {
                col = col.child(
                    div()
                        .p(px((8.0 * sc).clamp(4.0, 28.0)))
                        .rounded_sm()
                        .bg(palette.code_bg)
                        .border_1()
                        .border_color(palette.panel_border)
                        .text_size(px((12.0 * sc).clamp(8.5, 48.0)))
                        .line_height(px((17.0 * sc).clamp(12.0, 66.0)))
                        .text_color(palette.text_primary)
                        .child(code.clone()),
                );
            }
        }
    }

    col.into_any_element()
}

impl Focusable for PinWindowView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PinWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette =
            ThemePalette::resolve(cx.global::<AppStore>().config.read(cx).config.general.theme);
        let (
            click_through,
            thumbnail_mode,
            color_picker_active,
            color_format,
            pin_scale,
            content_clone,
            eff_base_w,
            picture,
            pin_ann_selected,
        ) = {
            let pin = self.pin.read(cx);
            let (bw, _) = pin.turned_base_size();
            (
                pin.click_through,
                pin.thumbnail_mode,
                pin.color_picker_active,
                pin.color_format,
                pin.transform.scale,
                pin.content.clone(),
                bw,
                picture_in_window(pin, window),
                pin.annotations.selected_id,
            )
        };
        let border_color = if click_through {
            rgb(0xEAB308)
        } else if self.annotating {
            palette.success
        } else if thumbnail_mode {
            rgb(0xA855F7)
        } else {
            palette.pin_border
        };

        let pin_cursor = self.resolve_pin_cursor(window, cx);
        let desired_reticle = self.desired_pin_reticle(pin_cursor, window, cx);
        let cursor_changed = pin_cursor != self.last_rendered_cursor;
        self.last_rendered_cursor = pin_cursor;
        self.sync_native_reticle(
            desired_reticle,
            pin_cursor == CursorStyle::Crosshair,
            cursor_changed,
            window,
            cx,
        );
        let root_cursor = if self.native_reticle_supported && desired_reticle.is_some() {
            CursorStyle::Arrow
        } else {
            pin_cursor
        };
        let key_ctx = if self.annotating {
            CTX_PIN_ANNOTATE
        } else {
            CTX_PIN_WINDOW
        };
        let mut container = div()
            .key_context(key_ctx)
            .track_focus(&self.focus_handle)
            .cursor(root_cursor)
            .relative()
            .size_full()
            .overflow_hidden()
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_key_down(|event, _, cx| {
                // Pin windows never accept IME text input; consume unbound keys so OS IME stays dormant.
                if !event.keystroke.modifiers.platform && !event.keystroke.modifiers.control {
                    cx.stop_propagation();
                }
            })
            .on_action(cx.listener(|this, _: &HidePin, window, cx| {
                this.hide_self(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ClosePin, window, cx| {
                this.close_self(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteSelectedAnnotation, _, cx| {
                let _ = this.delete_selected_pin_annotation(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolSelect, _, cx| {
                this.select_pin_tool(AnnotationTool::Select, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolRect, _, cx| {
                this.select_pin_tool(AnnotationTool::Rect, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolEllipse, _, cx| {
                this.select_pin_tool(AnnotationTool::Ellipse, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolArrow, _, cx| {
                this.select_pin_tool(AnnotationTool::Arrow, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolBrush, _, cx| {
                this.select_pin_tool(AnnotationTool::Brush, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolStepNumber, _, cx| {
                this.select_pin_tool(AnnotationTool::StepNumber, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolMosaic, _, cx| {
                this.select_pin_redaction(MosaicEffect::Pixelate, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolBlur, _, cx| {
                this.select_pin_redaction(MosaicEffect::Blur, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToolEraser, _, cx| {
                this.select_pin_tool(AnnotationTool::Eraser, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyPin, _, cx| {
                this.copy_pin_to_clipboard(false, cx);
            }))
            .on_action(cx.listener(|this, _: &SavePin, _, cx| {
                if !this.is_image_pin(cx) {
                    return;
                }
                this.save_pin_to_file(cx);
            }))
            .on_action(cx.listener(|this, _: &SavePinAs, _, cx| {
                if !this.is_image_pin(cx) {
                    return;
                }
                this.save_pin_as(cx);
            }))
            .on_action(cx.listener(|this, _: &OcrPin, _, cx| {
                if !this.is_image_pin(cx) {
                    return;
                }
                this.ocr_pin(cx);
            }))
            .on_action(cx.listener(|this, _: &ResetPinScale, window, cx| {
                this.reset_scale(window, cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePinThumbnail, window, cx| {
                this.toggle_thumbnail(window, cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePinAnnotate, window, cx| {
                this.toggle_annotate_mode(window, cx);
            }))
            .on_action(cx.listener(|this, _: &UndoPinAnnotation, _, cx| {
                let changed = this.pin.update(cx, |p, cx| {
                    let ok = p.annotations.undo();
                    if ok {
                        cx.notify();
                    }
                    ok
                });
                if changed && let Some(mgr) = this.manager.upgrade() {
                    PinManager::schedule_backup(mgr, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RedoPinAnnotation, _, cx| {
                let changed = this.pin.update(cx, |p, cx| {
                    let ok = p.annotations.redo();
                    if ok {
                        cx.notify();
                    }
                    ok
                });
                if changed && let Some(mgr) = this.manager.upgrade() {
                    PinManager::schedule_backup(mgr, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CopyPinColor, window, cx| {
                this.copy_color_from_pin(window, cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePinColorFormat, _, cx| {
                this.pin.update(cx, |p, cx| {
                    p.color_format = p.color_format.next();
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &TogglePinColorPicker, window, cx| {
                if !this.is_image_pin(cx) {
                    return;
                }
                let turning_on = !this.pin.read(cx).color_picker_active;
                if turning_on && this.annotating {
                    this.toggle_annotate_mode(window, cx);
                }
                this.pin.update(cx, |p, cx| {
                    p.color_picker_active = turning_on;
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &PinOpacityDown, window, cx| {
                this.adjust_opacity(-0.1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PinOpacityUp, window, cx| {
                this.adjust_opacity(0.1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PinNudgeUp, window, cx| {
                this.nudge_pin(0.0, -1.0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PinNudgeDown, window, cx| {
                this.nudge_pin(0.0, 1.0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PinNudgeLeft, window, cx| {
                this.nudge_pin(-1.0, 0.0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PinNudgeRight, window, cx| {
                this.nudge_pin(1.0, 0.0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PinNudgeUpFast, window, cx| {
                this.nudge_pin(0.0, -10.0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PinNudgeDownFast, window, cx| {
                this.nudge_pin(0.0, 10.0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PinNudgeLeftFast, window, cx| {
                this.nudge_pin(-10.0, 0.0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PinNudgeRightFast, window, cx| {
                this.nudge_pin(10.0, 0.0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RotatePinCw, window, cx| {
                if !this.is_image_pin(cx) {
                    return;
                }
                this.pin.update(cx, |p, cx| {
                    p.turn(true);
                    cx.notify();
                });
                this.apply_rotation_swap(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RotatePinCcw, window, cx| {
                if !this.is_image_pin(cx) {
                    return;
                }
                this.pin.update(cx, |p, cx| {
                    p.turn(false);
                    cx.notify();
                });
                this.apply_rotation_swap(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FlipPinHorizontal, _, cx| {
                if !this.is_image_pin(cx) {
                    return;
                }
                this.pin.update(cx, |p, cx| {
                    p.flip_horizontal();
                    cx.notify();
                });
                this.rebuild_transformed_image(cx);
                if let Some(mgr) = this.manager.upgrade() {
                    PinManager::schedule_backup(mgr, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FlipPinVertical, _, cx| {
                if !this.is_image_pin(cx) {
                    return;
                }
                this.pin.update(cx, |p, cx| {
                    p.flip_vertical();
                    cx.notify();
                });
                this.rebuild_transformed_image(cx);
                if let Some(mgr) = this.manager.upgrade() {
                    PinManager::schedule_backup(mgr, cx);
                }
            }));

        if thumbnail_mode {
            container = container.rounded_md();
        }

        match &content_clone {
            PinContent::Image { .. } | PinContent::ImageFile { .. } => {
                if let Some(image) = self.cached_image.clone() {
                    container = container.child(
                        img(image)
                            .object_fit(ObjectFit::Fill)
                            .absolute()
                            .left(px(picture.x))
                            .top(px(picture.y))
                            .w(px(picture.width))
                            .h(px(picture.height)),
                    );
                }
            }
            PinContent::ColorSwatch { color, source_text } => {
                let swatch_hex =
                    ((color.r as u32) << 16) | ((color.g as u32) << 8) | (color.b as u32);
                if thumbnail_mode {
                    container = container
                        .flex()
                        .flex_col()
                        .bg(palette.panel_bg)
                        .child(div().flex_1().w_full().bg(rgb(swatch_hex)))
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .text_size(px(10.0))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_color(palette.text_primary)
                                .child(color.format(ColorFormat::Hex)),
                        );
                } else {
                    let secondary = if color_format == ColorFormat::Hex {
                        color.format(ColorFormat::Rgb)
                    } else {
                        color.format(color_format)
                    };
                    container = container
                        .flex()
                        .flex_col()
                        .bg(palette.panel_bg)
                        .child(div().flex_1().w_full().bg(rgb(swatch_hex)))
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .flex()
                                .flex_col()
                                .text_xs()
                                .text_color(palette.text_primary)
                                .child(source_text.clone())
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(palette.text_secondary)
                                        .child(secondary),
                                ),
                        );
                }
            }
            PinContent::PlainText { text, font_size } => {
                let sc = if thumbnail_mode {
                    0.72
                } else {
                    pin_scale.clamp(0.45, 4.0)
                };
                let fs = (font_size.max(11.0) * sc).clamp(9.0, 56.0);
                let pad = if thumbnail_mode {
                    6.0
                } else {
                    (12.0 * sc).clamp(6.0, 32.0)
                };
                container = container
                    .p(px(pad))
                    .bg(palette.pin_text_bg)
                    .text_size(px(fs))
                    .line_height(px(fs * 1.42))
                    .text_color(palette.text_primary)
                    .child(div().w_full().min_w_0().child(text.clone()));
            }
            PinContent::RichHtml { document, .. } => {
                container = container.child(render_rich_document(
                    document,
                    pin_scale,
                    thumbnail_mode,
                    palette,
                ));
            }
        }

        // Render live non-destructive pin annotations over Image/ImageFile pins (zero Vec cloning!).
        if let Some(ref frame_arc) = self.cached_frame {
            let is_rotating = matches!(
                self.transform_handle,
                Some(AnnotationHandle::Rotate | AnnotationHandle::CornerRotate(_))
            );
            let active_selected = if self.annotating {
                pin_ann_selected
            } else {
                None
            };
            let (redactions, vector_layers) = {
                let pin_ref = self.pin.read(cx);
                let redactions = self.redaction_preview.render_for_pin(
                    frame_arc,
                    eff_base_w,
                    picture,
                    &pin_ref.annotations.items,
                    pin_ref.annotations.draft.as_ref(),
                    active_selected,
                    window,
                );
                let vectors = render_pin_annotation_layers(
                    eff_base_w,
                    picture,
                    &pin_ref.annotations.items,
                    pin_ref.annotations.draft.as_ref(),
                    active_selected,
                    is_rotating,
                    &mut self.text_fx_cache,
                    window,
                );
                (redactions, vectors)
            };
            container = container.children(redactions).children(vector_layers);
        }

        // Software fallback cursor reticle (only on platforms without native hardware `NSCursor`).
        if !self.native_reticle_supported
            && desired_reticle.is_some()
            && let Some((hx, hy)) = self.hover_local
        {
            let vp_w = f32::from(window.viewport_size().width).max(1.0);
            let display_scale = (vp_w / eff_base_w.max(1.0)).max(0.05);
            if let Some(reticle) = render_live_tool_reticle(
                hx,
                hy,
                self.active_tool,
                self.annotate_style,
                display_scale,
            ) {
                container = container.child(reticle);
            }
        }

        // Compact floating mini annotation toolbar while Pin annotation mode (`Space`) is active.
        if self.annotating && !thumbnail_mode {
            let vp_w = f32::from(window.viewport_size().width).max(1.0);
            container = container.child(self.render_mini_annotate_bar(vp_w, palette, cx));
        }

        if !color_picker_active {
            self.picker_frame = None;
        }

        // Live color picker overlay pill when enabled on image pins.
        if color_picker_active
            && !thumbnail_mode
            && !self.annotating
            && let Some((c, px_x, px_y)) = self.sample_color_under_cursor(window, cx)
        {
            let hex = ((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32);
            let hint = cx
                .global::<AppStore>()
                .config
                .read(cx)
                .strings
                .hud
                .picker_hint
                .clone();
            container = container.child(
                div()
                    .absolute()
                    .left(px(6.0))
                    .bottom(px(6.0))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(palette.toolbar_border)
                    .bg(palette.toolbar_bg)
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded_sm()
                            .border_1()
                            .border_color(palette.panel_border)
                            .bg(rgb(hex)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(format!("{} ({px_x},{px_y})", c.format(color_format))),
                            )
                            .child(
                                div()
                                    .text_size(px(9.0))
                                    .text_color(palette.text_muted)
                                    .child(hint),
                            ),
                    ),
            );
        }

        // Brief auto-fading HUD badge for zoom %, opacity %, rotation, copy, save, color copy.
        // Anchored at top-right while annotating so it never overlaps the bottom mini-toolbar!
        if let Some(ref msg) = self.hud_message {
            let mut hud_el = div()
                .absolute()
                .right(px(6.0))
                .px_2()
                .py_0p5()
                .rounded_sm()
                .bg(palette.toolbar_bg)
                .border_1()
                .border_color(palette.toolbar_border)
                .text_xs()
                .text_color(palette.text_primary)
                .child(msg.clone());
            hud_el = if self.annotating {
                hud_el.top(px(6.0))
            } else {
                hud_el.bottom(px(6.0))
            };
            container = container.child(hud_el);
        }

        // The frame lies on top. As a border of the container it would squeeze the picture into
        // the space it leaves, and blur it.
        let mut frame = div()
            .absolute()
            .inset_0()
            .border_1()
            .border_color(border_color);
        if thumbnail_mode {
            frame = frame.rounded_md();
        }
        container.child(frame)
    }
}

#[cfg(test)]
mod tests {
    use pinpaste_core::annotation::AnnotationLayer;
    use pinpaste_core::pin::{PinGroupId, PinId, PinTransform};

    use super::*;

    /// A line of text on a gray pin, with a redaction over a part of it that is red.
    fn line_of_text() -> PinItem {
        let (width, height) = (230, 21);
        let secret = |x: u32, y: u32| (60..150).contains(&x) && (3..12).contains(&y);
        let pixels = (0..width * height).flat_map(|at| match secret(at % width, at / width) {
            true => [255, 0, 0, 255],
            false => [128, 128, 128, 255],
        });
        let frame = BgraFrame::from_rgba(width, height, &pixels.collect::<Vec<u8>>());
        let mut pin = PinItem {
            id: PinId(1),
            group_id: PinGroupId(0),
            content: PinContent::Image {
                source: ImageStorage::InMemory(Arc::new(frame)),
                width,
                height,
                source_scale: 1.0,
                annotations: AnnotationLayer::default(),
            },
            transform: PinTransform::default(),
            opacity: 1.0,
            click_through: false,
            visible: true,
            thumbnail_mode: false,
            color_picker_active: false,
            color_format: ColorFormat::Hex,
            annotations: AnnotationLayer::default(),
            created_at_ms: 0,
        };
        pin.annotations.push_item(AnnotationItem {
            id: AnnotationId(0),
            style: AnnotationStyle::default_for_tool(AnnotationTool::Mosaic),
            geometry: AnnotationGeometry::RedactRect {
                min: Vec2::new(60.0, 3.0),
                max: Vec2::new(150.0, 12.0),
                effect: MosaicEffect::Pixelate,
                block_size: 6,
                sigma: 4.0,
            },
            z_index: 0,
            rotation_rad: 0.0,
        });
        pin
    }

    #[test]
    fn redactions_stay_on_what_they_cover_when_a_small_pin_is_turned_and_flipped() {
        let is_hidden = |pin: &PinItem| {
            let frame = composited_export_frame(pin).unwrap();
            let (width, height) = pin.target_logical_size();
            assert_eq!((frame.width as f32, frame.height as f32), (width, height));
            let mut pixels = frame.pixels.as_chunks::<4>().0.iter();
            pixels.all(|[b, g, r, _]| b == g && g == r)
        };
        let mut pin = line_of_text();
        assert!(is_hidden(&pin));
        for clockwise in [true, true, true, true, false, false, false] {
            pin.turn(clockwise);
            assert!(is_hidden(&pin));
            pin.flip_horizontal();
            assert!(is_hidden(&pin));
            pin.flip_vertical();
            assert!(is_hidden(&pin));
        }
        // The test would notice.
        pin.annotations.items.clear();
        assert!(!is_hidden(&pin));
    }
}
