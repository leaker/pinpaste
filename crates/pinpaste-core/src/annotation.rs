use serde::{Deserialize, Serialize};

use crate::color::Rgba8;
use crate::geometry::Vec2;

/// Family name of the embedded digits-only (`0`-`9`) symmetric monospace font used for step badges.
pub const STEP_BADGE_FONT_FAMILY: &str = "PinPasteDigits";

/// Subsetted SIL OFL 1.1 digits-only (`U+0030-U+0039`, < 3 KB) bold monospace TTF with
/// mathematically centered horizontal & vertical digit metrics across all platforms.
pub const STEP_BADGE_FONT_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/PinPasteDigits-Bold.ttf");

/// Compute balanced badge font size for single-digit (`1..9`) vs multi-digit (`10..99`) step numbers.
pub fn step_badge_font_size(radius: f32, number: u32) -> f32 {
    let r = radius.max(8.0);
    if number >= 10 {
        (r * 0.96).max(9.0)
    } else {
        (r * 1.18).max(10.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AnnotationId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AnnotationTool {
    Select,
    Rect,
    Ellipse,
    Polyline,
    Arrow,
    Brush,
    Highlighter,
    Spotlight,
    Text,
    StepNumber,
    Mosaic,
    GaussianBlur,
    Eraser,
}

impl AnnotationTool {
    /// Stable TOML config key used for per-tool persisted style presets.
    pub const fn config_key(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Rect => "rect",
            Self::Ellipse => "ellipse",
            Self::Polyline => "polyline",
            Self::Arrow => "arrow",
            Self::Brush => "brush",
            Self::Highlighter => "highlighter",
            Self::Spotlight => "spotlight",
            Self::Text => "text",
            Self::StepNumber => "step_number",
            Self::Mosaic => "mosaic",
            Self::GaussianBlur => "blur",
            Self::Eraser => "eraser",
        }
    }

    /// Whether this tool persists its own independent style preset in `config.toml`.
    pub const fn has_persistent_style(self) -> bool {
        !matches!(self, Self::Select | Self::Eraser)
    }

    /// Whether this tool uses two independent colors (stroke/text + fill/background).
    pub const fn supports_dual_color(self) -> bool {
        matches!(self, Self::Rect | Self::Ellipse | Self::Text)
    }
}

/// How a shape's stroke sits relative to its bounding contour.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StrokeAlign {
    #[default]
    Center,
    Inside,
    Outside,
}

/// Stroke line continuity for shapes, lines, and arrows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StrokeDash {
    #[default]
    Solid,
    Dashed,
}

/// Fill / stroke combination for closed shapes (`Rect`, `Ellipse`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeFillMode {
    #[default]
    Hollow,
    Filled,
    StrokeAndFill,
}

/// Visual head/shaft style for `AnnotationTool::Arrow`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrowStyle {
    #[default]
    Single,
    Double,
    Tapered,
}

/// Optional pill background behind text annotations for readability over busy screenshots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextBackground {
    #[default]
    None,
    Filled,
    Bordered,
}

/// Visual redaction style for the unified Mosaic tool (Snipaste-aligned: smooth Blur default).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MosaicEffect {
    #[default]
    Blur,
    Pixelate,
}

/// Drawing shape for the unified Mosaic tool: freehand Brush or crisp Rectangle region.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MosaicShape {
    #[default]
    Brush,
    Rect,
}

fn default_stroke_color() -> Rgba8 {
    Rgba8::rgb(239, 68, 68)
}

fn default_fill_color() -> Rgba8 {
    Rgba8::new(239, 68, 68, 255)
}

fn default_stroke_width() -> f32 {
    3.0
}

fn default_opacity() -> f32 {
    1.0
}

fn default_font_size() -> f32 {
    18.0
}

fn default_mosaic_block_size() -> u32 {
    5
}

fn default_blur_sigma() -> f32 {
    4.0
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnnotationStyle {
    /// Primary stroke / brush / arrow / text foreground color.
    #[serde(default = "default_stroke_color")]
    pub color: Rgba8,
    /// Independent fill / text pill background color.
    #[serde(default = "default_fill_color")]
    pub fill_color: Rgba8,
    #[serde(default = "default_stroke_width")]
    pub stroke_width: f32,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    /// Legacy compatibility flag kept in sync with `fill_mode` (`Filled`).
    #[serde(default)]
    pub filled: bool,
    #[serde(default)]
    pub fill_mode: ShapeFillMode,
    #[serde(default)]
    pub stroke_align: StrokeAlign,
    #[serde(default)]
    pub stroke_dash: StrokeDash,
    #[serde(default)]
    pub corner_radius: f32,
    #[serde(default)]
    pub arrow_style: ArrowStyle,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default)]
    pub text_bold: bool,
    #[serde(default)]
    pub text_italic: bool,
    #[serde(default)]
    pub text_bg: TextBackground,
    #[serde(default)]
    pub mosaic_effect: MosaicEffect,
    #[serde(default)]
    pub mosaic_shape: MosaicShape,
    #[serde(default = "default_mosaic_block_size")]
    pub mosaic_block_size: u32,
    #[serde(default = "default_blur_sigma")]
    pub blur_sigma: f32,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            color: default_stroke_color(),
            fill_color: default_fill_color(),
            stroke_width: default_stroke_width(),
            opacity: default_opacity(),
            filled: false,
            fill_mode: ShapeFillMode::Hollow,
            stroke_align: StrokeAlign::Center,
            stroke_dash: StrokeDash::Solid,
            corner_radius: 0.0,
            arrow_style: ArrowStyle::Single,
            font_size: default_font_size(),
            text_bold: false,
            text_italic: false,
            text_bg: TextBackground::None,
            mosaic_effect: MosaicEffect::Blur,
            mosaic_shape: MosaicShape::Brush,
            mosaic_block_size: default_mosaic_block_size(),
            blur_sigma: default_blur_sigma(),
        }
    }
}

