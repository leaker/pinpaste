use std::f32::consts::PI;

use gpui::{AnyElement, CursorStyle, IntoElement, ParentElement, Styled, div, px, rgb, rgba};
use pinpaste_core::annotation::{
    AnnotationHandle, AnnotationStyle, AnnotationTool, MosaicShape, step_badge_radius,
};
use pinpaste_core::snip::ResizeHandle;
use pinpaste_platform::window_ext::CursorReticleSpec;

/// Map any of the 8 resize handles (optionally rotated by `rotation_rad`) to the matching
/// OS resize cursor axis (`EW`, `NWSE`, `NS`, `NESW`).
pub fn resize_handle_cursor(handle: ResizeHandle, rotation_rad: f32) -> CursorStyle {
    let base_deg = match handle {
        ResizeHandle::West | ResizeHandle::East => 0.0_f32,
        ResizeHandle::NorthWest | ResizeHandle::SouthEast => 45.0_f32,
        ResizeHandle::North | ResizeHandle::South => 90.0_f32,
        ResizeHandle::NorthEast | ResizeHandle::SouthWest => 135.0_f32,
    };
    let angle = (base_deg.to_radians() + rotation_rad).rem_euclid(PI);
    let deg = angle.to_degrees();
    if !(22.5..157.5).contains(&deg) {
        CursorStyle::ResizeLeftRight
    } else if deg < 67.5 {
        CursorStyle::ResizeUpLeftDownRight
    } else if deg < 112.5 {
        CursorStyle::ResizeUpDown
    } else {
        CursorStyle::ResizeUpRightDownLeft
    }
}

/// Map an annotation transform handle (`Rotate`, `Resize`, arrow endpoints, polyline vertices)
/// to its native OS cursor.
pub fn annotation_handle_cursor(
    handle: AnnotationHandle,
    rotation_rad: f32,
    active_drag: bool,
) -> CursorStyle {
    match handle {
        AnnotationHandle::Rotate | AnnotationHandle::CornerRotate(_) => {
            if active_drag {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            }
        }
        AnnotationHandle::Box(h) => resize_handle_cursor(h, rotation_rad),
        AnnotationHandle::ArrowStart
        | AnnotationHandle::ArrowEnd
        | AnnotationHandle::PolylineVertex(_) => CursorStyle::Crosshair,
    }
}

/// Native OS canvas cursor for each annotation tool.
pub fn tool_canvas_cursor(tool: AnnotationTool) -> CursorStyle {
    match tool {
        AnnotationTool::Select => CursorStyle::Arrow,
        AnnotationTool::Text => CursorStyle::IBeam,
        AnnotationTool::Rect
        | AnnotationTool::Ellipse
        | AnnotationTool::Arrow
        | AnnotationTool::Polyline
        | AnnotationTool::Brush
        | AnnotationTool::Highlighter
        | AnnotationTool::Spotlight
        | AnnotationTool::StepNumber
        | AnnotationTool::Mosaic
        | AnnotationTool::GaussianBlur
        | AnnotationTool::Eraser => CursorStyle::Crosshair,
    }
}

/// Compute the exact-diameter hardware/software cursor reticle specification for radius-driven
/// tools (`Brush`, `Highlighter`, `Mosaic` brush, `GaussianBlur`, `Eraser`, `StepNumber`).
pub fn tool_reticle_spec(
    tool: AnnotationTool,
    style: AnnotationStyle,
    display_scale: f32,
) -> Option<CursorReticleSpec> {
    let sc = display_scale.max(0.05);
    let (diameter, ring_rgb, fill_rgba) = match tool {
        AnnotationTool::Brush => {
            let d = (style.stroke_width * sc).clamp(6.0, 140.0);
            let luma = 0.299 * style.color.r as f32
                + 0.587 * style.color.g as f32
                + 0.114 * style.color.b as f32;
            let ring = if luma < 75.0 {
                0xFFFFFF
            } else {
                ((style.color.r as u32) << 16)
                    | ((style.color.g as u32) << 8)
                    | (style.color.b as u32)
            };
            (d, ring, 0)
        }
        AnnotationTool::Highlighter => {
            let d = (style.stroke_width.max(4.0) * sc).clamp(8.0, 160.0);
            let hex = ((style.color.r as u32) << 16)
                | ((style.color.g as u32) << 8)
                | (style.color.b as u32);
            (d, hex, (hex << 8) | 0x2E)
        }
        AnnotationTool::Mosaic => {
            if style.mosaic_shape != MosaicShape::Brush {
                return None;
            }
            let d = (style.stroke_width * sc).clamp(8.0, 160.0);
            (d, 0xF4F4F5, 0xFFFFFF18)
        }
        AnnotationTool::GaussianBlur => {
            let d = (style.stroke_width * sc).clamp(8.0, 160.0);
            (d, 0xF4F4F5, 0xFFFFFF18)
        }
        AnnotationTool::Eraser => {
            let d = (20.0 * sc).clamp(14.0, 48.0);
            (d, 0xF87171, 0xEF44441A)
        }
        AnnotationTool::StepNumber => {
            let r = step_badge_radius(style.font_size);
            let d = (r * 2.0 * sc).clamp(18.0, 140.0);
            let hex = ((style.color.r as u32) << 16)
                | ((style.color.g as u32) << 8)
                | (style.color.b as u32);
            (d, hex, (hex << 8) | 0x24)
        }
        _ => return None,
    };

    Some(CursorReticleSpec {
        diameter_px: diameter.round().clamp(6.0, 164.0) as u16,
        ring_rgb,
        fill_rgba,
        show_center_cross: true,
    })
}

