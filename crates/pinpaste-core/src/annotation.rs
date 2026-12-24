use serde::{Deserialize, Serialize};

use crate::color::Rgba8;
pub use crate::geometry::ResizeHandle;
use crate::geometry::Vec2;

/// Studio primary brand red (`#EF4444`) shared across Rect, Ellipse, Arrow, Polyline, Brush,
/// StepNumber, and Text outline presets.
pub const DEFAULT_ANNOTATION_RED: Rgba8 = Rgba8::rgb(239, 68, 68);

/// Distance (logical pixels) above the top-center edge where the circular rotation handle sits.
pub const ROTATE_HANDLE_OFFSET: f32 = 24.0;

/// Which color channels (`stroke`/primary, `fill`/background, `outline`/effect) genuinely affect
/// rendered pixels for a given `(AnnotationTool, AnnotationStyle)` right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveColorTargets {
    pub stroke: bool,
    pub fill: bool,
    pub outline: bool,
}

impl ActiveColorTargets {
    pub const fn count(self) -> usize {
        (self.stroke as usize) + (self.fill as usize) + (self.outline as usize)
    }

    pub const fn any(self) -> bool {
        self.stroke || self.fill || self.outline
    }
}

/// Compute the exact set of active color channels that genuinely affect rendered pixels for
/// `(tool, style)` — guaranteeing zero dead or no-op color buttons in the toolbar.
pub fn active_color_targets(tool: AnnotationTool, style: &AnnotationStyle) -> ActiveColorTargets {
    match tool {
        AnnotationTool::Mosaic
        | AnnotationTool::GaussianBlur
        | AnnotationTool::Eraser
        | AnnotationTool::Select => ActiveColorTargets {
            stroke: false,
            fill: false,
            outline: false,
        },
        AnnotationTool::Rect | AnnotationTool::Ellipse => ActiveColorTargets {
            stroke: style.has_stroke(),
            fill: style.has_fill(),
            outline: style.outline_width > 0.5,
        },
        AnnotationTool::Text => ActiveColorTargets {
            stroke: true,
            fill: style.text_bg != TextBackground::None,
            outline: matches!(style.text_effect, TextEffect::Glow | TextEffect::Emboss3d)
                || style.outline_width > 0.5,
        },
        AnnotationTool::StepNumber => ActiveColorTargets {
            stroke: true,
            fill: false,
            outline: style.outline_width > 0.5,
        },
        AnnotationTool::Arrow
        | AnnotationTool::Polyline
        | AnnotationTool::Brush
        | AnnotationTool::Highlighter => ActiveColorTargets {
            stroke: true,
            fill: false,
            outline: style.outline_width > 0.5,
        },
        AnnotationTool::Spotlight => ActiveColorTargets {
            stroke: true,
            fill: false,
            outline: false,
        },
    }
}

/// Normalize any angle in degrees into the signed `[-180, 180]` range (`0°` = upright,
/// negative = counter-clockwise, positive = clockwise). Exact `-180°` is preserved.
pub fn normalize_signed_degrees(deg: f32) -> f32 {
    if (deg + 180.0).abs() < 1e-4 {
        return -180.0;
    }
    let mut d = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if d <= -180.0 + 1e-4 {
        d = 180.0;
    }
    if d.abs() < 1e-4 { 0.0 } else { d }
}

/// Rotate `pt` clockwise by `rad` radians around `pivot` (screen Y-down coordinate space).
#[inline]
pub fn rotate_vec2(pt: Vec2, pivot: Vec2, rad: f32) -> Vec2 {
    if rad.abs() < 1e-6 {
        return pt;
    }
    let (s, c) = rad.sin_cos();
    let dx = pt.x - pivot.x;
    let dy = pt.y - pivot.y;
    Vec2::new(pivot.x + dx * c - dy * s, pivot.y + dx * s + dy * c)
}

/// Inverse-rotate `pt` by `-rad` radians around `pivot`.
#[inline]
pub fn inv_rotate_vec2(pt: Vec2, pivot: Vec2, rad: f32) -> Vec2 {
    rotate_vec2(pt, pivot, -rad)
}

/// Interactive Photoshop-style direct-manipulation handle on a selected annotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationHandle {
    /// 8-point bounding-box corner & edge resize handles (oriented with the annotation).
    Box(ResizeHandle),
    /// Circular lollipop rotation knob above the top-center edge.
    Rotate,
    /// Photoshop-style outer-corner rotation zone directly outside one of the 4 corner resize dots.
    CornerRotate(ResizeHandle),
    /// Arrow tail endpoint (freely changes start position, length, and angle).
    ArrowStart,
    /// Arrow tip endpoint (freely changes tip position, length, and angle).
    ArrowEnd,
    /// Individual vertex handle along a multi-segment Polyline.
    PolylineVertex(usize),
}

/// Family name of the embedded digits-only (`0`-`9`) symmetric monospace font used for step badges.
pub const STEP_BADGE_FONT_FAMILY: &str = "PinPasteDigits";

/// Subsetted SIL OFL 1.1 digits-only (`U+0030-U+0039`, < 3 KB) bold monospace TTF with
/// mathematically centered horizontal & vertical digit metrics across all platforms.
pub const STEP_BADGE_FONT_BYTES: &[u8] =
    include_bytes!("../../../assets/fonts/PinPasteDigits-Bold.ttf");

/// Compute consistent badge circle radius from `font_size` (shared across authoring,
/// live hover reticle, resize handles, and offscreen export).
pub fn step_badge_radius(font_size: f32) -> f32 {
    (font_size * 0.78).clamp(10.0, 64.0)
}

/// Compute high-contrast digit foreground color for a step-number badge (`#18181B` on bright/white
/// badges, `#FFFFFF` on dark/saturated badges) so digits are never invisible on white badges.
pub fn step_badge_digit_color(badge_color: Rgba8) -> Rgba8 {
    let luma =
        0.299 * badge_color.r as f32 + 0.587 * badge_color.g as f32 + 0.114 * badge_color.b as f32;
    if luma > 180.0 {
        Rgba8::rgb(24, 24, 27)
    } else {
        Rgba8::rgb(255, 255, 255)
    }
}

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

    /// Whether finishing a new item with this tool automatically selects it with live transform
    /// handles (geometric/structured shapes) rather than staying uncluttered for rapid strokes.
    pub const fn selects_after_draw(self) -> bool {
        matches!(
            self,
            Self::Rect
                | Self::Ellipse
                | Self::Arrow
                | Self::Polyline
                | Self::Spotlight
                | Self::Text
        )
    }

    /// Whether this tool supports an outer border / contour outline (`outline_width` + `outline_color`).
    pub const fn supports_outline(self) -> bool {
        matches!(
            self,
            Self::Rect
                | Self::Ellipse
                | Self::Polyline
                | Self::Arrow
                | Self::Brush
                | Self::Highlighter
                | Self::StepNumber
                | Self::Text
        )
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

/// Artistic text glyph effects rendered 1:1 in live preview and exported PNG.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextEffect {
    #[default]
    None,
    /// Crisp outer contour border hugging every glyph (`outline_color` + `outline_width`).
    Outline,
    /// Soft elevated drop shadow behind glyphs for contrast on any background.
    Shadow,
    /// Soft luminous outer neon/halo glow around glyph edges (`outline_color`).
    Glow,
    /// Bold 3D offset hard shadow paired with a crisp outer contour (`outline_color`).
    Emboss3d,
}

/// Visual redaction style for the unified Mosaic tool (Pixelate default, Blur 1-click switchable).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MosaicEffect {
    Blur,
    #[default]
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

fn default_outline_color() -> Rgba8 {
    Rgba8::rgb(255, 255, 255)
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
    6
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
    /// Optional outer contour / text effect color (border, glow, 3D outline).
    #[serde(default = "default_outline_color")]
    pub outline_color: Rgba8,
    /// Optional outer contour border thickness in logical pixels (`0.0` = disabled).
    #[serde(default)]
    pub outline_width: f32,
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
    pub text_effect: TextEffect,
    #[serde(default)]
    pub mosaic_effect: MosaicEffect,
    #[serde(default)]
    pub mosaic_shape: MosaicShape,
    #[serde(default = "default_mosaic_block_size")]
    pub mosaic_block_size: u32,
    #[serde(default = "default_blur_sigma")]
    pub blur_sigma: f32,
    /// Mosaic and blur take their colors from what they cover. That looks closer to the picture,
    /// but text under them can be recovered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mosaic_from_original: bool,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            color: default_stroke_color(),
            fill_color: default_fill_color(),
            outline_color: default_outline_color(),
            outline_width: 0.0,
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
            text_effect: TextEffect::None,
            mosaic_effect: MosaicEffect::Pixelate,
            mosaic_shape: MosaicShape::Brush,
            mosaic_block_size: default_mosaic_block_size(),
            blur_sigma: default_blur_sigma(),
            mosaic_from_original: false,
        }
    }
}

