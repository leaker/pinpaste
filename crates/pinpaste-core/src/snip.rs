use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::annotation::{
    AnnotationGeometry, AnnotationId, AnnotationItem, AnnotationLayer, AnnotationStyle,
    AnnotationTool, MosaicEffect, MosaicShape, StrokePoint, constrain_point_square,
    snap_point_45_deg,
};
use crate::color::{ColorFormat, Rgba8};
use crate::geometry::{DisplayId, LogicalPoint, LogicalRect, MonitorInfo, PhysicalPoint, Vec2};

/// Raw BGRA8 pixel frame matching GPUI RenderImage byte order to avoid extra swizzles.
#[derive(Clone)]
pub struct BgraFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixels: Arc<[u8]>,
}

impl std::fmt::Debug for BgraFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BgraFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("stride", &self.stride)
            .field("bytes", &self.pixels.len())
            .finish()
    }
}

impl BgraFrame {
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Self {
        let mut bgra = Vec::with_capacity(rgba.len());
        for px in rgba.as_chunks::<4>().0 {
            bgra.push(px[2]);
            bgra.push(px[1]);
            bgra.push(px[0]);
            bgra.push(px[3]);
        }
        Self {
            width,
            height,
            stride: width * 4,
            pixels: bgra.into(),
        }
    }

    pub fn to_rgba_vec(&self) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((self.width * self.height * 4) as usize);
        let row_bytes = (self.width * 4) as usize;
        for y in 0..self.height as usize {
            let start = y * self.stride as usize;
            let row = &self.pixels[start..start + row_bytes];
            for px in row.as_chunks::<4>().0 {
                rgba.push(px[2]);
                rgba.push(px[1]);
                rgba.push(px[0]);
                rgba.push(px[3]);
            }
        }
        rgba
    }

    pub fn pixel_at(&self, x: u32, y: u32) -> Option<Rgba8> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y * self.stride + x * 4) as usize;
        let px = self.pixels.get(idx..idx + 4)?;
        Some(Rgba8::new(px[2], px[1], px[0], px[3]))
    }
}