/// Software GPUI fallback reticle used on platforms without hardware-composited `NSCursor` reticles.
pub fn render_live_tool_reticle(
    local_x: f32,
    local_y: f32,
    tool: AnnotationTool,
    style: AnnotationStyle,
    display_scale: f32,
) -> Option<AnyElement> {
    let spec = tool_reticle_spec(tool, style, display_scale)?;
    let diameter = spec.diameter_px as f32;
    let inner_rgb = spec.ring_rgb;
    let fill_rgba = (spec.fill_rgba != 0).then_some(spec.fill_rgba);

    let outer = diameter + 2.0;
    let half = outer * 0.5;
    let mut ring = div()
        .absolute()
        .left(px(local_x - half))
        .top(px(local_y - half))
        .w(px(outer))
        .h(px(outer))
        .rounded_full()
        .border_1()
        .border_color(rgba(0x09090BB8))
        .flex()
        .items_center()
        .justify_center();

    let mut inner = div()
        .w(px(diameter))
        .h(px(diameter))
        .rounded_full()
        .border_1()
        .border_color(rgb(inner_rgb));
    if let Some(fill) = fill_rgba {
        inner = inner.bg(rgba(fill));
    }

    ring = ring.child(inner);
    Some(ring.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_handle_cursor_maps_unrotated_and_rotated_axes() {
        assert_eq!(
            resize_handle_cursor(ResizeHandle::West, 0.0),
            CursorStyle::ResizeLeftRight
        );
        assert_eq!(
            resize_handle_cursor(ResizeHandle::North, 0.0),
            CursorStyle::ResizeUpDown
        );
        assert_eq!(
            resize_handle_cursor(ResizeHandle::NorthWest, 0.0),
            CursorStyle::ResizeUpLeftDownRight
        );
        assert_eq!(
            resize_handle_cursor(ResizeHandle::NorthEast, 0.0),
            CursorStyle::ResizeUpRightDownLeft
        );

        // Rotating East handle by +45 deg aligns with NW-SE diagonal; +90 deg aligns vertically.
        assert_eq!(
            resize_handle_cursor(ResizeHandle::East, 45.0_f32.to_radians()),
            CursorStyle::ResizeUpLeftDownRight
        );
        assert_eq!(
            resize_handle_cursor(ResizeHandle::East, 90.0_f32.to_radians()),
            CursorStyle::ResizeUpDown
        );
        assert_eq!(
            resize_handle_cursor(ResizeHandle::NorthWest, 45.0_f32.to_radians()),
            CursorStyle::ResizeUpDown
        );
    }

    #[test]
    fn tool_cursors_match_expected_os_styles() {
        assert_eq!(
            tool_canvas_cursor(AnnotationTool::Select),
            CursorStyle::Arrow
        );
        assert_eq!(tool_canvas_cursor(AnnotationTool::Text), CursorStyle::IBeam);
        assert_eq!(
            tool_canvas_cursor(AnnotationTool::Rect),
            CursorStyle::Crosshair
        );
        assert_eq!(
            tool_canvas_cursor(AnnotationTool::Mosaic),
            CursorStyle::Crosshair
        );
        assert_eq!(
            annotation_handle_cursor(AnnotationHandle::Rotate, 0.0, false),
            CursorStyle::OpenHand
        );
        assert_eq!(
            annotation_handle_cursor(AnnotationHandle::Rotate, 0.0, true),
            CursorStyle::ClosedHand
        );
    }
}