impl AnnotationStyle {
    /// Curated studio default preset tailored for each individual annotation tool.
    pub fn default_for_tool(tool: AnnotationTool) -> Self {
        match tool {
            AnnotationTool::Rect => Self {
                color: Rgba8::rgb(239, 68, 68),
                fill_color: Rgba8::rgb(59, 130, 246),
                outline_color: Rgba8::rgb(255, 255, 255),
                stroke_width: 2.0,
                stroke_align: StrokeAlign::Center,
                corner_radius: 2.0,
                outline_width: 1.0,
                ..Self::default()
            },
            AnnotationTool::Ellipse => Self {
                color: Rgba8::rgb(239, 68, 68),
                fill_color: Rgba8::rgb(59, 130, 246),
                outline_color: Rgba8::rgb(255, 255, 255),
                stroke_width: 4.0,
                stroke_align: StrokeAlign::Center,
                outline_width: 1.0,
                ..Self::default()
            },
            AnnotationTool::Arrow => Self {
                color: Rgba8::rgb(239, 68, 68),
                outline_color: Rgba8::rgb(255, 255, 255),
                stroke_width: 5.0,
                outline_width: 1.0,
                arrow_style: ArrowStyle::Tapered,
                ..Self::default()
            },
            AnnotationTool::Polyline => Self {
                color: Rgba8::rgb(239, 68, 68),
                stroke_width: 3.0,
                ..Self::default()
            },
            AnnotationTool::Brush => Self {
                color: DEFAULT_ANNOTATION_RED,
                fill_color: DEFAULT_ANNOTATION_RED,
                outline_color: Rgba8::rgb(255, 255, 255),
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
                outline_color: Rgba8::rgb(255, 255, 255),
                outline_width: 2.0,
                font_size: 18.0,
                ..Self::default()
            },
            AnnotationTool::Text => Self {
                color: Rgba8::rgb(255, 255, 255),
                fill_color: Rgba8::rgb(239, 68, 68),
                outline_color: Rgba8::rgb(239, 68, 68),
                outline_width: 3.0,
                font_size: 18.0,
                text_bold: true,
                text_bg: TextBackground::None,
                text_effect: TextEffect::Outline,
                ..Self::default()
            },
            AnnotationTool::Mosaic => Self {
                // Default tuned to crisp 26px pixelate brush with 6px blocks; Blur & Rect 1-click away.
                stroke_width: 26.0,
                mosaic_effect: MosaicEffect::Pixelate,
                mosaic_shape: MosaicShape::Brush,
                blur_sigma: 4.0,
                mosaic_block_size: 6,
                ..Self::default()
            },
            AnnotationTool::GaussianBlur => Self {
                stroke_width: 26.0,
                mosaic_effect: MosaicEffect::Blur,
                mosaic_shape: MosaicShape::Brush,
                blur_sigma: 4.0,
                mosaic_block_size: 6,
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
    /// Per-instance clockwise rotation angle in radians around `self.pivot()`.
    #[serde(default)]
    pub rotation_rad: f32,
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
        self.next_id = self.next_id.saturating_add(1);
        if self.next_id == u64::MAX {
            return (1..u64::MAX)
                .map(AnnotationId)
                .find(|id| self.items.iter().all(|item| item.id != *id))
                .expect("annotation ID space exhausted");
        }
        AnnotationId(self.next_id)
    }

    pub fn push_item(&mut self, mut item: AnnotationItem) -> AnnotationId {
        // History and backup records can carry IDs from a previous session.
        if item.id.0 == 0 || item.id.0 == u64::MAX || self.items.iter().any(|i| i.id == item.id) {
            item.id = self.allocate_id();
        } else {
            self.next_id = self.next_id.max(item.id.0);
        }
        let id = item.id;
        item.z_index = self.items.len() as u32;
        self.items.push(item.clone());
        self.undo_stack.push(AnnotationCommand::Add(item));
        self.redo_stack.clear();
        id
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
        self.commit_modify_with_coalesce(id, before, after, false);
    }

    /// Record an undoable modification, optionally coalescing onto the top `Modify` command for
    /// the same `id` during continuous scrubber / color-wheel drags so `Cmd+Z` undoes the whole drag.
    pub fn commit_modify_with_coalesce(
        &mut self,
        id: AnnotationId,
        before: AnnotationItem,
        after: AnnotationItem,
        coalesce: bool,
    ) {
        if before == after {
            return;
        }
        if let Some(slot) = self.items.iter_mut().find(|item| item.id == id) {
            *slot = after.clone();
            if coalesce
                && let Some(AnnotationCommand::Modify {
                    id: top_id,
                    after: top_after,
                    ..
                }) = self.undo_stack.last_mut()
                && *top_id == id
            {
                *top_after = after;
                self.redo_stack.clear();
                return;
            }
            self.undo_stack
                .push(AnnotationCommand::Modify { id, before, after });
            self.redo_stack.clear();
        }
    }

    /// Return the next sequential badge number (`1..=99`) for `AnnotationTool::StepNumber`.
    pub fn next_step_number(&self) -> u32 {
        (self
            .items
            .iter()
            .filter_map(|item| match item.geometry {
                AnnotationGeometry::StepNumber { number, .. } => Some(number),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1)
        .clamp(1, 99)
    }

    /// Apply an arbitrary in-place transform to all items, active draft, and undo/redo history.
    pub fn map_all_items(&mut self, mut f: impl FnMut(&mut AnnotationItem)) {
        for item in &mut self.items {
            f(item);
        }
        if let Some(ref mut draft) = self.draft {
            f(draft);
        }
        for cmd in &mut self.undo_stack {
            match cmd {
                AnnotationCommand::Add(item) | AnnotationCommand::Remove { item, .. } => f(item),
                AnnotationCommand::Modify { before, after, .. } => {
                    f(before);
                    f(after);
                }
                AnnotationCommand::ClearAll { previous } => {
                    for item in previous {
                        f(item);
                    }
                }
            }
        }
        for cmd in &mut self.redo_stack {
            match cmd {
                AnnotationCommand::Add(item) | AnnotationCommand::Remove { item, .. } => f(item),
                AnnotationCommand::Modify { before, after, .. } => {
                    f(before);
                    f(after);
                }
                AnnotationCommand::ClearAll { previous } => {
                    for item in previous {
                        f(item);
                    }
                }
            }
        }
    }

    /// Translate all annotations (including active draft and undo/redo history) by `(dx, dy)`
    /// when the screenshot selection origin moves/resizes, keeping every annotation pinned 1:1
    /// to its underlying frozen screen pixels (Photoshop Crop behavior).
    pub fn translate_all(&mut self, dx: f32, dy: f32) {
        if dx.abs() <= 1e-4 && dy.abs() <= 1e-4 {
            return;
        }
        self.map_all_items(|item| item.translate(dx, dy));
    }

    /// Rotate all annotations 90° clockwise within an `(old_w, old_h)` canvas (`-> (old_h, old_w)`).
    pub fn rotate_90_cw_all(&mut self, old_w: f32, old_h: f32) {
        self.map_all_items(|item| item.rotate_90_cw_in_box(old_w, old_h));
    }

    /// Rotate all annotations 90° counter-clockwise within an `(old_w, old_h)` canvas (`-> (old_h, old_w)`).
    pub fn rotate_90_ccw_all(&mut self, old_w: f32, old_h: f32) {
        self.map_all_items(|item| item.rotate_90_ccw_in_box(old_w, old_h));
    }

    /// Flip all annotations horizontally across `width`.
    pub fn flip_horizontal_all(&mut self, width: f32) {
        self.map_all_items(|item| item.flip_horizontal_in_box(width));
    }

    /// Flip all annotations vertically across `height`.
    pub fn flip_vertical_all(&mut self, height: f32) {
        self.map_all_items(|item| item.flip_vertical_in_box(height));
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
        if let Some(sel_id) = self.selected_id
            && !self.items.iter().any(|i| i.id == sel_id)
        {
            self.selected_id = None;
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
        if let Some(sel_id) = self.selected_id
            && !self.items.iter().any(|i| i.id == sel_id)
        {
            self.selected_id = None;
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

/// One decorative secondary border contour for a `Rect`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecorativeRectContour {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub corner_radius: f32,
    pub stroke_width: f32,
    pub dash: StrokeDash,
}

/// One decorative secondary border contour for an `Ellipse`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecorativeEllipseContour {
    pub radii: Vec2,
    pub stroke_width: f32,
    pub dash: StrokeDash,
}

/// Outer half-extent beyond the base shape contour (`min..max` / `radii`) matching painted pixels 1:1.
pub fn shape_visual_outset(style: &AnnotationStyle) -> f32 {
    let base = if style.has_stroke() {
        style.stroke_width.max(1.0) * 0.5
    } else {
        0.0
    };
    let border = if style.outline_width > 0.5 && style.stroke_align != StrokeAlign::Inside {
        style.outline_width
    } else {
        0.0
    };
    base + border
}

/// Compute up to 2 decorative secondary border contours for a `Rect` according to `StrokeAlign`:
/// - `Inside` (Inner Border): crisp decorative border strictly inside the main stroke / inset inside a filled shape.
/// - `Center` (Dual Border): wraps BOTH inside and outside the main stroke (or dual outer + inset inner border on a filled shape).
/// - `Outside` (Outer Border): crisp decorative border strictly outside the main stroke / filled shape.
#[allow(clippy::too_many_arguments)]
pub fn decorative_rect_borders(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    corner_radius: f32,
    has_stroke: bool,
    stroke_width: f32,
    outline_width: f32,
    align: StrokeAlign,
    primary_dash: StrokeDash,
) -> [Option<DecorativeRectContour>; 2] {
    decorative_rect_borders_scaled(
        x0,
        y0,
        x1,
        y1,
        corner_radius,
        has_stroke,
        stroke_width,
        outline_width,
        align,
        primary_dash,
        1.0,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn decorative_rect_borders_scaled(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    corner_radius: f32,
    has_stroke: bool,
    stroke_width: f32,
    outline_width: f32,
    align: StrokeAlign,
    primary_dash: StrokeDash,
    scale: f32,
) -> [Option<DecorativeRectContour>; 2] {
    let sc = scale.max(0.25);
    let ow = outline_width.max(0.0);
    if ow <= 0.5 * sc {
        return [None, None];
    }
    let sw = stroke_width.max(sc);
    let r = corner_radius.max(0.0);

    let make = |delta: f32, bw: f32, dash: StrokeDash| -> Option<DecorativeRectContour> {
        let bx0 = x0 + delta;
        let by0 = y0 + delta;
        let bx1 = x1 - delta;
        let by1 = y1 - delta;
        let w = bx1 - bx0;
        let h = by1 - by0;
        if w < sc || h < sc {
            return None;
        }
        let max_r = (w * 0.5).min(h * 0.5);
        let br = if r <= 0.5 * sc {
            0.0
        } else {
            (r - delta).clamp(0.0, max_r)
        };
        Some(DecorativeRectContour {
            x0: bx0,
            y0: by0,
            x1: bx1,
            y1: by1,
            corner_radius: br,
            stroke_width: bw,
            dash,
        })
    };

    if has_stroke {
        // Tuck 0.5*sc under solid primary stroke (painted in Pass 3) to prevent AA hairline seams.
        let seam = if primary_dash == StrokeDash::Solid {
            0.5 * sc
        } else {
            0.0
        };
        match align {
            StrokeAlign::Inside => [
                make(sw * 0.5 + (ow - seam) * 0.5, ow + seam, StrokeDash::Solid),
                None,
            ],
            StrokeAlign::Center => [make(0.0, sw + ow * 2.0, primary_dash), None],
            StrokeAlign::Outside => [
                make(
                    -(sw * 0.5 + (ow - seam) * 0.5),
                    ow + seam,
                    StrokeDash::Solid,
                ),
                None,
            ],
        }
    } else {
        let seam = 0.5 * sc;
        let outer = make(-(ow - seam) * 0.5, ow + seam, StrokeDash::Solid);
        let inner = make(3.0 * sc + ow * 0.5, ow, StrokeDash::Solid);
        match align {
            StrokeAlign::Inside => [inner, None],
            StrokeAlign::Center => [outer, inner],
            StrokeAlign::Outside => [outer, None],
        }
    }
}

/// Compute up to 2 decorative secondary border contours for an `Ellipse` according to `StrokeAlign`
/// (`Inside` = inner border, `Center` = dual border on both sides, `Outside` = outer border).
pub fn decorative_ellipse_borders(
    radii: Vec2,
    has_stroke: bool,
    stroke_width: f32,
    outline_width: f32,
    align: StrokeAlign,
    primary_dash: StrokeDash,
) -> [Option<DecorativeEllipseContour>; 2] {
    decorative_ellipse_borders_scaled(
        radii,
        has_stroke,
        stroke_width,
        outline_width,
        align,
        primary_dash,
        1.0,
    )
}

pub fn decorative_ellipse_borders_scaled(
    radii: Vec2,
    has_stroke: bool,
    stroke_width: f32,
    outline_width: f32,
    align: StrokeAlign,
    primary_dash: StrokeDash,
    scale: f32,
) -> [Option<DecorativeEllipseContour>; 2] {
    let sc = scale.max(0.25);
    let ow = outline_width.max(0.0);
    if ow <= 0.5 * sc {
        return [None, None];
    }
    let sw = stroke_width.max(sc);

    let make = |delta: f32, bw: f32, dash: StrokeDash| -> Option<DecorativeEllipseContour> {
        let rx = radii.x.abs() + delta;
        let ry = radii.y.abs() + delta;
        if rx < sc || ry < sc {
            return None;
        }
        Some(DecorativeEllipseContour {
            radii: Vec2::new(rx, ry),
            stroke_width: bw,
            dash,
        })
    };

    if has_stroke {
        let seam = if primary_dash == StrokeDash::Solid {
            0.5 * sc
        } else {
            0.0
        };
        match align {
            StrokeAlign::Inside => [
                make(
                    -(sw * 0.5 + (ow - seam) * 0.5),
                    ow + seam,
                    StrokeDash::Solid,
                ),
                None,
            ],
            StrokeAlign::Center => [make(0.0, sw + ow * 2.0, primary_dash), None],
            StrokeAlign::Outside => [
                make(sw * 0.5 + (ow - seam) * 0.5, ow + seam, StrokeDash::Solid),
                None,
            ],
        }
    } else {
        let seam = 0.5 * sc;
        let outer = make((ow - seam) * 0.5, ow + seam, StrokeDash::Solid);
        let inner = make(-(3.0 * sc + ow * 0.5), ow, StrokeDash::Solid);
        match align {
            StrokeAlign::Inside => [inner, None],
            StrokeAlign::Center => [outer, inner],
            StrokeAlign::Outside => [outer, None],
        }
    }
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
    // Scale thin-shaft floors with `head_size / 14.0` so 2x HiDPI scaled arrows remain 1:1 proportional!
    let unit = (head_size / 14.0).clamp(0.5, 4.0);
    let neck_half_w = (stroke_width * 0.68)
        .max(2.0 * unit)
        .min(head_half_w * 0.55);
    let tail_half_w = (stroke_width * 0.16).max(0.75 * unit);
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

/// RGB Manhattan distance between two opaque colors (0..=765).
#[inline]
pub fn color_distance(a: Rgba8, b: Rgba8) -> i32 {
    (a.r as i32 - b.r as i32).abs()
        + (a.g as i32 - b.g as i32).abs()
        + (a.b as i32 - b.b as i32).abs()
}

/// Ensure an artistic text effect color (`Outline`, `Glow`, `Emboss3d`) remains clearly visible
/// against both the glyph color and dark/light surfaces without overriding an already-good choice.
pub fn contrasting_text_effect_color(fg: Rgba8, effect: TextEffect, current: Rgba8) -> Rgba8 {
    let luma = |c: Rgba8| 0.299 * c.r as f32 + 0.587 * c.g as f32 + 0.114 * c.b as f32;
    match effect {
        TextEffect::Outline | TextEffect::Emboss3d => {
            if color_distance(fg, current) < 110 {
                if luma(fg) > 155.0 {
                    Rgba8::rgb(239, 68, 68)
                } else {
                    Rgba8::rgb(255, 255, 255)
                }
            } else {
                current
            }
        }
        TextEffect::Glow => {
            let cur_luma = luma(current);
            let cur_chroma =
                current.r.max(current.g).max(current.b) - current.r.min(current.g).min(current.b);
            if cur_luma < 85.0 && cur_chroma < 60 {
                let fg_chroma = fg.r.max(fg.g).max(fg.b) - fg.r.min(fg.g).min(fg.b);
                if fg_chroma >= 80 {
                    fg
                } else {
                    Rgba8::rgb(56, 189, 248)
                }
            } else {
                current
            }
        }
        TextEffect::None | TextEffect::Shadow => current,
    }
}

/// Estimate rendered single-line text width accounting for full-width CJK, Emoji, and wide ASCII glyphs.
pub fn estimate_text_line_width(line: &str, font_size: f32, bold: bool) -> f32 {
    let raw: f32 = line
        .chars()
        .map(|ch| {
            if !ch.is_ascii() {
                if (ch as u32) >= 0x1F000 { 1.28 } else { 1.04 }
            } else if matches!(
                ch,
                'i' | 'l' | 'I' | '|' | '!' | '.' | ',' | ':' | ';' | '\'' | '"' | ' '
            ) {
                0.36
            } else if matches!(ch, 'm' | 'w' | 'M' | 'W' | '@' | '%') {
                0.94
            } else if ch.is_ascii_uppercase() {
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
    text_annotation_box_scaled(origin, content, style, 1.0)
}

/// HiDPI-aware visual box metrics `(min, max)` matching `render_text_svg` padding & border 1:1.
pub fn text_annotation_box_scaled(
    origin: Vec2,
    content: &str,
    style: &AnnotationStyle,
    ui_scale: f32,
) -> (Vec2, Vec2) {
    let sc = ui_scale.clamp(0.5, 4.0);
    let fs = style.font_size.max(10.0 * sc);
    let line_height = fs * 1.35;
    let has_bg = style.text_bg != TextBackground::None;
    let glyph_stroke_w = if style.outline_width > 0.5 * sc {
        style.outline_width * 2.0
    } else {
        0.0
    };
    let outline_pad = if has_bg && glyph_stroke_w > 0.5 * sc {
        glyph_stroke_w * 0.35
    } else {
        0.0
    };
    let pad_x = if has_bg {
        (fs * 0.45).max(7.0 * sc) + outline_pad
    } else {
        0.0
    };
    let pad_y = if has_bg {
        (fs * 0.22).max(4.0 * sc) + outline_pad * 0.7
    } else {
        0.0
    };
    let border = if style.text_bg == TextBackground::Bordered {
        2.0 * sc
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

/// Snap an endpoint relative to `start` onto the nearest `step_deg`-degree ray (e.g., 15° or 45°).
pub fn snap_point_angle_deg(start: Vec2, current: Vec2, step_deg: f32) -> Vec2 {
    let dx = current.x - start.x;
    let dy = current.y - start.y;
    let len = dx.hypot(dy);
    if len < 1e-3 {
        return current;
    }
    let angle = dy.atan2(dx);
    let step = step_deg.to_radians();
    let snapped = (angle / step).round() * step;
    Vec2::new(start.x + len * snapped.cos(), start.y + len * snapped.sin())
}

impl AnnotationItem {
    /// Construct a fresh unrotated annotation item.
    pub fn new(style: AnnotationStyle, geometry: AnnotationGeometry) -> Self {
        Self {
            id: AnnotationId(0),
            style,
            geometry,
            z_index: 0,
            rotation_rad: 0.0,
        }
    }

    /// Return the owning `AnnotationTool` so `Select` mode shows the complete inspector for any item.
    pub fn tool_kind(&self) -> AnnotationTool {
        match &self.geometry {
            AnnotationGeometry::Rect { .. } => AnnotationTool::Rect,
            AnnotationGeometry::Ellipse { .. } => AnnotationTool::Ellipse,
            AnnotationGeometry::Polyline { .. } => AnnotationTool::Polyline,
            AnnotationGeometry::Arrow { .. } => AnnotationTool::Arrow,
            AnnotationGeometry::Freehand { is_highlighter, .. } => {
                if *is_highlighter {
                    AnnotationTool::Highlighter
                } else {
                    AnnotationTool::Brush
                }
            }
            AnnotationGeometry::Spotlight { .. } => AnnotationTool::Spotlight,
            AnnotationGeometry::Text { .. } => AnnotationTool::Text,
            AnnotationGeometry::StepNumber { .. } => AnnotationTool::StepNumber,
            AnnotationGeometry::Mosaic { .. }
            | AnnotationGeometry::GaussianBlur { .. }
            | AnnotationGeometry::RedactRect { .. } => AnnotationTool::Mosaic,
            AnnotationGeometry::AnnotationEraser { .. } => AnnotationTool::Eraser,
        }
    }

    /// Whether this annotation modifies underlying screenshot pixels (Blur / Pixelate redaction).
    pub fn is_redaction(&self) -> bool {
        matches!(
            self.geometry,
            AnnotationGeometry::Mosaic { .. }
                | AnnotationGeometry::GaussianBlur { .. }
                | AnnotationGeometry::RedactRect { .. }
        )
    }

    /// Whether this annotation uses a free-rotation lollipop handle (Arrows rotate directly via endpoints).
    pub fn supports_rotation(&self) -> bool {
        !matches!(
            self.geometry,
            AnnotationGeometry::Arrow { .. }
                | AnnotationGeometry::Polyline { .. }
                | AnnotationGeometry::AnnotationEraser { .. }
        )
    }

    /// Whether this annotation uses the cached Retina SVG bitmap renderer in live preview
    /// (ALL Text and StepNumber items use `usvg`/`resvg` for 100% 1:1 font/baseline/pill parity
    /// with offscreen PNG export and zero handle-alignment jump when rotating or exporting!).
    pub fn needs_rich_text_bitmap(&self) -> bool {
        matches!(
            self.geometry,
            AnnotationGeometry::Text { .. } | AnnotationGeometry::StepNumber { .. }
        )
    }

    /// Signed rotation angle normalized into `[-180, 180]` degrees (`0°` = upright, negative = CCW, positive = CW).
    pub fn rotation_degrees(&self) -> f32 {
        normalize_signed_degrees(self.rotation_rad.to_degrees())
    }

    /// Geometric center of this annotation before rotation (its rotation pivot).
    pub fn pivot(&self) -> Option<Vec2> {
        let (bmin, bmax) = self.unrotated_bounds()?;
        Some(Vec2::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5))
    }

    /// Four oriented selection-box corners `[TL, TR, BR, BL]` expanded by `halo` in world coordinates.
    pub fn oriented_corners(&self, halo: f32) -> Option<[Vec2; 4]> {
        let (bmin, bmax) = self.unrotated_bounds()?;
        let pivot = Vec2::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5);
        let x0 = bmin.x - halo;
        let y0 = bmin.y - halo;
        let x1 = bmax.x + halo;
        let y1 = bmax.y + halo;
        let raw = [
            Vec2::new(x0, y0),
            Vec2::new(x1, y0),
            Vec2::new(x1, y1),
            Vec2::new(x0, y1),
        ];
        Some(raw.map(|p| rotate_vec2(p, pivot, self.rotation_rad)))
    }

    /// World position of the circular rotation lollipop handle above top-center.
    pub fn rotate_handle_pos(&self, halo: f32) -> Option<Vec2> {
        if !self.supports_rotation() {
            return None;
        }
        let (bmin, bmax) = self.unrotated_bounds()?;
        let pivot = Vec2::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5);
        let top_stem = Vec2::new(pivot.x, bmin.y - halo - ROTATE_HANDLE_OFFSET);
        Some(rotate_vec2(top_stem, pivot, self.rotation_rad))
    }

    /// World position for the Photoshop outer-corner rotation indicator just outside `corner`.
    pub fn corner_rotate_indicator_pos(&self, corner: ResizeHandle, halo: f32) -> Option<Vec2> {
        if !self.supports_rotation() || !corner.is_corner() {
            return None;
        }
        let (bmin, bmax) = self.unrotated_bounds()?;
        let pivot = Vec2::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5);
        let hmin = Vec2::new(bmin.x - halo, bmin.y - halo);
        let hmax = Vec2::new(bmax.x + halo, bmax.y + halo);
        let c = corner.anchor_vec2(hmin, hmax);
        let (sx, sy) = match corner {
            ResizeHandle::NorthWest => (-1.0_f32, -1.0_f32),
            ResizeHandle::NorthEast => (1.0, -1.0),
            ResizeHandle::SouthWest => (-1.0, 1.0),
            ResizeHandle::SouthEast => (1.0, 1.0),
            _ => return None,
        };
        let offset = 15.0_f32;
        Some(rotate_vec2(
            Vec2::new(c.x + sx * offset, c.y + sy * offset),
            pivot,
            self.rotation_rad,
        ))
    }

    /// Hit-test direct-manipulation handles (`ArrowStart`/`ArrowEnd`, `PolylineVertex`, `Rotate`,
    /// 8 oriented `Box(ResizeHandle)` dots, and Photoshop outer-corner `CornerRotate` zones)
    /// for a currently selected annotation.
    pub fn hit_test_handle(&self, pt: Vec2, tol: f32) -> Option<AnnotationHandle> {
        let hit_r = tol.max(8.0);
        match &self.geometry {
            AnnotationGeometry::Arrow { start, end, .. } => {
                if point_distance(pt, *end) <= hit_r {
                    return Some(AnnotationHandle::ArrowEnd);
                }
                if point_distance(pt, *start) <= hit_r {
                    return Some(AnnotationHandle::ArrowStart);
                }
                return None;
            }
            AnnotationGeometry::Polyline { points } => {
                for (idx, &v) in points.iter().enumerate() {
                    if point_distance(pt, v) <= hit_r {
                        return Some(AnnotationHandle::PolylineVertex(idx));
                    }
                }
                return None;
            }
            _ => {}
        }

        const HALO: f32 = 4.0;
        if let Some(rot_pt) = self.rotate_handle_pos(HALO)
            && point_distance(pt, rot_pt) <= hit_r + 2.0
        {
            return Some(AnnotationHandle::Rotate);
        }

        let (bmin, bmax) = self.unrotated_bounds()?;
        let pivot = Vec2::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5);
        let hmin = Vec2::new(bmin.x - HALO, bmin.y - HALO);
        let hmax = Vec2::new(bmax.x + HALO, bmax.y + HALO);

        // Test 4 corners first (higher priority than edge midpoints on compact items).
        for handle in [
            ResizeHandle::NorthWest,
            ResizeHandle::NorthEast,
            ResizeHandle::SouthWest,
            ResizeHandle::SouthEast,
            ResizeHandle::North,
            ResizeHandle::South,
            ResizeHandle::West,
            ResizeHandle::East,
        ] {
            let world = rotate_vec2(handle.anchor_vec2(hmin, hmax), pivot, self.rotation_rad);
            if point_distance(pt, world) <= hit_r {
                return Some(AnnotationHandle::Box(handle));
            }
        }

        // Photoshop-style outer-corner rotation zone directly outside each of the 4 corner dots.
        if self.supports_rotation() {
            let local = inv_rotate_vec2(pt, pivot, self.rotation_rad);
            let inside_box =
                local.x >= hmin.x && local.x <= hmax.x && local.y >= hmin.y && local.y <= hmax.y;
            if !inside_box {
                let outer_r = hit_r + 18.0;
                for (corner, sx, sy) in [
                    (ResizeHandle::NorthWest, -1.0_f32, -1.0_f32),
                    (ResizeHandle::NorthEast, 1.0, -1.0),
                    (ResizeHandle::SouthWest, -1.0, 1.0),
                    (ResizeHandle::SouthEast, 1.0, 1.0),
                ] {
                    let c = corner.anchor_vec2(hmin, hmax);
                    let dx = local.x - c.x;
                    let dy = local.y - c.y;
                    let dist = dx.hypot(dy);
                    if dist <= outer_r && dx * sx >= -4.0 && dy * sy >= -4.0 {
                        return Some(AnnotationHandle::CornerRotate(corner));
                    }
                }
            }
        }
        None
    }

    /// Apply a style change to this annotation AND keep geometry-backed properties in sync
    /// (corner radius, arrow head size, step badge radius, text bold, blur/pixelate live conversion).
    /// Whether it may show what it covers stays as it was drawn.
    pub fn apply_style_sync(&mut self, style: AnnotationStyle) {
        self.style = AnnotationStyle {
            mosaic_from_original: self.style.mosaic_from_original,
            ..style
        };
        match &mut self.geometry {
            AnnotationGeometry::Rect { corner_radius, .. }
            | AnnotationGeometry::Spotlight { corner_radius, .. } => {
                *corner_radius = style.corner_radius.max(0.0);
            }
            AnnotationGeometry::Arrow { head_size, .. } => {
                *head_size = (style.stroke_width * 4.2).max(14.0);
            }
            AnnotationGeometry::Text { bold, .. } => {
                *bold = style.text_bold;
            }
            AnnotationGeometry::StepNumber { radius, .. } => {
                *radius = step_badge_radius(style.font_size);
            }
            AnnotationGeometry::RedactRect {
                effect,
                block_size,
                sigma,
                ..
            } => {
                *effect = style.mosaic_effect;
                *block_size = style.mosaic_block_size.clamp(3, 32);
                *sigma = style.blur_sigma.clamp(1.0, 30.0);
            }
            AnnotationGeometry::Mosaic {
                strokes,
                brush_radius,
                block_size,
            } => {
                let new_r = (style.stroke_width * 0.5).clamp(3.0, 48.0);
                if style.mosaic_effect == MosaicEffect::Blur {
                    let pts = std::mem::take(strokes);
                    self.geometry = AnnotationGeometry::GaussianBlur {
                        strokes: pts,
                        brush_radius: new_r,
                        sigma: style.blur_sigma.clamp(1.0, 30.0),
                    };
                } else {
                    *brush_radius = new_r;
                    *block_size = style.mosaic_block_size.clamp(3, 32);
                }
            }
            AnnotationGeometry::GaussianBlur {
                strokes,
                brush_radius,
                sigma,
            } => {
                let new_r = (style.stroke_width * 0.5).clamp(3.0, 48.0);
                if style.mosaic_effect == MosaicEffect::Pixelate {
                    let pts = std::mem::take(strokes);
                    self.geometry = AnnotationGeometry::Mosaic {
                        strokes: pts,
                        brush_radius: new_r,
                        block_size: style.mosaic_block_size.clamp(3, 32),
                    };
                } else {
                    *brush_radius = new_r;
                    *sigma = style.blur_sigma.clamp(1.0, 30.0);
                }
            }
            _ => {}
        }
    }

    /// Photoshop-grade box resize supporting rotated frames, `Shift` proportional aspect lock,
    /// and `Alt/Option` symmetric center-anchor scaling while keeping the opposite anchor pinned.
    pub fn resize_with_handle(
        before: &Self,
        handle: ResizeHandle,
        cursor_world: Vec2,
        keep_aspect: bool,
        from_center: bool,
    ) -> Self {
        let Some((bmin, bmax)) = before.unrotated_bounds() else {
            return before.clone();
        };
        let old_w = (bmax.x - bmin.x).max(4.0);
        let old_h = (bmax.y - bmin.y).max(4.0);
        let old_pivot = Vec2::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5);
        let theta = before.rotation_rad;
        let local = inv_rotate_vec2(cursor_world, old_pivot, theta);

        let mut x0 = bmin.x;
        let mut y0 = bmin.y;
        let mut x1 = bmax.x;
        let mut y1 = bmax.y;

        let moves_w = matches!(
            handle,
            ResizeHandle::West | ResizeHandle::NorthWest | ResizeHandle::SouthWest
        );
        let moves_e = matches!(
            handle,
            ResizeHandle::East | ResizeHandle::NorthEast | ResizeHandle::SouthEast
        );
        let moves_n = matches!(
            handle,
            ResizeHandle::North | ResizeHandle::NorthWest | ResizeHandle::NorthEast
        );
        let moves_s = matches!(
            handle,
            ResizeHandle::South | ResizeHandle::SouthWest | ResizeHandle::SouthEast
        );

        const MIN_DIM: f32 = 10.0;

        if from_center {
            if moves_w || moves_e {
                let half_w = (local.x - old_pivot.x).abs().max(MIN_DIM * 0.5);
                x0 = old_pivot.x - half_w;
                x1 = old_pivot.x + half_w;
            }
            if moves_n || moves_s {
                let half_h = (local.y - old_pivot.y).abs().max(MIN_DIM * 0.5);
                y0 = old_pivot.y - half_h;
                y1 = old_pivot.y + half_h;
            }
        } else {
            if moves_w {
                x0 = local.x.min(bmax.x - MIN_DIM);
            }
            if moves_e {
                x1 = local.x.max(bmin.x + MIN_DIM);
            }
            if moves_n {
                y0 = local.y.min(bmax.y - MIN_DIM);
            }
            if moves_s {
                y1 = local.y.max(bmin.y + MIN_DIM);
            }
        }

        let force_aspect = keep_aspect
            || matches!(
                before.geometry,
                AnnotationGeometry::Text { .. } | AnnotationGeometry::StepNumber { .. }
            );
        if force_aspect {
            let cur_w = (x1 - x0).max(MIN_DIM);
            let cur_h = (y1 - y0).max(MIN_DIM);
            let (target_w, target_h) = if handle.is_corner() {
                let sx = cur_w / old_w;
                let sy = cur_h / old_h;
                let raw_s = if (sx - 1.0).abs() >= (sy - 1.0).abs() {
                    sx
                } else {
                    sy
                };
                let min_s = MIN_DIM / old_w.min(old_h).max(1.0);
                let s = raw_s.max(min_s);
                (old_w * s, old_h * s)
            } else if moves_w || moves_e {
                let s = (cur_w / old_w).max(MIN_DIM / old_w.min(old_h).max(1.0));
                (old_w * s, old_h * s)
            } else {
                let s = (cur_h / old_h).max(MIN_DIM / old_w.min(old_h).max(1.0));
                (old_w * s, old_h * s)
            };

            if from_center {
                x0 = old_pivot.x - target_w * 0.5;
                x1 = old_pivot.x + target_w * 0.5;
                y0 = old_pivot.y - target_h * 0.5;
                y1 = old_pivot.y + target_h * 0.5;
            } else {
                if moves_w {
                    x0 = bmax.x - target_w;
                } else if moves_e {
                    x1 = bmin.x + target_w;
                } else {
                    x0 = old_pivot.x - target_w * 0.5;
                    x1 = old_pivot.x + target_w * 0.5;
                }
                if moves_n {
                    y0 = bmax.y - target_h;
                } else if moves_s {
                    y1 = bmin.y + target_h;
                } else {
                    y0 = old_pivot.y - target_h * 0.5;
                    y1 = old_pivot.y + target_h * 0.5;
                }
            }
        }

        let new_pivot = Vec2::new((x0 + x1) * 0.5, (y0 + y1) * 0.5);
        // Compensate pivot shift in world coordinates so the opposite anchor corner never drifts when rotated.
        let local_shift = Vec2::new(new_pivot.x - old_pivot.x, new_pivot.y - old_pivot.y);
        let world_delta = if theta.abs() > 1e-6 {
            let (s, c) = theta.sin_cos();
            let rot_shift = Vec2::new(
                local_shift.x * c - local_shift.y * s,
                local_shift.x * s + local_shift.y * c,
            );
            Vec2::new(rot_shift.x - local_shift.x, rot_shift.y - local_shift.y)
        } else {
            Vec2::new(0.0, 0.0)
        };

        let rx0 = x0 + world_delta.x;
        let ry0 = y0 + world_delta.y;
        let rx1 = x1 + world_delta.x;
        let ry1 = y1 + world_delta.y;
        let new_w = (rx1 - rx0).max(MIN_DIM);
        let new_h = (ry1 - ry0).max(MIN_DIM);

        let mut after = before.clone();
        let shape_outset = shape_visual_outset(&before.style);

        match &mut after.geometry {
            AnnotationGeometry::Rect { min, max, .. } => {
                let inset = shape_outset
                    .min((new_w * 0.5 - 2.0).max(0.0))
                    .min((new_h * 0.5 - 2.0).max(0.0));
                *min = Vec2::new(rx0 + inset, ry0 + inset);
                *max = Vec2::new(rx1 - inset, ry1 - inset);
            }
            AnnotationGeometry::Spotlight { min, max, .. } => {
                *min = Vec2::new(rx0 + 0.75, ry0 + 0.75);
                *max = Vec2::new(rx1 - 0.75, ry1 - 0.75);
            }
            AnnotationGeometry::RedactRect { min, max, .. } => {
                *min = Vec2::new(rx0, ry0);
                *max = Vec2::new(rx1, ry1);
            }
            AnnotationGeometry::Ellipse { center, radii } => {
                let inset = shape_outset
                    .min((new_w * 0.5 - 2.0).max(0.0))
                    .min((new_h * 0.5 - 2.0).max(0.0));
                *center = Vec2::new((rx0 + rx1) * 0.5, (ry0 + ry1) * 0.5);
                *radii = Vec2::new(
                    (new_w * 0.5 - inset).max(2.0),
                    (new_h * 0.5 - inset).max(2.0),
                );
            }
            AnnotationGeometry::Text {
                origin,
                content,
                bold,
                ..
            } => {
                let scale = ((new_w / old_w) + (new_h / old_h)) * 0.5;
                after.style.font_size = (before.style.font_size * scale).clamp(10.0, 160.0);
                let mut measure_st = after.style;
                measure_st.text_bold = measure_st.text_bold || *bold;
                let (m0, m1) = text_annotation_box(Vec2::new(0.0, 0.0), content, &measure_st);
                let actual_w = (m1.x - m0.x).max(MIN_DIM);
                let actual_h = (m1.y - m0.y).max(MIN_DIM);
                let (ax0, ax1) = if from_center {
                    (old_pivot.x - actual_w * 0.5, old_pivot.x + actual_w * 0.5)
                } else if moves_w {
                    (bmax.x - actual_w, bmax.x)
                } else if moves_e {
                    (bmin.x, bmin.x + actual_w)
                } else {
                    (old_pivot.x - actual_w * 0.5, old_pivot.x + actual_w * 0.5)
                };
                let (ay0, ay1) = if from_center {
                    (old_pivot.y - actual_h * 0.5, old_pivot.y + actual_h * 0.5)
                } else if moves_n {
                    (bmax.y - actual_h, bmax.y)
                } else if moves_s {
                    (bmin.y, bmin.y + actual_h)
                } else {
                    (old_pivot.y - actual_h * 0.5, old_pivot.y + actual_h * 0.5)
                };
                let ap = Vec2::new((ax0 + ax1) * 0.5, (ay0 + ay1) * 0.5);
                let ls = Vec2::new(ap.x - old_pivot.x, ap.y - old_pivot.y);
                let wd = if theta.abs() > 1e-6 {
                    let (s, c) = theta.sin_cos();
                    Vec2::new((ls.x * c - ls.y * s) - ls.x, (ls.x * s + ls.y * c) - ls.y)
                } else {
                    Vec2::new(0.0, 0.0)
                };
                *origin = Vec2::new(ax0 + wd.x, ay0 + wd.y);
            }
            AnnotationGeometry::StepNumber { center, radius, .. } => {
                let ring_half = if before.style.outline_width > 0.5 {
                    before.style.outline_width * 0.5
                } else {
                    0.0
                };
                let new_r = (new_w.min(new_h) * 0.5 - ring_half).clamp(10.0, 64.0);
                let actual_side = (new_r + ring_half) * 2.0;
                let (ax0, ax1) = if from_center {
                    (
                        old_pivot.x - actual_side * 0.5,
                        old_pivot.x + actual_side * 0.5,
                    )
                } else if moves_w {
                    (bmax.x - actual_side, bmax.x)
                } else if moves_e {
                    (bmin.x, bmin.x + actual_side)
                } else {
                    (
                        old_pivot.x - actual_side * 0.5,
                        old_pivot.x + actual_side * 0.5,
                    )
                };
                let (ay0, ay1) = if from_center {
                    (
                        old_pivot.y - actual_side * 0.5,
                        old_pivot.y + actual_side * 0.5,
                    )
                } else if moves_n {
                    (bmax.y - actual_side, bmax.y)
                } else if moves_s {
                    (bmin.y, bmin.y + actual_side)
                } else {
                    (
                        old_pivot.y - actual_side * 0.5,
                        old_pivot.y + actual_side * 0.5,
                    )
                };
                let ap = Vec2::new((ax0 + ax1) * 0.5, (ay0 + ay1) * 0.5);
                let ls = Vec2::new(ap.x - old_pivot.x, ap.y - old_pivot.y);
                let wd = if theta.abs() > 1e-6 {
                    let (s, c) = theta.sin_cos();
                    Vec2::new((ls.x * c - ls.y * s) - ls.x, (ls.x * s + ls.y * c) - ls.y)
                } else {
                    Vec2::new(0.0, 0.0)
                };
                *center = Vec2::new(ap.x + wd.x, ap.y + wd.y);
                *radius = new_r;
                after.style.font_size = (new_r / 0.78).clamp(10.0, 120.0);
            }
            AnnotationGeometry::Freehand {
                points,
                is_highlighter,
            } => {
                let sw = before.style.stroke_width.max(1.0);
                let ow = before.style.outline_width.max(0.0);
                let pad = if *is_highlighter {
                    sw.max(4.0) * 0.5 + ow
                } else {
                    sw * 0.5 + ow
                };
                let raw_inner_w = old_w - pad * 2.0;
                let raw_inner_h = old_h - pad * 2.0;
                let inner_new_w = (new_w - pad * 2.0).max(0.0);
                let inner_new_h = (new_h - pad * 2.0).max(0.0);
                for sp in points {
                    let tx = if raw_inner_w > 1.0 {
                        ((sp.pos.x - (bmin.x + pad)) / raw_inner_w).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    let ty = if raw_inner_h > 1.0 {
                        ((sp.pos.y - (bmin.y + pad)) / raw_inner_h).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    sp.pos = Vec2::new(rx0 + pad + tx * inner_new_w, ry0 + pad + ty * inner_new_h);
                }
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
                let pad = *brush_radius;
                let raw_inner_w = old_w - pad * 2.0;
                let raw_inner_h = old_h - pad * 2.0;
                let scale = ((new_w / old_w) + (new_h / old_h)) * 0.5;
                let new_pad = (pad * scale).clamp(3.0, 64.0);
                let inner_new_w = (new_w - new_pad * 2.0).max(0.0);
                let inner_new_h = (new_h - new_pad * 2.0).max(0.0);
                for p in strokes {
                    let tx = if raw_inner_w > 1.0 {
                        ((p.x - (bmin.x + pad)) / raw_inner_w).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    let ty = if raw_inner_h > 1.0 {
                        ((p.y - (bmin.y + pad)) / raw_inner_h).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    *p = Vec2::new(
                        rx0 + new_pad + tx * inner_new_w,
                        ry0 + new_pad + ty * inner_new_h,
                    );
                }
                *brush_radius = new_pad;
                after.style.stroke_width = (new_pad * 2.0).clamp(6.0, 96.0);
            }
            AnnotationGeometry::Polyline { points } => {
                let pad =
                    before.style.stroke_width.max(1.0) * 0.5 + before.style.outline_width.max(0.0);
                let raw_inner_w = old_w - pad * 2.0;
                let raw_inner_h = old_h - pad * 2.0;
                let inner_new_w = (new_w - pad * 2.0).max(0.0);
                let inner_new_h = (new_h - pad * 2.0).max(0.0);
                for p in points {
                    let tx = if raw_inner_w > 1.0 {
                        ((p.x - (bmin.x + pad)) / raw_inner_w).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    let ty = if raw_inner_h > 1.0 {
                        ((p.y - (bmin.y + pad)) / raw_inner_h).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    *p = Vec2::new(rx0 + pad + tx * inner_new_w, ry0 + pad + ty * inner_new_h);
                }
            }
            AnnotationGeometry::Arrow { start, end, .. } => {
                let map_pt = |p: Vec2| {
                    let tx = (p.x - bmin.x) / old_w;
                    let ty = (p.y - bmin.y) / old_h;
                    Vec2::new(rx0 + tx * new_w, ry0 + ty * new_h)
                };
                *start = map_pt(*start);
                *end = map_pt(*end);
            }
            AnnotationGeometry::AnnotationEraser { .. } => {}
        }

        after
    }

    /// Move an Arrow endpoint (`ArrowStart`/`ArrowEnd`) or Polyline vertex freely (`Shift` snaps angle).
    pub fn move_endpoint_handle(
        before: &Self,
        handle: AnnotationHandle,
        cursor: Vec2,
        shift_snap: bool,
    ) -> Self {
        let mut after = before.clone();
        match (&mut after.geometry, handle) {
            (AnnotationGeometry::Arrow { start, end, .. }, AnnotationHandle::ArrowStart) => {
                *start = if shift_snap {
                    snap_point_angle_deg(*end, cursor, 15.0)
                } else {
                    cursor
                };
            }
            (AnnotationGeometry::Arrow { start, end, .. }, AnnotationHandle::ArrowEnd) => {
                *end = if shift_snap {
                    snap_point_angle_deg(*start, cursor, 15.0)
                } else {
                    cursor
                };
            }
            (AnnotationGeometry::Polyline { points }, AnnotationHandle::PolylineVertex(idx))
                if idx < points.len() =>
            {
                let anchor = if idx > 0 {
                    Some(points[idx - 1])
                } else if points.len() > 1 {
                    Some(points[1])
                } else {
                    None
                };
                points[idx] = match (shift_snap, anchor) {
                    (true, Some(a)) => snap_point_angle_deg(a, cursor, 45.0),
                    _ => cursor,
                };
            }
            _ => {}
        }
        after
    }

    /// Rotate an annotation freely around its center toward `cursor` (`Shift` snaps to 15° steps).
    pub fn rotate_toward(before: &Self, cursor: Vec2, shift_snap_15: bool) -> Self {
        let Some(pivot) = before.pivot() else {
            return before.clone();
        };
        let dx = cursor.x - pivot.x;
        let dy = cursor.y - pivot.y;
        if dx.hypot(dy) < 2.0 {
            return before.clone();
        }
        // Top-center rotate handle sits at -Y (angle = -PI/2), so +FRAC_PI_2 yields 0° at top.
        let mut angle = dy.atan2(dx) + std::f32::consts::FRAC_PI_2;
        if shift_snap_15 {
            let step = 15.0_f32.to_radians();
            angle = (angle / step).round() * step;
        }
        let mut after = before.clone();
        after.rotation_rad = normalize_signed_degrees(angle.to_degrees()).to_radians();
        after
    }

    /// Rotate an annotation smoothly by relative pointer angle delta around its center from
    /// `drag_start` to `cursor` (zero jump whether grabbed from any outer corner or top knob!).
    pub fn rotate_by_drag(
        before: &Self,
        drag_start: Vec2,
        cursor: Vec2,
        shift_snap_15: bool,
    ) -> Self {
        let Some(pivot) = before.pivot() else {
            return before.clone();
        };
        let sdx = drag_start.x - pivot.x;
        let sdy = drag_start.y - pivot.y;
        let cdx = cursor.x - pivot.x;
        let cdy = cursor.y - pivot.y;
        if sdx.hypot(sdy) < 2.0 || cdx.hypot(cdy) < 2.0 {
            return before.clone();
        }
        let mut angle = before.rotation_rad + (cdy.atan2(cdx) - sdy.atan2(sdx));
        if shift_snap_15 {
            let step = 15.0_f32.to_radians();
            angle = (angle / step).round() * step;
        }
        let mut after = before.clone();
        after.rotation_rad = normalize_signed_degrees(angle.to_degrees()).to_radians();
        after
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
            outline_width: if self.style.outline_width <= 0.5 {
                0.0
            } else {
                self.style.outline_width * scale
            },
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
            rotation_rad: self.rotation_rad,
        }
    }

    /// Hit test an annotation in logical selection coordinates (automatically honors `rotation_rad`).
    pub fn hit_test(&self, pt: Vec2, tolerance: f32) -> bool {
        let pt = if self.rotation_rad.abs() > 1e-5
            && let Some(pivot) = self.pivot()
        {
            inv_rotate_vec2(pt, pivot, self.rotation_rad)
        } else {
            pt
        };
        let tol = tolerance
            .max(self.style.stroke_width * 0.75 + self.style.outline_width)
            .max(6.0);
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
                let poly = ellipse_points(*center, Vec2::new(rx, ry), 48);
                let near_perimeter = (0..poly.len()).any(|i| {
                    point_to_segment_distance(pt, poly[i], poly[(i + 1) % poly.len()]) <= tol
                });
                if self.style.has_fill() {
                    dist <= 1.0 || near_perimeter
                } else {
                    near_perimeter
                }
            }
            AnnotationGeometry::Polyline { points } => points
                .windows(2)
                .any(|w| point_to_segment_distance(pt, w[0], w[1]) <= tol),
            AnnotationGeometry::Arrow {
                start,
                end,
                head_size,
            } => {
                if point_to_segment_distance(pt, *start, *end) <= tol {
                    return true;
                }
                match self.style.arrow_style {
                    ArrowStyle::Tapered => {
                        if let Some(poly) = compute_tapered_arrow_polygon(
                            *start,
                            *end,
                            self.style.stroke_width.max(1.0),
                            *head_size,
                        ) {
                            (0..poly.len()).any(|i| {
                                point_to_segment_distance(pt, poly[i], poly[(i + 1) % poly.len()])
                                    <= tol
                            })
                        } else {
                            false
                        }
                    }
                    ArrowStyle::Single | ArrowStyle::Double => {
                        let hit_head = |a: Vec2, b: Vec2| {
                            compute_arrow_head(a, b, *head_size).is_some_and(|tri| {
                                (0..3).any(|i| {
                                    point_to_segment_distance(pt, tri[i], tri[(i + 1) % 3]) <= tol
                                })
                            })
                        };
                        hit_head(*start, *end)
                            || (self.style.arrow_style == ArrowStyle::Double
                                && hit_head(*end, *start))
                    }
                }
            }
            AnnotationGeometry::Freehand { points, .. } => freehand_curve_hit_test(points, pt, tol),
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
                if strokes.len() == 1 {
                    point_distance(pt, strokes[0]) <= r
                } else {
                    strokes.windows(2).any(|w| {
                        let a = w[0];
                        let b = w[1];
                        pt.x >= a.x.min(b.x) - r
                            && pt.x <= a.x.max(b.x) + r
                            && pt.y >= a.y.min(b.y) - r
                            && pt.y <= a.y.max(b.y) + r
                            && point_to_segment_distance(pt, a, b) <= r
                    })
                }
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

    /// Exact local (unrotated) visual bounding box `(min, max)` matching painted pixels 1:1.
    pub fn unrotated_bounds(&self) -> Option<(Vec2, Vec2)> {
        let sw = self.style.stroke_width.max(1.0);
        let ow = self.style.outline_width.max(0.0);
        let shape_outset = shape_visual_outset(&self.style);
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
                bounds_of_points(points.iter().copied(), sw * 0.5 + ow)
            }
            AnnotationGeometry::Arrow {
                start,
                end,
                head_size,
            } => match self.style.arrow_style {
                ArrowStyle::Tapered => {
                    if let Some(poly) = compute_tapered_arrow_polygon(*start, *end, sw, *head_size)
                    {
                        bounds_of_points(poly.into_iter(), 0.5 + ow)
                    } else {
                        bounds_of_points([*start, *end].into_iter(), sw * 0.5 + ow)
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
                    bounds_of_points(pts.into_iter(), sw * 0.5 + ow)
                }
            },
            AnnotationGeometry::Freehand {
                points,
                is_highlighter,
            } => {
                let half = if *is_highlighter {
                    sw.max(4.0) * 0.5 + ow
                } else {
                    sw * 0.5 + ow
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
                let ring_w = if ow > 0.5 { ow } else { 0.0 };
                let r = base_r + ring_w * 0.5;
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

    /// World-space axis-aligned bounding box (accounts for `rotation_rad` when non-zero).
    pub fn bounding_box(&self) -> Option<(Vec2, Vec2)> {
        if self.rotation_rad.abs() <= 1e-5 {
            return self.unrotated_bounds();
        }
        let corners = self.oriented_corners(0.0)?;
        bounds_of_points(corners.into_iter(), 0.0)
    }

    /// Rotate this annotation 90° clockwise inside `(old_w, old_h)` (`(x, y) -> (old_h - y, x)`).
    pub fn rotate_90_cw_in_box(&mut self, old_w: f32, old_h: f32) {
        let _ = old_w;
        let map = |p: Vec2| Vec2::new(old_h - p.y, p.x);
        self.apply_quarter_turn(map, std::f32::consts::FRAC_PI_2);
    }

    /// Rotate this annotation 90° counter-clockwise inside `(old_w, old_h)` (`(x, y) -> (y, old_w - x)`).
    pub fn rotate_90_ccw_in_box(&mut self, old_w: f32, _old_h: f32) {
        let map = |p: Vec2| Vec2::new(p.y, old_w - p.x);
        self.apply_quarter_turn(map, -std::f32::consts::FRAC_PI_2);
    }

    fn apply_quarter_turn(&mut self, map: impl Fn(Vec2) -> Vec2, delta_rad: f32) {
        if matches!(
            self.geometry,
            AnnotationGeometry::Text { .. } | AnnotationGeometry::StepNumber { .. }
        ) {
            self.rotation_rad =
                normalize_signed_degrees((self.rotation_rad + delta_rad).to_degrees()).to_radians();
        }
        match &mut self.geometry {
            AnnotationGeometry::Rect { min, max, .. }
            | AnnotationGeometry::Spotlight { min, max, .. }
            | AnnotationGeometry::RedactRect { min, max, .. } => {
                let c = Vec2::new((min.x + max.x) * 0.5, (min.y + max.y) * 0.5);
                let hw = (max.x - min.x).abs() * 0.5;
                let hh = (max.y - min.y).abs() * 0.5;
                let nc = map(c);
                *min = Vec2::new(nc.x - hh, nc.y - hw);
                *max = Vec2::new(nc.x + hh, nc.y + hw);
            }
            AnnotationGeometry::Ellipse { center, radii } => {
                *center = map(*center);
                *radii = Vec2::new(radii.y, radii.x);
            }
            AnnotationGeometry::Polyline { points } => {
                for p in points {
                    *p = map(*p);
                }
            }
            AnnotationGeometry::Arrow { start, end, .. } => {
                *start = map(*start);
                *end = map(*end);
            }
            AnnotationGeometry::Freehand { points, .. } => {
                for p in points {
                    p.pos = map(p.pos);
                }
            }
            AnnotationGeometry::Text {
                origin,
                content,
                bold,
                ..
            } => {
                let mut st = self.style;
                st.text_bold = st.text_bold || *bold;
                let (bmin, bmax) = text_annotation_box(*origin, content, &st);
                let c = Vec2::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5);
                let nc = map(c);
                origin.x += nc.x - c.x;
                origin.y += nc.y - c.y;
            }
            AnnotationGeometry::StepNumber { center, .. } => {
                *center = map(*center);
            }
            AnnotationGeometry::Mosaic { strokes, .. }
            | AnnotationGeometry::GaussianBlur { strokes, .. } => {
                for p in strokes {
                    *p = map(*p);
                }
            }
            AnnotationGeometry::AnnotationEraser { points, .. } => {
                for p in points {
                    *p = map(*p);
                }
            }
        }
    }

    /// Flip this annotation horizontally across `width` (`(x, y) -> (width - x, y)`).
    pub fn flip_horizontal_in_box(&mut self, width: f32) {
        self.apply_mirror(|p| Vec2::new(width - p.x, p.y));
    }

    /// Flip this annotation vertically across `height` (`(x, y) -> (x, height - y)`).
    pub fn flip_vertical_in_box(&mut self, height: f32) {
        self.apply_mirror(|p| Vec2::new(p.x, height - p.y));
    }

    fn apply_mirror(&mut self, map: impl Fn(Vec2) -> Vec2) {
        if self.rotation_rad.abs() > 1e-6 {
            self.rotation_rad =
                normalize_signed_degrees(-self.rotation_rad.to_degrees()).to_radians();
        }
        match &mut self.geometry {
            AnnotationGeometry::Rect { min, max, .. }
            | AnnotationGeometry::Spotlight { min, max, .. }
            | AnnotationGeometry::RedactRect { min, max, .. } => {
                let p0 = map(*min);
                let p1 = map(*max);
                *min = Vec2::new(p0.x.min(p1.x), p0.y.min(p1.y));
                *max = Vec2::new(p0.x.max(p1.x), p0.y.max(p1.y));
            }
            AnnotationGeometry::Ellipse { center, .. } => {
                *center = map(*center);
            }
            AnnotationGeometry::Polyline { points } => {
                for p in points {
                    *p = map(*p);
                }
            }
            AnnotationGeometry::Arrow { start, end, .. } => {
                *start = map(*start);
                *end = map(*end);
            }
            AnnotationGeometry::Freehand { points, .. } => {
                for p in points {
                    p.pos = map(p.pos);
                }
            }
            AnnotationGeometry::Text {
                origin,
                content,
                bold,
                ..
            } => {
                let mut st = self.style;
                st.text_bold = st.text_bold || *bold;
                let (bmin, bmax) = text_annotation_box(*origin, content, &st);
                let c = Vec2::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5);
                let nc = map(c);
                origin.x += nc.x - c.x;
                origin.y += nc.y - c.y;
            }
            AnnotationGeometry::StepNumber { center, .. } => {
                *center = map(*center);
            }
            AnnotationGeometry::Mosaic { strokes, .. }
            | AnnotationGeometry::GaussianBlur { strokes, .. } => {
                for p in strokes {
                    *p = map(*p);
                }
            }
            AnnotationGeometry::AnnotationEraser { points, .. } => {
                for p in points {
                    *p = map(*p);
                }
            }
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

/// Hit-test a `Freehand` stroke along its exact C1 midpoint quadratic Bezier curve so `Select`
/// and `Eraser` match the rendered smooth curve 1:1 even on fast wide-spaced strokes.
fn freehand_curve_hit_test(points: &[StrokePoint], pt: Vec2, tol: f32) -> bool {
    match points.len() {
        0 => false,
        1 => point_distance(pt, points[0].pos) <= tol,
        2 => point_to_segment_distance(pt, points[0].pos, points[1].pos) <= tol,
        n => {
            let p0 = points[0].pos;
            let p1 = points[1].pos;
            let mut prev = Vec2::new((p0.x + p1.x) * 0.5, (p0.y + p1.y) * 0.5);
            if point_to_segment_distance(pt, p0, prev) <= tol {
                return true;
            }
            for i in 1..n - 1 {
                let ctrl = points[i].pos;
                let next = points[i + 1].pos;
                let end = Vec2::new((ctrl.x + next.x) * 0.5, (ctrl.y + next.y) * 0.5);
                let a = prev;
                // Convex-hull AABB pre-reject skips 99%+ of quadratic Bezier subdivisions during 500Hz hover.
                let min_x = a.x.min(ctrl.x).min(end.x) - tol;
                let max_x = a.x.max(ctrl.x).max(end.x) + tol;
                let min_y = a.y.min(ctrl.y).min(end.y) - tol;
                let max_y = a.y.max(ctrl.y).max(end.y) + tol;
                if pt.x >= min_x && pt.x <= max_x && pt.y >= min_y && pt.y <= max_y {
                    let mut sub_prev = a;
                    for step in 1..=4 {
                        let t = step as f32 * 0.25;
                        let omt = 1.0 - t;
                        let cur = Vec2::new(
                            omt * omt * a.x + 2.0 * omt * t * ctrl.x + t * t * end.x,
                            omt * omt * a.y + 2.0 * omt * t * ctrl.y + t * t * end.y,
                        );
                        if point_to_segment_distance(pt, sub_prev, cur) <= tol {
                            return true;
                        }
                        sub_prev = cur;
                    }
                }
                prev = end;
            }
            point_to_segment_distance(pt, prev, points[n - 1].pos) <= tol
        }
    }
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
            rotation_rad: 0.0,
        };

        layer.push_item(rect);
        assert_eq!(layer.items.len(), 1);
        assert!(layer.undo());
        assert!(layer.items.is_empty());
        assert!(layer.redo());
        assert_eq!(layer.items.len(), 1);
    }

    #[test]
    fn redactions_saved_by_older_versions_hide_what_they_cover() {
        let mut style = AnnotationStyle::default_for_tool(AnnotationTool::Mosaic);
        let saved = toml::to_string(&style).unwrap();
        // Older versions wrote exactly this, without the field.
        assert!(!saved.contains("mosaic_from_original"));
        assert_eq!(toml::from_str::<AnnotationStyle>(&saved).unwrap(), style);

        style.mosaic_from_original = true;
        let saved = toml::to_string(&style).unwrap();
        assert_eq!(toml::from_str::<AnnotationStyle>(&saved).unwrap(), style);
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
            rotation_rad: 0.0,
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

        // Inner-border Rect does not expand outer bounds beyond its primary half-stroke (`sw * 0.5`),
        // whereas Dual (`Center`) and Outer borders expand by `sw * 0.5 + ow`.
        style.stroke_align = StrokeAlign::Inside;
        style.stroke_width = 8.0;
        style.outline_width = 3.0;
        let rect_in = AnnotationItem {
            id: AnnotationId(2),
            style,
            geometry: AnnotationGeometry::Rect {
                min: Vec2::new(20.0, 30.0),
                max: Vec2::new(120.0, 90.0),
                corner_radius: 0.0,
            },
            z_index: 1,
            rotation_rad: 0.0,
        };
        assert_eq!(
            rect_in.bounding_box(),
            Some((Vec2::new(16.0, 26.0), Vec2::new(124.0, 94.0)))
        );

        let mut outer_style = style;
        outer_style.stroke_align = StrokeAlign::Outside;
        let rect_out = AnnotationItem {
            style: outer_style,
            ..rect_in.clone()
        };
        assert_eq!(
            rect_out.bounding_box(),
            Some((Vec2::new(13.0, 23.0), Vec2::new(127.0, 97.0)))
        );

        // Filled-only Rect with Inner border stays strictly inside `[min, max]`.
        let mut filled_in = style;
        filled_in.set_fill_mode(ShapeFillMode::Filled);
        let rect_filled_in = AnnotationItem {
            style: filled_in,
            ..rect_in
        };
        assert_eq!(
            rect_filled_in.bounding_box(),
            Some((Vec2::new(20.0, 30.0), Vec2::new(120.0, 90.0)))
        );
    }

    #[test]
    fn decorative_borders_distinguish_inner_dual_and_outer_for_stroked_and_filled() {
        // Stroked Rect: Inside sits inward, Center straddles with width sw+2*ow (preserving dash), Outside sits outward.
        let inner = decorative_rect_borders(
            20.0,
            20.0,
            120.0,
            80.0,
            8.0,
            true,
            4.0,
            3.0,
            StrokeAlign::Inside,
            StrokeDash::Dashed,
        );
        let c_in = inner[0].expect("stroked inner border");
        assert!(inner[1].is_none());
        assert!(c_in.x0 > 20.0 && c_in.x1 < 120.0);
        assert_eq!(c_in.dash, StrokeDash::Solid);

        let dual = decorative_rect_borders(
            20.0,
            20.0,
            120.0,
            80.0,
            8.0,
            true,
            4.0,
            3.0,
            StrokeAlign::Center,
            StrokeDash::Dashed,
        );
        let c_dual = dual[0].expect("stroked dual border");
        assert_eq!(c_dual.x0, 20.0);
        assert_eq!(c_dual.stroke_width, 10.0);
        assert_eq!(c_dual.dash, StrokeDash::Dashed);

        let outer = decorative_rect_borders(
            20.0,
            20.0,
            120.0,
            80.0,
            8.0,
            true,
            4.0,
            3.0,
            StrokeAlign::Outside,
            StrokeDash::Solid,
        );
        let c_out = outer[0].expect("stroked outer border");
        assert!(c_out.x0 < 20.0 && c_out.x1 > 120.0);
        assert!(c_out.corner_radius > 8.0);

        // Filled Rect: Center produces BOTH outer frame + inset inner frame!
        let filled_dual = decorative_rect_borders(
            20.0,
            20.0,
            120.0,
            80.0,
            6.0,
            false,
            4.0,
            3.0,
            StrokeAlign::Center,
            StrokeDash::Solid,
        );
        assert!(filled_dual[0].is_some() && filled_dual[1].is_some());
        assert!(filled_dual[0].unwrap().x0 < 20.0);
        assert!(filled_dual[1].unwrap().x0 > 23.0);

        // Filled Ellipse: Center also produces BOTH outer + inset inner ellipse!
        let ell_dual = decorative_ellipse_borders(
            Vec2::new(40.0, 30.0),
            false,
            4.0,
            3.0,
            StrokeAlign::Center,
            StrokeDash::Solid,
        );
        assert!(ell_dual[0].is_some() && ell_dual[1].is_some());
        assert!(ell_dual[0].unwrap().radii.x > 40.0);
        assert!(ell_dual[1].unwrap().radii.x < 37.0);
    }

    #[test]
    fn rotated_resize_pins_opposite_corner_and_arrow_endpoints_transform_cleanly() {
        let mut rect = AnnotationItem::new(
            AnnotationStyle {
                stroke_align: StrokeAlign::Inside,
                stroke_width: 4.0,
                ..Default::default()
            },
            AnnotationGeometry::Rect {
                min: Vec2::new(100.0, 100.0),
                max: Vec2::new(200.0, 160.0),
                corner_radius: 0.0,
            },
        );
        rect.rotation_rad = 30.0_f32.to_radians();
        let before_tl = rect.oriented_corners(0.0).unwrap()[0];
        let before_se = rect.oriented_corners(0.0).unwrap()[2];

        // Drag SE corner outward by +30 along rotated local axes -> TL corner must stay pinned!
        let target = Vec2::new(before_se.x + 30.0, before_se.y + 20.0);
        let resized = AnnotationItem::resize_with_handle(
            &rect,
            ResizeHandle::SouthEast,
            target,
            false,
            false,
        );
        let after_tl = resized.oriented_corners(0.0).unwrap()[0];
        assert!(
            (after_tl.x - before_tl.x).hypot(after_tl.y - before_tl.y) < 0.05,
            "opposite TL corner drifted during rotated resize: before={before_tl:?}, after={after_tl:?}"
        );

        // Alt center-anchor resize keeps pivot fixed
        let centered =
            AnnotationItem::resize_with_handle(&rect, ResizeHandle::SouthEast, target, true, true);
        let p0 = rect.pivot().unwrap();
        let p1 = centered.pivot().unwrap();
        assert!((p0.x - p1.x).hypot(p0.y - p1.y) < 0.05);

        // Rotate with Shift snaps cleanly to 15° steps (both clockwise and counter-clockwise!)
        let pivot = rect.pivot().unwrap();
        let rotated_cw =
            AnnotationItem::rotate_toward(&rect, Vec2::new(pivot.x + 100.0, pivot.y), true);
        assert!((rotated_cw.rotation_degrees() - 90.0).abs() < 0.1);
        let rotated_ccw =
            AnnotationItem::rotate_toward(&rect, Vec2::new(pivot.x - 100.0, pivot.y), true);
        assert!((rotated_ccw.rotation_degrees() + 90.0).abs() < 0.1);

        // Signed normalization covers negative & wrap boundaries cleanly
        assert_eq!(normalize_signed_degrees(0.0), 0.0);
        assert_eq!(normalize_signed_degrees(-15.0), -15.0);
        assert_eq!(normalize_signed_degrees(345.0), -15.0);
        assert_eq!(normalize_signed_degrees(-180.0), -180.0);
        assert_eq!(normalize_signed_degrees(180.0), 180.0);
        assert_eq!(normalize_signed_degrees(-181.0), 179.0);
        assert_eq!(normalize_signed_degrees(181.0), -179.0);
        assert_eq!(normalize_signed_degrees(270.0), -90.0);

        // Photoshop outer-corner rotation zone hits outside all 4 corners and rotates smoothly with 0 jump
        let flat = AnnotationItem::new(
            AnnotationStyle {
                stroke_width: 4.0,
                ..Default::default()
            },
            AnnotationGeometry::Rect {
                min: Vec2::new(100.0, 100.0),
                max: Vec2::new(200.0, 160.0),
                corner_radius: 0.0,
            },
        );
        // Right on SE handle -> Box(SouthEast); 14px diagonally outside -> CornerRotate(SouthEast)
        assert_eq!(
            flat.hit_test_handle(Vec2::new(206.0, 166.0), 8.0),
            Some(AnnotationHandle::Box(ResizeHandle::SouthEast))
        );
        let se_outer = flat
            .corner_rotate_indicator_pos(ResizeHandle::SouthEast, 4.0)
            .unwrap();
        assert_eq!(
            flat.hit_test_handle(se_outer, 8.0),
            Some(AnnotationHandle::CornerRotate(ResizeHandle::SouthEast))
        );
        // Zero-movement grab produces 0° (no jump!), dragging CCW produces negative degrees
        let no_jump = AnnotationItem::rotate_by_drag(&flat, se_outer, se_outer, false);
        assert!(no_jump.rotation_degrees().abs() < 0.01);
        let ccw_drag = AnnotationItem::rotate_by_drag(
            &flat,
            se_outer,
            Vec2::new(se_outer.x + 18.0, se_outer.y - 25.0),
            true,
        );
        assert!(
            ccw_drag.rotation_degrees() < 0.0,
            "CCW outer-corner drag should yield negative angle, got {}",
            ccw_drag.rotation_degrees()
        );

        // Arrow exposes draggable ArrowStart & ArrowEnd endpoint handles
        let arrow = AnnotationItem::new(
            AnnotationStyle::default(),
            AnnotationGeometry::Arrow {
                start: Vec2::new(20.0, 40.0),
                end: Vec2::new(120.0, 40.0),
                head_size: 16.0,
            },
        );
        assert_eq!(
            arrow.hit_test_handle(Vec2::new(120.0, 40.0), 8.0),
            Some(AnnotationHandle::ArrowEnd)
        );
        assert_eq!(
            arrow.hit_test_handle(Vec2::new(20.0, 40.0), 8.0),
            Some(AnnotationHandle::ArrowStart)
        );
        let moved_tip = AnnotationItem::move_endpoint_handle(
            &arrow,
            AnnotationHandle::ArrowEnd,
            Vec2::new(120.0, 140.0),
            true,
        );
        assert!(matches!(
            moved_tip.geometry,
            AnnotationGeometry::Arrow { start, end, .. }
                if start == Vec2::new(20.0, 40.0) && (end.y - 140.0).abs() < 1.0
        ));

        // Live style sync converts Mosaic Pixelate <-> GaussianBlur in place
        let mut red = AnnotationItem::new(
            AnnotationStyle::default_for_tool(AnnotationTool::Mosaic),
            AnnotationGeometry::Mosaic {
                strokes: vec![Vec2::new(10.0, 10.0), Vec2::new(60.0, 10.0)],
                brush_radius: 13.0,
                block_size: 6,
            },
        );
        let mut st = red.style;
        st.mosaic_effect = MosaicEffect::Blur;
        st.blur_sigma = 5.0;
        red.apply_style_sync(st);
        assert!(matches!(
            red.geometry,
            AnnotationGeometry::GaussianBlur { sigma, .. } if (sigma - 5.0).abs() < 1e-4
        ));
    }

    #[test]
    fn quarter_turn_and_mirror_transform_annotations_1_to_1() {
        let mut layer = AnnotationLayer::default();
        layer.push_item(AnnotationItem::new(
            AnnotationStyle::default_for_tool(AnnotationTool::Arrow),
            AnnotationGeometry::Arrow {
                start: Vec2::new(40.0, 30.0),
                end: Vec2::new(160.0, 90.0),
                head_size: 18.0,
            },
        ));
        let mut rect = AnnotationItem::new(
            AnnotationStyle::default_for_tool(AnnotationTool::Rect),
            AnnotationGeometry::Rect {
                min: Vec2::new(20.0, 10.0),
                max: Vec2::new(100.0, 50.0),
                corner_radius: 4.0,
            },
        );
        rect.rotation_rad = 15.0_f32.to_radians();
        layer.push_item(rect);

        let before = layer.items.clone();

        // 1. Rotate 90° CW in a 400x200 box -> (40, 30) maps to (200 - 30, 40) = (170, 40)
        layer.rotate_90_cw_all(400.0, 200.0);
        match layer.items[0].geometry {
            AnnotationGeometry::Arrow { start, end, .. } => {
                assert!((start.x - 170.0).abs() < 1e-3 && (start.y - 40.0).abs() < 1e-3);
                assert!((end.x - 110.0).abs() < 1e-3 && (end.y - 160.0).abs() < 1e-3);
            }
            _ => panic!("expected Arrow"),
        }

        // Rotate 90° CCW in the swapped 200x400 box restores exact original coordinates
        layer.rotate_90_ccw_all(200.0, 400.0);
        match (&layer.items[0].geometry, &before[0].geometry) {
            (
                AnnotationGeometry::Arrow { start, end, .. },
                AnnotationGeometry::Arrow {
                    start: s0, end: e0, ..
                },
            ) => {
                assert!((start.x - s0.x).abs() < 1e-3 && (start.y - s0.y).abs() < 1e-3);
                assert!((end.x - e0.x).abs() < 1e-3 && (end.y - e0.y).abs() < 1e-3);
            }
            _ => panic!("expected Arrow"),
        }

        // 2. Flip horizontal twice and flip vertical twice both return to exact original geometry & angle
        layer.flip_horizontal_all(400.0);
        assert!((layer.items[1].rotation_degrees() + 15.0).abs() < 1e-3);
        layer.flip_horizontal_all(400.0);
        assert!((layer.items[1].rotation_degrees() - 15.0).abs() < 1e-3);

        layer.flip_vertical_all(200.0);
        assert!((layer.items[1].rotation_degrees() + 15.0).abs() < 1e-3);
        layer.flip_vertical_all(200.0);
        assert!((layer.items[1].rotation_degrees() - 15.0).abs() < 1e-3);

        // 3. Text & StepNumber also rotate their glyph orientation by ±90° on quarter turns!
        let mut text_layer = AnnotationLayer::default();
        text_layer.push_item(AnnotationItem::new(
            AnnotationStyle::default_for_tool(AnnotationTool::Text),
            AnnotationGeometry::Text {
                origin: Vec2::new(50.0, 40.0),
                content: "PinPaste".into(),
                max_width: None,
                bold: true,
            },
        ));
        text_layer.rotate_90_cw_all(400.0, 200.0);
        assert!((text_layer.items[0].rotation_degrees() - 90.0).abs() < 1e-3);
        text_layer.rotate_90_ccw_all(200.0, 400.0);
        assert!(text_layer.items[0].rotation_degrees().abs() < 1e-3);
    }

    #[test]
    fn wide_hollow_ellipse_and_arrow_wing_hit_tests_are_exact_and_resize_never_drifts() {
        // 1. Wide hollow ellipse (rx=200, ry=20) at (300, 200):
        // hollow center (300, 200) and far above top (300, 80) MUST NOT hit;
        // top perimeter (300, 180) and right perimeter (500, 200) MUST hit!
        let ellipse = AnnotationItem::new(
            AnnotationStyle::default_for_tool(AnnotationTool::Ellipse),
            AnnotationGeometry::Ellipse {
                center: Vec2::new(300.0, 200.0),
                radii: Vec2::new(200.0, 20.0),
            },
        );
        assert!(!ellipse.hit_test(Vec2::new(300.0, 200.0), 6.0));
        assert!(!ellipse.hit_test(Vec2::new(300.0, 80.0), 6.0));
        assert!(ellipse.hit_test(Vec2::new(300.0, 180.0), 6.0));
        assert!(ellipse.hit_test(Vec2::new(500.0, 200.0), 6.0));

        // 2. Arrowhead outer wing tip hits cleanly even away from the shaft centerline!
        let mut arrow_st = AnnotationStyle::default_for_tool(AnnotationTool::Arrow);
        arrow_st.arrow_style = ArrowStyle::Single;
        let arrow = AnnotationItem::new(
            arrow_st,
            AnnotationGeometry::Arrow {
                start: Vec2::new(100.0, 100.0),
                end: Vec2::new(240.0, 100.0),
                head_size: 28.0,
            },
        );
        let [_, wing_left, _] =
            compute_arrow_head(Vec2::new(100.0, 100.0), Vec2::new(240.0, 100.0), 28.0).unwrap();
        assert!(arrow.hit_test(wing_left, 3.0));

        // 3. Freehand stroke resize scales actual vertex span (not stroke-padded box)!
        let mut brush_st = AnnotationStyle::default_for_tool(AnnotationTool::Brush);
        brush_st.stroke_width = 20.0;
        let brush = AnnotationItem::new(
            brush_st,
            AnnotationGeometry::Freehand {
                points: vec![
                    StrokePoint {
                        pos: Vec2::new(100.0, 100.0),
                        pressure: 1.0,
                    },
                    StrokePoint {
                        pos: Vec2::new(200.0, 150.0),
                        pressure: 1.0,
                    },
                ],
                is_highlighter: false,
            },
        );
        // Unrotated bounds include pad=10 -> min=(90, 90), max=(210, 160). Dragging SE to (310, 210)
        // expands vertex span from (100..200, 100..150) to (100..300, 100..200)!
        let resized_brush = AnnotationItem::resize_with_handle(
            &brush,
            ResizeHandle::SouthEast,
            Vec2::new(310.0, 210.0),
            false,
            false,
        );
        match resized_brush.geometry {
            AnnotationGeometry::Freehand { points, .. } => {
                assert!((points[0].pos.x - 100.0).abs() < 1e-3);
                assert!((points[1].pos.x - 300.0).abs() < 1e-3);
                assert!((points[1].pos.y - 200.0).abs() < 1e-3);
            }
            _ => panic!("expected Freehand"),
        }

        // 4. Dragging Text or StepNumber past MIN_DIM from NorthWest keeps SouthEast corner pinned!
        let text_item = AnnotationItem::new(
            AnnotationStyle::default_for_tool(AnnotationTool::Text),
            AnnotationGeometry::Text {
                origin: Vec2::new(120.0, 100.0),
                content: "Anchor".into(),
                max_width: None,
                bold: true,
            },
        );
        let (_, se_before) = text_item.unrotated_bounds().unwrap();
        let clamped_text = AnnotationItem::resize_with_handle(
            &text_item,
            ResizeHandle::NorthWest,
            Vec2::new(900.0, 900.0),
            true,
            false,
        );
        let (_, se_after) = clamped_text.unrotated_bounds().unwrap();
        assert!(
            (se_after.x - se_before.x).abs() < 1.5 && (se_after.y - se_before.y).abs() < 1.5,
            "SouthEast anchor drifted during min-clamp resize: before={se_before:?}, after={se_after:?}"
        );
    }

    #[test]
    fn restored_ids_do_not_alias_new_or_duplicate_annotations() {
        let mut layer = AnnotationLayer::default();
        let item = AnnotationItem::new(
            AnnotationStyle::default(),
            AnnotationGeometry::Polyline {
                points: vec![Vec2::new(10., 20.), Vec2::new(30., 40.)],
            },
        );
        let mut saved = item.clone();
        saved.id = AnnotationId(1);
        let first = layer.push_item(saved.clone());
        let added = layer.push_item(item);
        assert_ne!(first, added);
        assert!(layer.remove_by_id(added));
        assert_eq!(layer.items[0].id, first);
        assert!(layer.undo());
        assert_eq!(layer.items[1].id, added);
        assert!(layer.redo());
        assert_ne!(layer.push_item(saved), first);
    }
}