impl AnnotationStyle {
    /// Curated studio default preset tailored for each individual annotation tool.
    pub fn default_for_tool(tool: AnnotationTool) -> Self {
        match tool {
            AnnotationTool::Rect => Self {
                color: Rgba8::rgb(239, 68, 68),
                fill_color: Rgba8::rgb(24, 24, 27),
                stroke_width: 3.0,
                stroke_align: StrokeAlign::Outside,
                corner_radius: 4.0,
                ..Self::default()
            },
            AnnotationTool::Ellipse => Self {
                color: Rgba8::rgb(239, 68, 68),
                fill_color: Rgba8::rgb(24, 24, 27),
                stroke_width: 3.0,
                stroke_align: StrokeAlign::Center,
                ..Self::default()
            },
            AnnotationTool::Arrow => Self {
                color: Rgba8::rgb(239, 68, 68),
                stroke_width: 4.0,
                arrow_style: ArrowStyle::Tapered,
                ..Self::default()
            },
            AnnotationTool::Polyline => Self {
                color: Rgba8::rgb(59, 130, 246),
                stroke_width: 3.0,
                ..Self::default()
            },
            AnnotationTool::Brush => Self {
                color: Rgba8::rgb(239, 68, 68),
                stroke_width: 4.0,
                ..Self::default()
            },
            AnnotationTool::Highlighter => Self {
                color: Rgba8::rgb(234, 179, 8), // Studio Amber-Yellow marker
                stroke_width: 14.0,
                opacity: 0.45,
                ..Self::default()
            },
            AnnotationTool::Spotlight => Self {
                color: Rgba8::rgb(24, 24, 27), // Neutral charcoal dim backdrop
                opacity: 0.58,
                corner_radius: 6.0,
                stroke_width: 2.0,
                ..Self::default()
            },
            AnnotationTool::StepNumber => Self {
                color: Rgba8::rgb(239, 68, 68),
                font_size: 18.0,
                ..Self::default()
            },
            AnnotationTool::Text => Self {
                color: Rgba8::rgb(248, 250, 252),
                fill_color: Rgba8::rgb(239, 68, 68),
                font_size: 18.0,
                text_bold: true,
                text_bg: TextBackground::Filled,
                ..Self::default()
            },
            AnnotationTool::Mosaic => Self {
                // Snipaste-aligned default: silky-smooth Gaussian Blur brush sized to ~1 text line.
                stroke_width: 18.0,
                mosaic_effect: MosaicEffect::Blur,
                mosaic_shape: MosaicShape::Brush,
                blur_sigma: 4.0,
                mosaic_block_size: 5,
                ..Self::default()
            },
            AnnotationTool::GaussianBlur => Self {
                stroke_width: 18.0,
                mosaic_effect: MosaicEffect::Blur,
                mosaic_shape: MosaicShape::Brush,
                blur_sigma: 4.0,
                ..Self::default()
            },
            AnnotationTool::Select | AnnotationTool::Eraser => Self::default(),
        }
    }

    /// Resolve fill mode while preserving backwards compatibility with legacy `filled: true`.
    pub fn effective_fill_mode(&self) -> ShapeFillMode {
        if self.fill_mode == ShapeFillMode::Hollow && self.filled {
            ShapeFillMode::Filled
        } else {
            self.fill_mode
        }
    }

    /// Resolve the fill color (honoring legacy `filled: true` items that only set `color`).
    pub fn effective_fill_color(&self) -> Rgba8 {
        if self.fill_mode == ShapeFillMode::Hollow && self.filled {
            self.color
        } else {
            self.fill_color
        }
    }

    pub fn has_fill(&self) -> bool {
        matches!(
            self.effective_fill_mode(),
            ShapeFillMode::Filled | ShapeFillMode::StrokeAndFill
        )
    }

    pub fn has_stroke(&self) -> bool {
        matches!(
            self.effective_fill_mode(),
            ShapeFillMode::Hollow | ShapeFillMode::StrokeAndFill
        )
    }