#[derive(Debug, Clone)]
pub struct CapturedDisplay {
    pub monitor: MonitorInfo,
    pub frame: BgraFrame,
    pub mosaic_cache: Option<Arc<BgraFrame>>,
    pub blur_cache: Option<Arc<BgraFrame>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DetectedKind {
    Window { pid: u32, title: String },
    UiControl { role: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedElement {
    pub bounds_logical: LogicalRect,
    pub display_id: DisplayId,
    pub z_order: i32,
    pub kind: DetectedKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnipPhase {
    HoverDetect,
    DragSelecting,
    Editing,
    Committing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    North,
    South,
    East,
    West,
    NorthWest,
    NorthEast,
    SouthWest,
    SouthEast,
}

impl ResizeHandle {
    pub const ALL: [ResizeHandle; 8] = [
        Self::NorthWest,
        Self::North,
        Self::NorthEast,
        Self::East,
        Self::SouthEast,
        Self::South,
        Self::SouthWest,
        Self::West,
    ];

    pub fn anchor_point(self, rect: LogicalRect) -> LogicalPoint {
        let mid_x = rect.x + rect.width * 0.5;
        let mid_y = rect.y + rect.height * 0.5;
        match self {
            Self::NorthWest => LogicalPoint::new(rect.x, rect.y),
            Self::North => LogicalPoint::new(mid_x, rect.y),
            Self::NorthEast => LogicalPoint::new(rect.right(), rect.y),
            Self::East => LogicalPoint::new(rect.right(), mid_y),
            Self::SouthEast => LogicalPoint::new(rect.right(), rect.bottom()),
            Self::South => LogicalPoint::new(mid_x, rect.bottom()),
            Self::SouthWest => LogicalPoint::new(rect.x, rect.bottom()),
            Self::West => LogicalPoint::new(rect.x, mid_y),
        }
    }
}

/// Hit test the 8 resize handles (4 corners first, then 4 edges) of an active selection rect.
pub fn hit_test_resize_handle(
    rect: LogicalRect,
    pos: LogicalPoint,
    tol: f32,
) -> Option<ResizeHandle> {
    let near_left = (pos.x - rect.x).abs() <= tol;
    let near_right = (pos.x - rect.right()).abs() <= tol;
    let near_top = (pos.y - rect.y).abs() <= tol;
    let near_bottom = (pos.y - rect.bottom()).abs() <= tol;
    let within_x = pos.x >= rect.x - tol && pos.x <= rect.right() + tol;
    let within_y = pos.y >= rect.y - tol && pos.y <= rect.bottom() + tol;

    if near_left && near_top {
        return Some(ResizeHandle::NorthWest);
    }
    if near_right && near_top {
        return Some(ResizeHandle::NorthEast);
    }
    if near_left && near_bottom {
        return Some(ResizeHandle::SouthWest);
    }
    if near_right && near_bottom {
        return Some(ResizeHandle::SouthEast);
    }
    if near_top && within_x {
        return Some(ResizeHandle::North);
    }
    if near_bottom && within_x {
        return Some(ResizeHandle::South);
    }
    if near_left && within_y {
        return Some(ResizeHandle::West);
    }
    if near_right && within_y {
        return Some(ResizeHandle::East);
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnipDragMode {
    NewSelection,
    MoveSelection,
    ResizeSelection(ResizeHandle),
    DrawAnnotation,
    MoveAnnotation,
    EraseAnnotation,
}

#[derive(Debug, Clone)]
pub struct TextDraft {
    /// Origin relative to the active selection top-left in logical pixels.
    pub origin: Vec2,
    pub content: String,
    /// Active IME preedit/composition text (e.g., Chinese Pinyin before confirmation).
    pub marked_text: Option<String>,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Debug, Clone)]
pub struct SnipSession {
    pub id: u64,
    pub phase: SnipPhase,
    pub displays: HashMap<DisplayId, CapturedDisplay>,
    pub detected_windows: Vec<DetectedElement>,
    pub active_hover_rect: Option<LogicalRect>,
    pub selection: Option<LogicalRect>,
    pub drag_anchor: Option<LogicalPoint>,
    pub drag_mode: Option<SnipDragMode>,
    pub move_initial_selection: Option<LogicalRect>,
    pub cursor_pos: LogicalPoint,
    pub color_format: ColorFormat,
    pub active_tool: Option<AnnotationTool>,
    pub current_style: AnnotationStyle,
    /// Independent per-tool annotation styles remembered across tool switches & restarts.
    pub tool_styles: BTreeMap<String, AnnotationStyle>,
    /// Next badge number dropped by `AnnotationTool::StepNumber` (`1..=99`).
    pub step_counter: u32,
    pub text_bold: bool,
    pub text_draft: Option<TextDraft>,
    pub polyline_building: bool,
    pub moving_annotation_before: Option<AnnotationItem>,
    pub annotations: AnnotationLayer,
}

impl SnipSession {
    pub fn new(
        id: u64,
        captured: Vec<CapturedDisplay>,
        detected_windows: Vec<DetectedElement>,
    ) -> Self {
        Self::new_with_tool_styles(id, captured, detected_windows, BTreeMap::new())
    }

    pub fn new_with_tool_styles(
        id: u64,
        captured: Vec<CapturedDisplay>,
        detected_windows: Vec<DetectedElement>,
        tool_styles: BTreeMap<String, AnnotationStyle>,
    ) -> Self {
        let displays = captured.into_iter().map(|d| (d.monitor.id, d)).collect();
        let initial_style = tool_styles
            .get(AnnotationTool::Rect.config_key())
            .copied()
            .unwrap_or_else(|| AnnotationStyle::default_for_tool(AnnotationTool::Rect));
        let text_bold = tool_styles
            .get(AnnotationTool::Text.config_key())
            .map(|s| s.text_bold)
            .unwrap_or(true);
        Self {
            id,
            phase: SnipPhase::HoverDetect,
            displays,
            detected_windows,
            active_hover_rect: None,
            selection: None,
            drag_anchor: None,
            drag_mode: None,
            move_initial_selection: None,
            cursor_pos: LogicalPoint::default(),
            color_format: ColorFormat::Hex,
            active_tool: None,
            current_style: initial_style,
            tool_styles,
            step_counter: 1,
            text_bold,
            text_draft: None,
            polyline_building: false,
            moving_annotation_before: None,
            annotations: AnnotationLayer::default(),
        }
    }

    pub fn style_for_tool(&self, tool: AnnotationTool) -> AnnotationStyle {
        self.tool_styles
            .get(tool.config_key())
            .copied()
            .unwrap_or_else(|| AnnotationStyle::default_for_tool(tool))
    }

    pub fn is_editing_text(&self) -> bool {
        self.text_draft.is_some()
    }

    /// Save the outgoing tool's style into `tool_styles` and restore the incoming tool's
    /// independent style so Brush, Highlighter, Rect, Arrow, Text, Spotlight never overwrite each other.
    pub fn set_active_tool(&mut self, tool: Option<AnnotationTool>) {
        self.commit_text_draft();
        self.commit_polyline_draft();
        self.annotations.selected_id = None;

        if let Some(prev) = self.active_tool
            && prev.has_persistent_style()
        {
            self.tool_styles
                .insert(prev.config_key().into(), self.current_style);
        }

        if self.active_tool == tool {
            self.active_tool = None;
        } else {
            self.active_tool = tool;
            if let Some(next) = tool
                && next.has_persistent_style()
            {
                self.current_style = self.style_for_tool(next);
                if next == AnnotationTool::Text {
                    self.text_bold = self.current_style.text_bold;
                }
            }
        }
    }

    /// Mutate the active tool's style, persist it into `tool_styles`, sync any active text draft,
    /// and restyle the selected item if `AnnotationTool::Select` is active.
    pub fn update_active_style(&mut self, f: impl FnOnce(&mut AnnotationStyle)) {
        f(&mut self.current_style);
        if let Some(tool) = self.active_tool {
            if tool.has_persistent_style() {
                self.tool_styles
                    .insert(tool.config_key().into(), self.current_style);
            }
            if tool == AnnotationTool::Text {
                self.text_bold = self.current_style.text_bold;
                if let Some(ref mut td) = self.text_draft {
                    td.bold = self.current_style.text_bold;
                    td.italic = self.current_style.text_italic;
                }
            }
            if tool == AnnotationTool::Select {
                let updated = self.current_style;
                self.restyle_selected_annotation(|st| *st = updated);
            }
        }
    }

    /// Snapshot current `tool_styles` (including the currently active tool) for atomic persistence.
    pub fn export_tool_styles(&self) -> BTreeMap<String, AnnotationStyle> {
        let mut map = self.tool_styles.clone();
        if let Some(tool) = self.active_tool
            && tool.has_persistent_style()
        {
            map.insert(tool.config_key().into(), self.current_style);
        }
        map
    }

    /// Commit any multi-vertex polyline currently being constructed.
    pub fn commit_polyline_draft(&mut self) {
        if !self.polyline_building {
            return;
        }
        self.polyline_building = false;
        if let Some(mut draft) = self.annotations.draft.take() {
            if let AnnotationGeometry::Polyline { ref mut points } = draft.geometry
                && points.len() >= 3
            {
                points.pop();
            }
            if is_non_trivial_annotation(&draft) {
                self.annotations.push_item(draft);
            }
        }
    }

    /// Delete the currently selected annotation (in Select mode), undoable via `Cmd/Ctrl+Z`.
    pub fn delete_selected_annotation(&mut self) -> bool {
        if let Some(id) = self.annotations.selected_id {
            self.annotations.remove_by_id(id)
        } else {
            false
        }
    }

    /// Restyle the currently selected annotation (e.g., changing color/stroke/opacity in Select mode).
    pub fn restyle_selected_annotation(&mut self, f: impl FnOnce(&mut AnnotationStyle)) {
        let Some(id) = self.annotations.selected_id else {
            return;
        };
        if let Some(before) = self.annotations.items.iter().find(|i| i.id == id).cloned() {
            let mut after = before.clone();
            f(&mut after.style);
            self.annotations.commit_modify(id, before, after);
        }
    }

    pub fn commit_text_draft(&mut self) {
        if let Some(mut draft) = self.text_draft.take() {
            if let Some(marked) = draft.marked_text.take() {
                draft.content.push_str(&marked);
            }
            let trimmed = draft.content.trim_end();
            if !trimmed.is_empty() {
                let mut style = self.current_style;
                style.text_bold = draft.bold;
                style.text_italic = draft.italic;
                let item = AnnotationItem {
                    id: AnnotationId(0),
                    style,
                    geometry: AnnotationGeometry::Text {
                        origin: draft.origin,
                        content: trimmed.to_string(),
                        max_width: None,
                        bold: draft.bold,
                    },
                    z_index: 0,
                };
                self.annotations.push_item(item);
            }
        }
    }

    pub fn cancel_text_draft(&mut self) {
        self.text_draft = None;
    }

    pub fn update_hover(&mut self, cursor: LogicalPoint) {
        self.cursor_pos = cursor;
        if self.polyline_building
            && let Some(sel) = self.selection
        {
            let local = Vec2::new(cursor.x - sel.x, cursor.y - sel.y);
            if let Some(ref mut draft) = self.annotations.draft
                && let AnnotationGeometry::Polyline { ref mut points } = draft.geometry
                && let Some(last) = points.last_mut()
            {
                *last = local;
            }
            return;
        }
        if self.phase != SnipPhase::HoverDetect {
            return;
        }
        self.active_hover_rect = self
            .detected_windows
            .iter()
            .filter(|el| el.bounds_logical.contains(cursor))
            .min_by_key(|el| el.z_order)
            .map(|el| el.bounds_logical);
    }

    pub fn begin_drag(&mut self, start: LogicalPoint) {
        self.cursor_pos = start;

        if self.phase == SnipPhase::Editing
            && let Some(sel) = self.selection
        {
            // When an annotation tool is active, dragging inside the selection authors annotations.
            if let Some(tool) = self.active_tool {
                if self.text_draft.is_some() {
                    self.commit_text_draft();
                }
                if sel.contains(start) {
                    let local = Vec2::new(start.x - sel.x, start.y - sel.y);
                    match tool {
                        AnnotationTool::Select => {
                            let hit = self
                                .annotations
                                .items
                                .iter()
                                .rev()
                                .find(|item| item.hit_test(local, 10.0))
                                .cloned();
                            if let Some(item) = hit {
                                self.annotations.selected_id = Some(item.id);
                                self.current_style = item.style;
                                self.moving_annotation_before = Some(item);
                                self.drag_anchor = Some(start);
                                self.drag_mode = Some(SnipDragMode::MoveAnnotation);
                            } else {
                                self.annotations.selected_id = None;
                            }
                            return;
                        }
                        AnnotationTool::StepNumber => {
                            let num = self.step_counter.clamp(1, 99);
                            self.step_counter = (num + 1).min(99);
                            let radius = (self.current_style.font_size * 0.78).clamp(11.0, 42.0);
                            let item = AnnotationItem {
                                id: AnnotationId(0),
                                style: self.current_style,
                                geometry: AnnotationGeometry::StepNumber {
                                    center: local,
                                    number: num,
                                    radius,
                                },
                                z_index: 0,
                            };
                            self.annotations.push_item(item);
                            return;
                        }
                        AnnotationTool::Polyline if self.polyline_building => {
                            if let Some(ref mut draft) = self.annotations.draft
                                && let AnnotationGeometry::Polyline { ref mut points } =
                                    draft.geometry
                            {
                                if let Some(last) = points.last_mut() {
                                    *last = local;
                                }
                                points.push(local);
                            }
                            return;
                        }
                        AnnotationTool::Text => {
                            self.text_draft = Some(TextDraft {
                                origin: local,
                                content: String::new(),
                                marked_text: None,
                                bold: self.current_style.text_bold || self.text_bold,
                                italic: self.current_style.text_italic,
                            });
                            return;
                        }
                        AnnotationTool::Eraser => {
                            self.drag_anchor = Some(start);
                            self.drag_mode = Some(SnipDragMode::EraseAnnotation);
                            self.erase_at(local);
                            return;
                        }
                        _ => {
                            self.drag_anchor = Some(start);
                            self.drag_mode = Some(SnipDragMode::DrawAnnotation);
                            self.start_annotation_draft(tool, local);
                            return;
                        }
                    }
                }
                // Clicking outside the selection while an annotation tool is active must NOT
                // accidentally wipe the selection and existing annotations.
                self.commit_polyline_draft();
                return;
            }

            // Resize handle check always takes priority over inside-selection move when no tool active.
            if self.active_tool.is_none() {
                if let Some(handle) = hit_test_resize_handle(sel, start, 8.0) {
                    self.drag_anchor = Some(start);
                    self.drag_mode = Some(SnipDragMode::ResizeSelection(handle));
                    self.move_initial_selection = Some(sel);
                    return;
                }
                if sel.contains(start) {
                    self.drag_anchor = Some(start);
                    self.drag_mode = Some(SnipDragMode::MoveSelection);
                    self.move_initial_selection = Some(sel);
                    return;
                }
            }
        }

        // Starting a fresh selection resets any previous annotations.
        self.commit_text_draft();
        self.active_tool = None;
        self.annotations = AnnotationLayer::default();
        self.phase = SnipPhase::DragSelecting;
        self.drag_anchor = Some(start);
        self.drag_mode = Some(SnipDragMode::NewSelection);
        self.move_initial_selection = None;
        self.selection = Some(LogicalRect::new(start.x, start.y, 0.0, 0.0));
    }

    pub fn update_drag(&mut self, current: LogicalPoint) {
        self.update_drag_ex(current, false);
    }

    /// Update an active selection/annotation drag. When `shift_constrained` is true, shapes snap
    /// to 1:1 Square/Circle and Arrows/Polylines snap to 45° angle increments.
    pub fn update_drag_ex(&mut self, current: LogicalPoint, shift_constrained: bool) {
        self.cursor_pos = current;
        let Some(anchor) = self.drag_anchor else {
            return;
        };
        match self.drag_mode {
            Some(SnipDragMode::MoveSelection) => {
                if let Some(initial) = self.move_initial_selection {
                    let dx = current.x - anchor.x;
                    let dy = current.y - anchor.y;
                    self.selection = Some(initial.nudge(dx, dy));
                }
            }
            Some(SnipDragMode::ResizeSelection(handle)) => {
                if let Some(initial) = self.move_initial_selection {
                    self.selection = Some(apply_resize_handle(initial, handle, current));
                }
            }
            Some(SnipDragMode::DrawAnnotation) => {
                if let Some(sel) = self.selection {
                    let local = Vec2::new(current.x - sel.x, current.y - sel.y);
                    self.update_annotation_draft(local, shift_constrained);
                }
            }
            Some(SnipDragMode::MoveAnnotation) => {
                if let Some(ref before) = self.moving_annotation_before {
                    let dx = current.x - anchor.x;
                    let dy = current.y - anchor.y;
                    let mut moved = before.clone();
                    moved.translate(dx, dy);
                    if let Some(slot) = self
                        .annotations
                        .items
                        .iter_mut()
                        .find(|item| item.id == before.id)
                    {
                        *slot = moved;
                    }
                }
            }
            Some(SnipDragMode::EraseAnnotation) => {
                if let Some(sel) = self.selection {
                    let local = Vec2::new(current.x - sel.x, current.y - sel.y);
                    self.erase_at(local);
                }
            }
            Some(SnipDragMode::NewSelection) | None => {
                self.selection = Some(LogicalRect::from_points(anchor, current));
            }
        }
    }

    pub fn finish_drag(&mut self) {
        let mode = self.drag_mode.take();
        self.drag_anchor = None;
        self.move_initial_selection = None;

        match mode {
            Some(SnipDragMode::MoveSelection) | Some(SnipDragMode::ResizeSelection(_)) => {
                self.phase = SnipPhase::Editing;
            }
            Some(SnipDragMode::DrawAnnotation) => {
                // Short click with Polyline starts multi-vertex mode; dragging commits a single line.
                let is_short_polyline_click = self.active_tool == Some(AnnotationTool::Polyline)
                    && self.annotations.draft.as_ref().is_some_and(|d| {
                        matches!(
                            &d.geometry,
                            AnnotationGeometry::Polyline { points }
                                if points.len() == 2
                                    && (points[1].x - points[0].x)
                                        .hypot(points[1].y - points[0].y)
                                        < 4.0
                        )
                    });
                if is_short_polyline_click {
                    self.polyline_building = true;
                } else if let Some(draft) = self.annotations.draft.take()
                    && is_non_trivial_annotation(&draft)
                {
                    self.annotations.push_item(draft);
                }
                self.phase = SnipPhase::Editing;
            }
            Some(SnipDragMode::MoveAnnotation) => {
                if let Some(before) = self.moving_annotation_before.take()
                    && let Some(after) = self
                        .annotations
                        .items
                        .iter()
                        .find(|item| item.id == before.id)
                        .cloned()
                {
                    self.annotations.commit_modify(before.id, before, after);
                }
                self.phase = SnipPhase::Editing;
            }
            Some(SnipDragMode::EraseAnnotation) => {
                self.phase = SnipPhase::Editing;
            }
            Some(SnipDragMode::NewSelection) | None => {
                let valid = self
                    .selection
                    .is_some_and(|r| r.width >= 2.0 && r.height >= 2.0);
                if valid {
                    self.phase = SnipPhase::Editing;
                } else if let Some(hover) = self.active_hover_rect {
                    self.selection = Some(hover);
                    self.phase = SnipPhase::Editing;
                } else {
                    self.selection = None;
                    self.phase = SnipPhase::HoverDetect;
                }
            }
        }
    }

    pub fn clear_selection(&mut self) {
        self.text_draft = None;
        self.active_tool = None;
        self.selection = None;
        self.drag_anchor = None;
        self.drag_mode = None;
        self.move_initial_selection = None;
        self.step_counter = 1;
        self.annotations = AnnotationLayer::default();
        self.phase = SnipPhase::HoverDetect;
    }

    /// Select a full rectangle directly (e.g., Cmd/Ctrl+A to capture an entire monitor).
    pub fn select_rect(&mut self, rect: LogicalRect) {
        self.commit_text_draft();
        self.selection = Some(rect);
        self.phase = SnipPhase::Editing;
    }

    pub fn nudge_selection(&mut self, dx: f32, dy: f32) {
        if let Some(sel) = self.selection {
            self.selection = Some(sel.nudge(dx, dy));
        }
    }

    /// Sample the pixel color and local physical coordinates at a global desktop logical point.
    pub fn sample_pixel_at(
        &self,
        global: LogicalPoint,
    ) -> Option<(Rgba8, PhysicalPoint, DisplayId)> {
        let disp = self
            .displays
            .values()
            .find(|d| d.monitor.logical_bounds.contains(global))?;
        let scale = disp.monitor.scale_factor.max(0.25);
        let px_x = ((global.x - disp.monitor.logical_bounds.x) * scale)
            .floor()
            .clamp(0.0, disp.frame.width.saturating_sub(1) as f32) as u32;
        let px_y = ((global.y - disp.monitor.logical_bounds.y) * scale)
            .floor()
            .clamp(0.0, disp.frame.height.saturating_sub(1) as f32) as u32;
        let color = disp.frame.pixel_at(px_x, px_y)?;
        Some((
            color,
            PhysicalPoint {
                x: px_x as i32,
                y: px_y as i32,
            },
            disp.monitor.id,
        ))
    }

    fn start_annotation_draft(&mut self, tool: AnnotationTool, local: Vec2) {
        let style = self.current_style;
        let geometry = match tool {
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
            AnnotationTool::Polyline => AnnotationGeometry::Polyline {
                points: vec![local, local],
            },
            AnnotationTool::Arrow => AnnotationGeometry::Arrow {
                start: local,
                end: local,
                head_size: (style.stroke_width * 4.2).max(14.0),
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
        self.annotations.draft = Some(AnnotationItem {
            id: AnnotationId(0),
            style,
            geometry,
            z_index: self.annotations.items.len() as u32,
        });
    }

    fn update_annotation_draft(&mut self, local: Vec2, shift_constrained: bool) {
        let Some(ref mut draft) = self.annotations.draft else {
            return;
        };
        match &mut draft.geometry {
            AnnotationGeometry::Rect { min, max, .. }
            | AnnotationGeometry::Spotlight { min, max, .. }
            | AnnotationGeometry::RedactRect { min, max, .. } => {
                *max = if shift_constrained {
                    constrain_point_square(*min, local)
                } else {
                    local
                };
            }
            AnnotationGeometry::Ellipse { center, radii } => {
                if let (Some(anchor), Some(sel)) = (self.drag_anchor, self.selection) {
                    let start = Vec2::new(anchor.x - sel.x, anchor.y - sel.y);
                    let end = if shift_constrained {
                        constrain_point_square(start, local)
                    } else {
                        local
                    };
                    *center = Vec2::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5);
                    *radii =
                        Vec2::new((end.x - start.x).abs() * 0.5, (end.y - start.y).abs() * 0.5);
                }
            }
            AnnotationGeometry::Polyline { points } => {
                let target = if shift_constrained && points.len() >= 2 {
                    snap_point_45_deg(points[points.len() - 2], local)
                } else {
                    local
                };
                if let Some(last) = points.last_mut() {
                    *last = target;
                }
            }
            AnnotationGeometry::Arrow { start, end, .. } => {
                *end = if shift_constrained {
                    snap_point_45_deg(*start, local)
                } else {
                    local
                };
            }
            AnnotationGeometry::Freehand { points, .. } => {
                let should_push = points
                    .last()
                    .is_none_or(|p| (p.pos.x - local.x).hypot(p.pos.y - local.y) >= 2.0);
                if should_push {
                    points.push(StrokePoint {
                        pos: local,
                        pressure: 1.0,
                    });
                }
            }
            AnnotationGeometry::Mosaic { strokes, .. }
            | AnnotationGeometry::GaussianBlur { strokes, .. } => {
                let should_push = strokes
                    .last()
                    .is_none_or(|p| (p.x - local.x).hypot(p.y - local.y) >= 2.0);
                if should_push {
                    strokes.push(local);
                }
            }
            AnnotationGeometry::Text { .. }
            | AnnotationGeometry::StepNumber { .. }
            | AnnotationGeometry::AnnotationEraser { .. } => {}
        }
    }

    fn erase_at(&mut self, local: Vec2) {
        let hit_id = self
            .annotations
            .items
            .iter()
            .rev()
            .find(|item| item.hit_test(local, 10.0))
            .map(|item| item.id);
        if let Some(id) = hit_id {
            self.annotations.remove_by_id(id);
        }
    }
}

fn apply_resize_handle(
    initial: LogicalRect,
    handle: ResizeHandle,
    cursor: LogicalPoint,
) -> LogicalRect {
    let mut x0 = initial.x;
    let mut y0 = initial.y;
    let mut x1 = initial.right();
    let mut y1 = initial.bottom();

    match handle {
        ResizeHandle::North => y0 = cursor.y,
        ResizeHandle::South => y1 = cursor.y,
        ResizeHandle::West => x0 = cursor.x,
        ResizeHandle::East => x1 = cursor.x,
        ResizeHandle::NorthWest => {
            x0 = cursor.x;
            y0 = cursor.y;
        }
        ResizeHandle::NorthEast => {
            x1 = cursor.x;
            y0 = cursor.y;
        }
        ResizeHandle::SouthWest => {
            x0 = cursor.x;
            y1 = cursor.y;
        }
        ResizeHandle::SouthEast => {
            x1 = cursor.x;
            y1 = cursor.y;
        }
    }

    let min_x = x0.min(x1);
    let min_y = y0.min(y1);
    let width = (x1 - x0).abs().max(4.0);
    let height = (y1 - y0).abs().max(4.0);
    LogicalRect::new(min_x, min_y, width, height)
}

fn is_non_trivial_annotation(item: &AnnotationItem) -> bool {
    match &item.geometry {
        AnnotationGeometry::Rect { min, max, .. }
        | AnnotationGeometry::Spotlight { min, max, .. }
        | AnnotationGeometry::RedactRect { min, max, .. } => {
            (max.x - min.x).abs() >= 2.0 || (max.y - min.y).abs() >= 2.0
        }
        AnnotationGeometry::Ellipse { radii, .. } => radii.x >= 2.0 || radii.y >= 2.0,
        AnnotationGeometry::Polyline { points } => {
            points.len() >= 2 && (points[0].x - points[1].x).hypot(points[0].y - points[1].y) >= 2.0
        }
        AnnotationGeometry::Arrow { start, end, .. } => {
            (end.x - start.x).hypot(end.y - start.y) >= 3.0
        }
        AnnotationGeometry::Freehand { points, .. } => !points.is_empty(),
        AnnotationGeometry::Mosaic { strokes, .. }
        | AnnotationGeometry::GaussianBlur { strokes, .. } => !strokes.is_empty(),
        AnnotationGeometry::Text { content, .. } => !content.trim().is_empty(),
        AnnotationGeometry::StepNumber { .. } => true,
        AnnotationGeometry::AnnotationEraser { points, .. } => !points.is_empty(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnipHistoryEntry {
    pub id: u64,
    pub created_at_ms: i64,
    pub image_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub selection: LogicalRect,
    pub annotations: Vec<AnnotationItem>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizes_selection_from_corner_and_edge_handles() {
        let sel = LogicalRect::new(100.0, 100.0, 200.0, 150.0);
        assert_eq!(
            hit_test_resize_handle(sel, LogicalPoint::new(100.0, 100.0), 8.0),
            Some(ResizeHandle::NorthWest)
        );
        assert_eq!(
            hit_test_resize_handle(sel, LogicalPoint::new(300.0, 175.0), 8.0),
            Some(ResizeHandle::East)
        );
        let resized = apply_resize_handle(
            sel,
            ResizeHandle::SouthEast,
            LogicalPoint::new(350.0, 300.0),
        );
        assert_eq!(resized, LogicalRect::new(100.0, 100.0, 250.0, 200.0));
    }

    #[test]
    fn draws_and_erases_annotation_with_undo() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(10.0, 10.0, 300.0, 200.0));
        session.phase = SnipPhase::Editing;
        session.set_active_tool(Some(AnnotationTool::Rect));

        session.begin_drag(LogicalPoint::new(30.0, 30.0));
        session.update_drag(LogicalPoint::new(130.0, 110.0));
        session.finish_drag();
        assert_eq!(session.annotations.items.len(), 1);

        // Erase by hitting the rectangle border
        session.set_active_tool(Some(AnnotationTool::Eraser));
        session.begin_drag(LogicalPoint::new(30.0, 60.0));
        session.finish_drag();
        assert!(session.annotations.items.is_empty());

        // Undo restores the erased annotation
        assert!(session.annotations.undo());
        assert_eq!(session.annotations.items.len(), 1);
    }

    #[test]
    fn clicking_outside_selection_with_active_tool_preserves_annotations() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(100.0, 100.0, 200.0, 150.0));
        session.phase = SnipPhase::Editing;
        session.set_active_tool(Some(AnnotationTool::Rect));

        session.begin_drag(LogicalPoint::new(120.0, 120.0));
        session.update_drag(LogicalPoint::new(180.0, 170.0));
        session.finish_drag();
        assert_eq!(session.annotations.items.len(), 1);

        // Stray click outside selection while Rect tool is active must preserve selection & annotations.
        session.begin_drag(LogicalPoint::new(20.0, 20.0));
        session.finish_drag();
        assert_eq!(
            session.selection,
            Some(LogicalRect::new(100.0, 100.0, 200.0, 150.0))
        );
        assert_eq!(session.annotations.items.len(), 1);
    }

    #[test]
    fn step_number_multi_vertex_polyline_and_select_drag_with_undo() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(0.0, 0.0, 400.0, 300.0));
        session.phase = SnipPhase::Editing;

        // Drop 2 sequential step badges: ① and ②
        session.set_active_tool(Some(AnnotationTool::StepNumber));
        session.begin_drag(LogicalPoint::new(50.0, 50.0));
        session.finish_drag();
        session.begin_drag(LogicalPoint::new(120.0, 50.0));
        session.finish_drag();
        assert_eq!(session.annotations.items.len(), 2);
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::StepNumber { number: 1, .. }
        ));
        assert!(matches!(
            session.annotations.items[1].geometry,
            AnnotationGeometry::StepNumber { number: 2, .. }
        ));

        // Multi-vertex polyline via short clicks + hover + commit
        session.set_active_tool(Some(AnnotationTool::Polyline));
        session.begin_drag(LogicalPoint::new(20.0, 100.0));
        session.finish_drag();
        assert!(session.polyline_building);
        session.update_hover(LogicalPoint::new(80.0, 140.0));
        session.begin_drag(LogicalPoint::new(80.0, 140.0));
        session.finish_drag();
        session.update_hover(LogicalPoint::new(160.0, 110.0));
        session.begin_drag(LogicalPoint::new(160.0, 110.0));
        session.finish_drag();
        session.commit_polyline_draft();
        assert!(!session.polyline_building);
        assert_eq!(session.annotations.items.len(), 3);
        assert!(matches!(
            &session.annotations.items[2].geometry,
            AnnotationGeometry::Polyline { points } if points.len() == 3
        ));

        // Select and drag step badge ① by (+30, +40), then undo back to (50, 50)
        session.set_active_tool(Some(AnnotationTool::Select));
        session.begin_drag(LogicalPoint::new(50.0, 50.0));
        session.update_drag(LogicalPoint::new(80.0, 90.0));
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::StepNumber { center, .. }
                if (center.x - 80.0).abs() < 1e-3 && (center.y - 90.0).abs() < 1e-3
        ));
        assert!(session.annotations.undo());
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::StepNumber { center, .. }
                if (center.x - 50.0).abs() < 1e-3 && (center.y - 50.0).abs() < 1e-3
        ));
    }

    #[test]
    fn per_tool_styles_stay_independent_and_shift_constrains_shapes() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(0.0, 0.0, 400.0, 300.0));
        session.phase = SnipPhase::Editing;

        // Configure Rect to Blue 8px
        session.set_active_tool(Some(AnnotationTool::Rect));
        session.update_active_style(|s| {
            s.color = Rgba8::rgb(59, 130, 246);
            s.stroke_width = 8.0;
        });

        // Switch to Brush -> configure to Green 5px
        session.set_active_tool(Some(AnnotationTool::Brush));
        session.update_active_style(|s| {
            s.color = Rgba8::rgb(34, 197, 94);
            s.stroke_width = 5.0;
        });

        // Switch back to Rect -> must restore Blue 8px!
        session.set_active_tool(Some(AnnotationTool::Rect));
        assert_eq!(session.current_style.color, Rgba8::rgb(59, 130, 246));
        assert!((session.current_style.stroke_width - 8.0).abs() < 1e-4);

        // Shift-constrained Rect draws a perfect square
        session.begin_drag(LogicalPoint::new(20.0, 20.0));
        session.update_drag_ex(LogicalPoint::new(120.0, 60.0), true);
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::Rect { min, max, .. }
                if ((max.x - min.x) - 100.0).abs() < 1e-3 && ((max.y - min.y) - 100.0).abs() < 1e-3
        ));

        // Spotlight drafts cleanly and preserves its own opacity
        session.set_active_tool(Some(AnnotationTool::Spotlight));
        session.begin_drag(LogicalPoint::new(40.0, 40.0));
        session.update_drag_ex(LogicalPoint::new(180.0, 140.0), false);
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[1].geometry,
            AnnotationGeometry::Spotlight { .. }
        ));

        let exported = session.export_tool_styles();
        assert_eq!(exported["rect"].color, Rgba8::rgb(59, 130, 246));
        assert_eq!(exported["brush"].color, Rgba8::rgb(34, 197, 94));
    }

    #[test]
    fn mosaic_tool_defaults_to_smooth_blur_brush_and_supports_rect_and_pixelate() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(0.0, 0.0, 400.0, 300.0));
        session.phase = SnipPhase::Editing;

        // Default Mosaic tool uses smooth Gaussian Blur + 18px brush diameter
        session.set_active_tool(Some(AnnotationTool::Mosaic));
        assert_eq!(session.current_style.mosaic_effect, MosaicEffect::Blur);
        assert_eq!(session.current_style.mosaic_shape, MosaicShape::Brush);
        assert!((session.current_style.stroke_width - 18.0).abs() < 1e-4);

        session.begin_drag(LogicalPoint::new(20.0, 40.0));
        session.update_drag(LogicalPoint::new(120.0, 40.0));
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::GaussianBlur { brush_radius, .. } if (brush_radius - 9.0).abs() < 1e-4
        ));

        // Switch to Rectangle shape + Shift square constraint -> drafts RedactRect
        session.update_active_style(|st| st.mosaic_shape = MosaicShape::Rect);
        session.begin_drag(LogicalPoint::new(50.0, 80.0));
        session.update_drag_ex(LogicalPoint::new(130.0, 110.0), true);
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[1].geometry,
            AnnotationGeometry::RedactRect { min, max, effect: MosaicEffect::Blur, .. }
                if ((max.x - min.x) - 80.0).abs() < 1e-3 && ((max.y - min.y) - 80.0).abs() < 1e-3
        ));

        // Switch to Pixelate + Brush -> drafts Mosaic
        session.update_active_style(|st| {
            st.mosaic_effect = MosaicEffect::Pixelate;
            st.mosaic_shape = MosaicShape::Brush;
        });
        session.begin_drag(LogicalPoint::new(20.0, 200.0));
        session.update_drag(LogicalPoint::new(90.0, 200.0));
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[2].geometry,
            AnnotationGeometry::Mosaic { block_size: 5, .. }
        ));
    }
}