    pub fn set_fill_mode(&mut self, mode: ShapeFillMode) {
        self.fill_mode = mode;
        self.filled = mode == ShapeFillMode::Filled;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StrokePoint {
    pub pos: Vec2,
    pub pressure: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnnotationGeometry {
    Rect {
        min: Vec2,
        max: Vec2,
        corner_radius: f32,
    },
    Ellipse {
        center: Vec2,
        radii: Vec2,
    },
    Polyline {
        points: Vec<Vec2>,
    },
    Arrow {
        start: Vec2,
        end: Vec2,
        head_size: f32,
    },
    Freehand {
        points: Vec<StrokePoint>,
        is_highlighter: bool,
    },
    Spotlight {
        min: Vec2,
        max: Vec2,
        corner_radius: f32,
    },
    Text {
        origin: Vec2,
        content: String,
        max_width: Option<f32>,
        bold: bool,
    },
    StepNumber {
        center: Vec2,
        number: u32,
        radius: f32,
    },
    Mosaic {
        strokes: Vec<Vec2>,
        brush_radius: f32,
        block_size: u32,
    },
    GaussianBlur {
        strokes: Vec<Vec2>,
        brush_radius: f32,
        sigma: f32,
    },
    RedactRect {
        min: Vec2,
        max: Vec2,
        effect: MosaicEffect,
        block_size: u32,
        sigma: f32,
    },
    AnnotationEraser {
        points: Vec<Vec2>,
        radius: f32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationItem {
    pub id: AnnotationId,
    pub style: AnnotationStyle,
    pub geometry: AnnotationGeometry,
    pub z_index: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationCommand {
    Add(AnnotationItem),
    Remove {
        index: usize,
        item: AnnotationItem,
    },
    Modify {
        id: AnnotationId,
        before: AnnotationItem,
        after: AnnotationItem,
    },
    ClearAll {
        previous: Vec<AnnotationItem>,
    },
}

/// Non-destructive vector annotation layer with incremental undo/redo command stack.
#[derive(Debug, Default, Clone)]
pub struct AnnotationLayer {
    next_id: u64,
    pub items: Vec<AnnotationItem>,
    pub draft: Option<AnnotationItem>,
    pub selected_id: Option<AnnotationId>,
    undo_stack: Vec<AnnotationCommand>,
    redo_stack: Vec<AnnotationCommand>,
}

impl AnnotationLayer {
    pub fn allocate_id(&mut self) -> AnnotationId {
        self.next_id += 1;
        AnnotationId(self.next_id)
    }

    pub fn push_item(&mut self, mut item: AnnotationItem) {
        if item.id.0 == 0 {
            item.id = self.allocate_id();
        }
        item.z_index = self.items.len() as u32;
        self.items.push(item.clone());
        self.undo_stack.push(AnnotationCommand::Add(item));
        self.redo_stack.clear();
    }

    pub fn remove_by_id(&mut self, id: AnnotationId) -> bool {
        if let Some(index) = self.items.iter().position(|item| item.id == id) {
            let item = self.items.remove(index);
            self.undo_stack
                .push(AnnotationCommand::Remove { index, item });
            self.redo_stack.clear();
            if self.selected_id == Some(id) {
                self.selected_id = None;
            }
            true
        } else {
            false
        }
    }

    /// Record an undoable modification (e.g., dragging or restyling a selected annotation).
    pub fn commit_modify(
        &mut self,
        id: AnnotationId,
        before: AnnotationItem,
        after: AnnotationItem,
    ) {
        if before == after {
            return;
        }
        if let Some(slot) = self.items.iter_mut().find(|item| item.id == id) {
            *slot = after.clone();
            self.undo_stack
                .push(AnnotationCommand::Modify { id, before, after });
            self.redo_stack.clear();
        }
    }

    /// Return the next sequential badge number (`1, 2, 3...`) for `AnnotationTool::StepNumber`.
    pub fn next_step_number(&self) -> u32 {
        self.items
            .iter()
            .filter_map(|item| match item.geometry {
                AnnotationGeometry::StepNumber { number, .. } => Some(number),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1
    }

    pub fn clear(&mut self) {
        if self.items.is_empty() {
            return;
        }
        let previous = std::mem::take(&mut self.items);
        self.selected_id = None;
        self.undo_stack
            .push(AnnotationCommand::ClearAll { previous });
        self.redo_stack.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(cmd) = self.undo_stack.pop() else {
            return false;
        };
        match &cmd {
            AnnotationCommand::Add(item) => {
                if let Some(pos) = self.items.iter().rposition(|i| i.id == item.id) {
                    self.items.remove(pos);
                }
            }
            AnnotationCommand::Remove { index, item } => {
                let idx = (*index).min(self.items.len());
                self.items.insert(idx, item.clone());
            }
            AnnotationCommand::Modify { id, before, .. } => {
                if let Some(slot) = self.items.iter_mut().find(|i| i.id == *id) {
                    *slot = before.clone();
                }
            }
            AnnotationCommand::ClearAll { previous } => {
                self.items = previous.clone();
            }
        }
        self.redo_stack.push(cmd);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(cmd) = self.redo_stack.pop() else {
            return false;
        };
        match &cmd {
            AnnotationCommand::Add(item) => {
                self.items.push(item.clone());
            }
            AnnotationCommand::Remove { index, .. } => {
                if *index < self.items.len() {
                    self.items.remove(*index);
                }
            }
            AnnotationCommand::Modify { id, after, .. } => {
                if let Some(slot) = self.items.iter_mut().find(|i| i.id == *id) {
                    *slot = after.clone();
                }
            }
            AnnotationCommand::ClearAll { .. } => {
                self.items.clear();
            }
        }
        self.undo_stack.push(cmd);
        true
    }
}

/// Adjust a normalized rectangle `(x0, y0, x1, y1, corner_radius)` so a centered stroke of
/// `stroke_width` renders strictly Inside, Center, or Outside the original contour.
pub fn adjusted_rect_for_align(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    corner_radius: f32,
    stroke_width: f32,
    align: StrokeAlign,
) -> Option<(f32, f32, f32, f32, f32)> {
    let half = stroke_width.max(1.0) * 0.5;
    let delta = match align {
        StrokeAlign::Center => 0.0,
        StrokeAlign::Inside => half,
        StrokeAlign::Outside => -half,
    };
    let ax0 = x0 + delta;
    let ay0 = y0 + delta;
    let ax1 = x1 - delta;
    let ay1 = y1 - delta;
    let w = ax1 - ax0;
    let h = ay1 - ay0;
    if w < 0.5 || h < 0.5 {
        return None;
    }
    let max_r = (w * 0.5).min(h * 0.5);
    let adjusted_r = if corner_radius <= 0.0 {
        0.0
    } else {
        (corner_radius - delta).clamp(0.0, max_r)
    };
    Some((ax0, ay0, ax1, ay1, adjusted_r))
}

/// Adjust ellipse radii `(rx, ry)` for Inside / Center / Outside stroke alignment.
pub fn adjusted_ellipse_for_align(
    radii: Vec2,
    stroke_width: f32,
    align: StrokeAlign,
) -> Option<Vec2> {
    let half = stroke_width.max(1.0) * 0.5;
    let delta = match align {
        StrokeAlign::Center => 0.0,
        StrokeAlign::Inside => -half,
        StrokeAlign::Outside => half,
    };
    let rx = radii.x.abs() + delta;
    let ry = radii.y.abs() + delta;
    if rx < 0.5 || ry < 0.5 {
        return None;
    }
    Some(Vec2::new(rx, ry))
}

/// Sample polygon vertices along a rounded rectangle (shared between GPUI live preview and dash math).
pub fn rounded_rect_points(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    corner_radius: f32,
    corner_segments: usize,
) -> Vec<Vec2> {
    let w = (x1 - x0).max(0.0);
    let h = (y1 - y0).max(0.0);
    let r = corner_radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    if r < 0.5 {
        return vec![
            Vec2::new(x0, y0),
            Vec2::new(x1, y0),
            Vec2::new(x1, y1),
            Vec2::new(x0, y1),
        ];
    }
    let segs = corner_segments.max(4);
    let mut pts = Vec::with_capacity((segs + 1) * 4);
    let corners = [
        (x1 - r, y0 + r, -std::f32::consts::FRAC_PI_2, 0.0),
        (x1 - r, y1 - r, 0.0, std::f32::consts::FRAC_PI_2),
        (
            x0 + r,
            y1 - r,
            std::f32::consts::FRAC_PI_2,
            std::f32::consts::PI,
        ),
        (
            x0 + r,
            y0 + r,
            std::f32::consts::PI,
            std::f32::consts::PI * 1.5,
        ),
    ];
    for (cx, cy, start_a, end_a) in corners {
        for i in 0..=segs {
            let t = i as f32 / segs as f32;
            let a = start_a + (end_a - start_a) * t;
            pts.push(Vec2::new(cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    pts
}

/// Split an open or closed polyline into dash sub-polylines (`dash_len` on, `gap_len` off)
/// so GPUI live preview matches `tiny-skia` dashed strokes identically.
pub fn dash_polyline(points: &[Vec2], closed: bool, dash_len: f32, gap_len: f32) -> Vec<Vec<Vec2>> {
    if points.len() < 2 {
        return Vec::new();
    }
    let dash = dash_len.max(2.0);
    let gap = gap_len.max(2.0);
    let mut out: Vec<Vec<Vec2>> = Vec::new();
    let mut current: Vec<Vec2> = Vec::new();
    let mut drawing = true;
    let mut remaining = dash;

    let edge_count = if closed {
        points.len()
    } else {
        points.len() - 1
    };
    for idx in 0..edge_count {
        let a = points[idx];
        let b = points[(idx + 1) % points.len()];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let seg_len = dx.hypot(dy);
        if seg_len < 1e-4 {
            continue;
        }
        let mut walked = 0.0_f32;
        while walked < seg_len - 1e-4 {
            let step = remaining.min(seg_len - walked);
            let t0 = walked / seg_len;
            let t1 = (walked + step) / seg_len;
            let p0 = Vec2::new(a.x + dx * t0, a.y + dy * t0);
            let p1 = Vec2::new(a.x + dx * t1, a.y + dy * t1);

            if drawing {
                if current.is_empty() {
                    current.push(p0);
                }
                current.push(p1);
            }

            walked += step;
            remaining -= step;
            if remaining <= 1e-4 {
                if drawing && current.len() >= 2 {
                    out.push(std::mem::take(&mut current));
                }
                drawing = !drawing;
                remaining = if drawing { dash } else { gap };
            }
        }
    }
    if drawing && current.len() >= 2 {
        out.push(current);
    }
    out
}

/// Shared arrow head geometry calculation so GPUI live preview and tiny-skia export match exactly.
pub fn compute_arrow_head(start: Vec2, end: Vec2, head_size: f32) -> Option<[Vec2; 3]> {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return None;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    let wing_back = head_size.min(len * 0.85);
    let wing_half_width = wing_back * 0.45;
    let left = Vec2::new(
        end.x - ux * wing_back + px * wing_half_width,
        end.y - uy * wing_back + py * wing_half_width,
    );
    let right = Vec2::new(
        end.x - ux * wing_back - px * wing_half_width,
        end.y - uy * wing_back - py * wing_half_width,
    );
    Some([end, left, right])
}

/// Compute a 7-vertex solid tapered emphasis arrow polygon (Snipaste/CleanShot signature arrow).
pub fn compute_tapered_arrow_polygon(
    start: Vec2,
    end: Vec2,
    stroke_width: f32,
    head_size: f32,
) -> Option<[Vec2; 7]> {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = dx.hypot(dy);
    if len < 3.0 {
        return None;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    let head_len = head_size.max(stroke_width * 3.8).min(len * 0.65);
    let head_half_w = (head_len * 0.48).max(stroke_width * 1.8);
    let neck_half_w = (stroke_width * 0.68).max(2.0).min(head_half_w * 0.55);
    let tail_half_w = (stroke_width * 0.16).max(0.75);
    let neck_dist = (len - head_len * 0.86).max(0.0);

    let neck = Vec2::new(start.x + ux * neck_dist, start.y + uy * neck_dist);
    let head_base = Vec2::new(end.x - ux * head_len, end.y - uy * head_len);

    Some([
        Vec2::new(start.x + px * tail_half_w, start.y + py * tail_half_w),
        Vec2::new(neck.x + px * neck_half_w, neck.y + py * neck_half_w),
        Vec2::new(
            head_base.x + px * head_half_w,
            head_base.y + py * head_half_w,
        ),
        end,
        Vec2::new(
            head_base.x - px * head_half_w,
            head_base.y - py * head_half_w,
        ),
        Vec2::new(neck.x - px * neck_half_w, neck.y - py * neck_half_w),
        Vec2::new(start.x - px * tail_half_w, start.y - py * tail_half_w),
    ])
}

/// Snap an endpoint relative to `start` onto the nearest 45° angle ray (for Shift-constrained lines/arrows).
pub fn snap_point_45_deg(start: Vec2, current: Vec2) -> Vec2 {
    let dx = current.x - start.x;
    let dy = current.y - start.y;
    let len = dx.hypot(dy);
    if len < 1e-3 {
        return current;
    }
    let angle = dy.atan2(dx);
    let step = std::f32::consts::FRAC_PI_4;
    let snapped = (angle / step).round() * step;
    Vec2::new(start.x + len * snapped.cos(), start.y + len * snapped.sin())
}

/// Constrain a dragged rectangle corner to a 1:1 square anchored at `start` (for Shift-constrained Rect/Ellipse/Spotlight).
pub fn constrain_point_square(start: Vec2, current: Vec2) -> Vec2 {
    let dx = current.x - start.x;
    let dy = current.y - start.y;
    let side = dx.abs().max(dy.abs());
    Vec2::new(
        start.x + side * if dx < 0.0 { -1.0 } else { 1.0 },
        start.y + side * if dy < 0.0 { -1.0 } else { 1.0 },
    )
}

/// Sample polygon vertices along an ellipse so GPUI live preview matches offscreen rendering.
pub fn ellipse_points(center: Vec2, radii: Vec2, segments: usize) -> Vec<Vec2> {
    let count = segments.max(12);
    let mut pts = Vec::with_capacity(count);
    for i in 0..count {
        let angle = (i as f32 / count as f32) * std::f32::consts::TAU;
        pts.push(Vec2::new(
            center.x + radii.x * angle.cos(),
            center.y + radii.y * angle.sin(),
        ));
    }
    pts
}

/// Check whether `(px, py)` lies inside a rounded rectangle `[x0..x1, y0..y1]` with `corner_radius`.
pub fn point_in_rounded_rect(
    px: f32,
    py: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    corner_radius: f32,
) -> bool {
    if px < x0 || px > x1 || py < y0 || py > y1 {
        return false;
    }
    let r = corner_radius.clamp(0.0, ((x1 - x0) * 0.5).min((y1 - y0) * 0.5));
    if r <= 0.5 {
        return true;
    }
    let cx = if px < x0 + r {
        x0 + r
    } else if px > x1 - r {
        x1 - r
    } else {
        return true;
    };
    let cy = if py < y0 + r {
        y0 + r
    } else if py > y1 - r {
        y1 - r
    } else {
        return true;
    };
    let dx = px - cx;
    let dy = py - cy;
    dx * dx + dy * dy <= r * r
}

/// Estimate rendered single-line text width accounting for full-width CJK vs ASCII glyphs.
pub fn estimate_text_line_width(line: &str, font_size: f32, bold: bool) -> f32 {
    let raw: f32 = line
        .chars()
        .map(|ch| {
            if !ch.is_ascii() {
                1.04
            } else if matches!(
                ch,
                'i' | 'l' | 'I' | '1' | '|' | '!' | '.' | ',' | ':' | ';' | '\'' | '"' | ' '
            ) {
                0.36
            } else if ch.is_ascii_uppercase() || matches!(ch, 'm' | 'w' | 'M' | 'W' | '@' | '%') {
                0.72
            } else {
                0.60
            }
        })
        .sum::<f32>()
        * font_size;
    let weight_scale = if bold { 1.05 } else { 1.0 };
    (raw * weight_scale).max(font_size * 0.6)
}

/// Shared visual box metrics `(min, max)` for a `Text` annotation matching GPUI live rendering
/// and `resvg` offscreen export (top-left anchored strictly at `origin`).
pub fn text_annotation_box(origin: Vec2, content: &str, style: &AnnotationStyle) -> (Vec2, Vec2) {
    let fs = style.font_size.max(10.0);
    let line_height = fs * 1.35;
    let has_bg = style.text_bg != TextBackground::None;
    let pad_x = if has_bg { (fs * 0.45).max(7.0) } else { 0.0 };
    let pad_y = if has_bg { (fs * 0.22).max(4.0) } else { 0.0 };
    let border = if style.text_bg == TextBackground::Bordered {
        2.0
    } else {
        0.0
    };
    let lines: Vec<&str> = content.split('\n').collect();
    let line_count = lines.len().max(1) as f32;
    let max_line_w = lines
        .iter()
        .map(|l| estimate_text_line_width(l, fs, style.text_bold))
        .fold(fs * 1.0, f32::max);
    let box_w = max_line_w + (pad_x + border) * 2.0;
    let box_h = line_count * line_height + (pad_y + border) * 2.0;
    (origin, Vec2::new(origin.x + box_w, origin.y + box_h))
}

impl AnnotationItem {
    /// Whether this annotation modifies underlying screenshot pixels (Blur / Pixelate redaction).
    pub fn is_redaction(&self) -> bool {
        matches!(
            self.geometry,
            AnnotationGeometry::Mosaic { .. }
                | AnnotationGeometry::GaussianBlur { .. }
                | AnnotationGeometry::RedactRect { .. }
        )
    }

    /// Scale annotation geometry and stroke/font metrics from logical selection space into
    /// physical pixel space for 1:1 HiDPI export.
    pub fn scaled(&self, scale: f32) -> Self {
        if (scale - 1.0).abs() < 1e-4 {
            return self.clone();
        }
        let s = |v: Vec2| Vec2::new(v.x * scale, v.y * scale);
        let style = AnnotationStyle {
            stroke_width: self.style.stroke_width * scale,
            font_size: self.style.font_size * scale,
            corner_radius: self.style.corner_radius * scale,
            mosaic_block_size: ((self.style.mosaic_block_size as f32) * scale)
                .round()
                .max(2.0) as u32,
            blur_sigma: self.style.blur_sigma * scale,
            ..self.style
        };
        let geometry = match &self.geometry {
            AnnotationGeometry::Rect {
                min,
                max,
                corner_radius,
            } => AnnotationGeometry::Rect {
                min: s(*min),
                max: s(*max),
                corner_radius: corner_radius * scale,
            },
            AnnotationGeometry::Spotlight {
                min,
                max,
                corner_radius,
            } => AnnotationGeometry::Spotlight {
                min: s(*min),
                max: s(*max),
                corner_radius: corner_radius * scale,
            },
            AnnotationGeometry::Ellipse { center, radii } => AnnotationGeometry::Ellipse {
                center: s(*center),
                radii: s(*radii),
            },
            AnnotationGeometry::Polyline { points } => AnnotationGeometry::Polyline {
                points: points.iter().copied().map(s).collect(),
            },
            AnnotationGeometry::Arrow {
                start,
                end,
                head_size,
            } => AnnotationGeometry::Arrow {
                start: s(*start),
                end: s(*end),
                head_size: head_size * scale,
            },
            AnnotationGeometry::Freehand {
                points,
                is_highlighter,
            } => AnnotationGeometry::Freehand {
                points: points
                    .iter()
                    .map(|p| StrokePoint {
                        pos: s(p.pos),
                        pressure: p.pressure,
                    })
                    .collect(),
                is_highlighter: *is_highlighter,
            },
            AnnotationGeometry::Text {
                origin,
                content,
                max_width,
                bold,
            } => AnnotationGeometry::Text {
                origin: s(*origin),
                content: content.clone(),
                max_width: max_width.map(|w| w * scale),
                bold: *bold,
            },
            AnnotationGeometry::StepNumber {
                center,
                number,
                radius,
            } => AnnotationGeometry::StepNumber {
                center: s(*center),
                number: *number,
                radius: radius * scale,
            },
            AnnotationGeometry::Mosaic {
                strokes,
                brush_radius,
                block_size,
            } => AnnotationGeometry::Mosaic {
                strokes: strokes.iter().copied().map(s).collect(),
                brush_radius: brush_radius * scale,
                block_size: ((*block_size as f32) * scale).round().max(2.0) as u32,
            },
            AnnotationGeometry::GaussianBlur {
                strokes,
                brush_radius,
                sigma,
            } => AnnotationGeometry::GaussianBlur {
                strokes: strokes.iter().copied().map(s).collect(),
                brush_radius: brush_radius * scale,
                sigma: sigma * scale,
            },
            AnnotationGeometry::RedactRect {
                min,
                max,
                effect,
                block_size,
                sigma,
            } => AnnotationGeometry::RedactRect {
                min: s(*min),
                max: s(*max),
                effect: *effect,
                block_size: ((*block_size as f32) * scale).round().max(2.0) as u32,
                sigma: sigma * scale,
            },
            AnnotationGeometry::AnnotationEraser { points, radius } => {
                AnnotationGeometry::AnnotationEraser {
                    points: points.iter().copied().map(s).collect(),
                    radius: radius * scale,
                }
            }
        };
        Self {
            id: self.id,
            style,
            geometry,
            z_index: self.z_index,
        }
    }

    /// Hit test an annotation in logical selection coordinates for eraser/selection tools.
    pub fn hit_test(&self, pt: Vec2, tolerance: f32) -> bool {
        let tol = tolerance.max(self.style.stroke_width * 0.75).max(6.0);
        match &self.geometry {
            AnnotationGeometry::Rect { min, max, .. } => {
                let x0 = min.x.min(max.x);
                let y0 = min.y.min(max.y);
                let x1 = min.x.max(max.x);
                let y1 = min.y.max(max.y);
                if self.style.has_fill() {
                    pt.x >= x0 - tol && pt.x <= x1 + tol && pt.y >= y0 - tol && pt.y <= y1 + tol
                } else {
                    let near_left =
                        (pt.x - x0).abs() <= tol && pt.y >= y0 - tol && pt.y <= y1 + tol;
                    let near_right =
                        (pt.x - x1).abs() <= tol && pt.y >= y0 - tol && pt.y <= y1 + tol;
                    let near_top = (pt.y - y0).abs() <= tol && pt.x >= x0 - tol && pt.x <= x1 + tol;
                    let near_bottom =
                        (pt.y - y1).abs() <= tol && pt.x >= x0 - tol && pt.x <= x1 + tol;
                    near_left || near_right || near_top || near_bottom
                }
            }
            AnnotationGeometry::Spotlight { min, max, .. } => {
                let x0 = min.x.min(max.x);
                let y0 = min.y.min(max.y);
                let x1 = min.x.max(max.x);
                let y1 = min.y.max(max.y);
                pt.x >= x0 - tol && pt.x <= x1 + tol && pt.y >= y0 - tol && pt.y <= y1 + tol
            }
            AnnotationGeometry::Ellipse { center, radii } => {
                let rx = radii.x.abs().max(1.0);
                let ry = radii.y.abs().max(1.0);
                let nx = (pt.x - center.x) / rx;
                let ny = (pt.y - center.y) / ry;
                let dist = (nx * nx + ny * ny).sqrt();
                if self.style.has_fill() {
                    dist <= 1.0 + tol / rx.min(ry)
                } else {
                    (dist - 1.0).abs() * rx.min(ry) <= tol
                }
            }
            AnnotationGeometry::Polyline { points } => points
                .windows(2)
                .any(|w| point_to_segment_distance(pt, w[0], w[1]) <= tol),
            AnnotationGeometry::Arrow { start, end, .. } => {
                point_to_segment_distance(pt, *start, *end) <= tol
            }
            AnnotationGeometry::Freehand { points, .. } => {
                if points.len() == 1 {
                    point_distance(pt, points[0].pos) <= tol
                } else {
                    points
                        .windows(2)
                        .any(|w| point_to_segment_distance(pt, w[0].pos, w[1].pos) <= tol)
                }
            }
            AnnotationGeometry::Text {
                origin, content, ..
            } => {
                let (bmin, bmax) = text_annotation_box(*origin, content, &self.style);
                pt.x >= bmin.x - tol
                    && pt.x <= bmax.x + tol
                    && pt.y >= bmin.y - tol
                    && pt.y <= bmax.y + tol
            }
            AnnotationGeometry::StepNumber { center, radius, .. } => {
                point_distance(pt, *center) <= radius.max(10.0) + tol * 0.5
            }
            AnnotationGeometry::Mosaic {
                strokes,
                brush_radius,
                ..
            }
            | AnnotationGeometry::GaussianBlur {
                strokes,
                brush_radius,
                ..
            } => {
                let r = (*brush_radius).max(tol);
                strokes.iter().any(|&p| point_distance(pt, p) <= r)
            }
            AnnotationGeometry::RedactRect { min, max, .. } => {
                let x0 = min.x.min(max.x);
                let y0 = min.y.min(max.y);
                let x1 = min.x.max(max.x);
                let y1 = min.y.max(max.y);
                pt.x >= x0 - tol && pt.x <= x1 + tol && pt.y >= y0 - tol && pt.y <= y1 + tol
            }
            AnnotationGeometry::AnnotationEraser { .. } => false,
        }
    }

    /// Translate this annotation's geometry in place by `(dx, dy)` logical pixels.
    pub fn translate(&mut self, dx: f32, dy: f32) {
        let shift = |v: &mut Vec2| {
            v.x += dx;
            v.y += dy;
        };
        match &mut self.geometry {
            AnnotationGeometry::Rect { min, max, .. }
            | AnnotationGeometry::Spotlight { min, max, .. }
            | AnnotationGeometry::RedactRect { min, max, .. } => {
                shift(min);
                shift(max);
            }
            AnnotationGeometry::Ellipse { center, .. } => shift(center),
            AnnotationGeometry::Polyline { points } => {
                for p in points {
                    shift(p);
                }
            }
            AnnotationGeometry::Arrow { start, end, .. } => {
                shift(start);
                shift(end);
            }
            AnnotationGeometry::Freehand { points, .. } => {
                for p in points {
                    shift(&mut p.pos);
                }
            }
            AnnotationGeometry::Text { origin, .. } => shift(origin),
            AnnotationGeometry::StepNumber { center, .. } => shift(center),
            AnnotationGeometry::Mosaic { strokes, .. }
            | AnnotationGeometry::GaussianBlur { strokes, .. } => {
                for p in strokes {
                    shift(p);
                }
            }
            AnnotationGeometry::AnnotationEraser { points, .. } => {
                for p in points {
                    shift(p);
                }
            }
        }
    }

    /// Compute the exact outer visual bounding box `(min, max)` matching painted pixels 1:1.
    pub fn bounding_box(&self) -> Option<(Vec2, Vec2)> {
        let sw = self.style.stroke_width.max(1.0);
        let shape_outset = if !self.style.has_stroke() {
            0.0
        } else {
            match self.style.stroke_align {
                StrokeAlign::Inside => 0.0,
                StrokeAlign::Center => sw * 0.5,
                StrokeAlign::Outside => sw,
            }
        };
        match &self.geometry {
            AnnotationGeometry::Rect { min, max, .. } => Some((
                Vec2::new(
                    min.x.min(max.x) - shape_outset,
                    min.y.min(max.y) - shape_outset,
                ),
                Vec2::new(
                    min.x.max(max.x) + shape_outset,
                    min.y.max(max.y) + shape_outset,
                ),
            )),
            AnnotationGeometry::Spotlight { min, max, .. } => Some((
                Vec2::new(min.x.min(max.x) - 0.75, min.y.min(max.y) - 0.75),
                Vec2::new(min.x.max(max.x) + 0.75, min.y.max(max.y) + 0.75),
            )),
            AnnotationGeometry::Ellipse { center, radii } => Some((
                Vec2::new(
                    center.x - radii.x.abs() - shape_outset,
                    center.y - radii.y.abs() - shape_outset,
                ),
                Vec2::new(
                    center.x + radii.x.abs() + shape_outset,
                    center.y + radii.y.abs() + shape_outset,
                ),
            )),
            AnnotationGeometry::Polyline { points } => {
                bounds_of_points(points.iter().copied(), sw * 0.5)
            }
            AnnotationGeometry::Arrow {
                start,
                end,
                head_size,
            } => match self.style.arrow_style {
                ArrowStyle::Tapered => {
                    if let Some(poly) = compute_tapered_arrow_polygon(*start, *end, sw, *head_size)
                    {
                        bounds_of_points(poly.into_iter(), 0.5)
                    } else {
                        bounds_of_points([*start, *end].into_iter(), sw * 0.5)
                    }
                }
                ArrowStyle::Single | ArrowStyle::Double => {
                    let mut pts = vec![*start, *end];
                    if let Some(head) = compute_arrow_head(*start, *end, *head_size) {
                        pts.extend(head);
                    }
                    if self.style.arrow_style == ArrowStyle::Double
                        && let Some(head) = compute_arrow_head(*end, *start, *head_size)
                    {
                        pts.extend(head);
                    }
                    bounds_of_points(pts.into_iter(), sw * 0.5)
                }
            },
            AnnotationGeometry::Freehand {
                points,
                is_highlighter,
            } => {
                let half = if *is_highlighter {
                    sw.max(4.0) * 0.5
                } else {
                    sw * 0.5
                };
                bounds_of_points(points.iter().map(|p| p.pos), half)
            }
            AnnotationGeometry::Text {
                origin,
                content,
                bold,
                ..
            } => {
                let mut style = self.style;
                style.text_bold = style.text_bold || *bold;
                Some(text_annotation_box(*origin, content, &style))
            }
            AnnotationGeometry::StepNumber { center, radius, .. } => {
                let base_r = radius.max(8.0);
                let ring_half = (base_r * 0.14).max(1.8) * 0.5;
                let r = base_r + ring_half;
                Some((
                    Vec2::new(center.x - r, center.y - r),
                    Vec2::new(center.x + r, center.y + r),
                ))
            }
            AnnotationGeometry::Mosaic {
                strokes,
                brush_radius,
                ..
            }
            | AnnotationGeometry::GaussianBlur {
                strokes,
                brush_radius,
                ..
            } => bounds_of_points(strokes.iter().copied(), *brush_radius),
            AnnotationGeometry::RedactRect { min, max, .. } => Some((
                Vec2::new(min.x.min(max.x), min.y.min(max.y)),
                Vec2::new(min.x.max(max.x), min.y.max(max.y)),
            )),
            AnnotationGeometry::AnnotationEraser { .. } => None,
        }
    }
}

fn bounds_of_points(mut iter: impl Iterator<Item = Vec2>, pad: f32) -> Option<(Vec2, Vec2)> {
    let first = iter.next()?;
    let mut min_x = first.x;
    let mut min_y = first.y;
    let mut max_x = first.x;
    let mut max_y = first.y;
    for p in iter {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    Some((
        Vec2::new(min_x - pad, min_y - pad),
        Vec2::new(max_x + pad, max_y + pad),
    ))
}

fn point_distance(a: Vec2, b: Vec2) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

fn point_to_segment_distance(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len_sq = abx * abx + aby * aby;
    if len_sq < 1e-4 {
        return point_distance(p, a);
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len_sq).clamp(0.0, 1.0);
    let proj = Vec2::new(a.x + abx * t, a.y + aby * t);
    point_distance(p, proj)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_and_redo_commands_preserve_order() {
        let mut layer = AnnotationLayer::default();
        let rect = AnnotationItem {
            id: AnnotationId(0),
            style: AnnotationStyle::default(),
            geometry: AnnotationGeometry::Rect {
                min: Vec2::new(10.0, 10.0),
                max: Vec2::new(100.0, 80.0),
                corner_radius: 0.0,
            },
            z_index: 0,
        };

        layer.push_item(rect);
        assert_eq!(layer.items.len(), 1);
        assert!(layer.undo());
        assert!(layer.items.is_empty());
        assert!(layer.redo());
        assert_eq!(layer.items.len(), 1);
    }

    #[test]
    fn arrow_head_vertices_are_symmetric() {
        let [tip, left, right] =
            compute_arrow_head(Vec2::new(0.0, 0.0), Vec2::new(100.0, 0.0), 10.0).unwrap();
        assert_eq!(tip, Vec2::new(100.0, 0.0));
        assert!((left.x - 90.0).abs() < 1e-4);
        assert!((right.x - 90.0).abs() < 1e-4);
        assert!((left.y + right.y).abs() < 1e-4);
    }

    #[test]
    fn stroke_align_adjusts_rect_and_ellipse_accurately() {
        let (ix0, iy0, ix1, iy1, ir) =
            adjusted_rect_for_align(10.0, 10.0, 110.0, 90.0, 8.0, 6.0, StrokeAlign::Inside)
                .unwrap();
        assert_eq!((ix0, iy0, ix1, iy1, ir), (13.0, 13.0, 107.0, 87.0, 5.0));

        let (ox0, oy0, ox1, oy1, or) =
            adjusted_rect_for_align(10.0, 10.0, 110.0, 90.0, 8.0, 6.0, StrokeAlign::Outside)
                .unwrap();
        assert_eq!((ox0, oy0, ox1, oy1, or), (7.0, 7.0, 113.0, 93.0, 11.0));

        let er =
            adjusted_ellipse_for_align(Vec2::new(30.0, 20.0), 6.0, StrokeAlign::Inside).unwrap();
        assert_eq!(er, Vec2::new(27.0, 17.0));
    }

    #[test]
    fn dash_polyline_splits_segments_cleanly() {
        let dashes = dash_polyline(
            &[Vec2::new(0.0, 0.0), Vec2::new(100.0, 0.0)],
            false,
            10.0,
            10.0,
        );
        assert_eq!(dashes.len(), 5);
        assert!((dashes[0][0].x - 0.0).abs() < 1e-3);
        assert!((dashes[0][1].x - 10.0).abs() < 1e-3);
        assert!((dashes[1][0].x - 20.0).abs() < 1e-3);
    }

    #[test]
    fn shift_constrain_helpers_snap_square_and_45_deg() {
        let sq = constrain_point_square(Vec2::new(10.0, 20.0), Vec2::new(60.0, 45.0));
        assert_eq!(sq, Vec2::new(60.0, 70.0));

        let snapped = snap_point_45_deg(Vec2::new(0.0, 0.0), Vec2::new(100.0, 10.0));
        assert!(snapped.y.abs() < 1e-3);
        assert!((snapped.x - 100.49876).abs() < 0.05);
    }

    #[test]
    fn tapered_arrow_and_per_tool_defaults_are_well_formed() {
        let poly =
            compute_tapered_arrow_polygon(Vec2::new(0.0, 0.0), Vec2::new(100.0, 0.0), 4.0, 16.0)
                .unwrap();
        assert_eq!(poly[3], Vec2::new(100.0, 0.0));
        assert!(poly[2].y > poly[1].y);
        assert!(poly[1].y > poly[0].y);

        let hi = AnnotationStyle::default_for_tool(AnnotationTool::Highlighter);
        assert!(hi.opacity < 0.6);
        assert!(hi.stroke_width >= 10.0);

        let sp = AnnotationStyle::default_for_tool(AnnotationTool::Spotlight);
        assert!(sp.corner_radius > 0.0);
        assert!(sp.opacity > 0.4);
    }

    #[test]
    fn text_bounding_box_anchors_at_origin_and_covers_cjk_pill() {
        let mut style = AnnotationStyle {
            font_size: 24.0,
            text_bold: true,
            text_bg: TextBackground::Bordered,
            ..Default::default()
        };
        let item = AnnotationItem {
            id: AnnotationId(1),
            style,
            geometry: AnnotationGeometry::Text {
                origin: Vec2::new(100.0, 50.0),
                content: "你好呀".into(),
                max_width: None,
                bold: true,
            },
            z_index: 0,
        };
        let (bmin, bmax) = item.bounding_box().unwrap();
        // Top-left must align strictly with `origin` (never shifted up-left!)
        assert_eq!(bmin, Vec2::new(100.0, 50.0));
        // 3 CJK chars at 24px + padding + border must be >= 95px wide
        assert!(
            (bmax.x - bmin.x) >= 95.0,
            "CJK text pill box too narrow: {}",
            bmax.x - bmin.x
        );
        // Rightmost character must hit-test cleanly
        assert!(item.hit_test(Vec2::new(190.0, 70.0), 4.0));

        // Inside-aligned Rect bounding box stays strictly on [min, max]
        style.stroke_align = StrokeAlign::Inside;
        style.stroke_width = 8.0;
        let rect = AnnotationItem {
            id: AnnotationId(2),
            style,
            geometry: AnnotationGeometry::Rect {
                min: Vec2::new(20.0, 30.0),
                max: Vec2::new(120.0, 90.0),
                corner_radius: 0.0,
            },
            z_index: 1,
        };
        assert_eq!(
            rect.bounding_box(),
            Some((Vec2::new(20.0, 30.0), Vec2::new(120.0, 90.0)))
        );
    }
}
