use gpui::{
    AnyElement, Bounds, Hsla, IntoElement, ParentElement, Styled, canvas, div, fill, point, px,
    rgb, rgba, size,
};
use pinpaste_core::color::{ColorFormat, Rgba8};
use pinpaste_core::geometry::{LogicalPoint, MonitorInfo};
use pinpaste_core::snip::BgraFrame;
use pinpaste_render::magnifier::sample_magnifier;

use crate::theme::ThemePalette;

fn rgba8_to_hsla(c: Rgba8) -> Hsla {
    let packed = ((c.r as u32) << 24) | ((c.g as u32) << 16) | ((c.b as u32) << 8) | 0xFF;
    rgba(packed).into()
}

/// Render the Snipaste-style pixel magnifier and live RGB/HEX/HSL color picker near the cursor.
#[allow(clippy::too_many_arguments)]
pub fn render_magnifier(
    monitor: &MonitorInfo,
    source_frame: &BgraFrame,
    cursor_global: LogicalPoint,
    color_format: ColorFormat,
    hint: &str,
    select_hint: &str,
    palette: ThemePalette,
) -> Option<AnyElement> {
    if !monitor.logical_bounds.contains(cursor_global) {
        return None;
    }

    let local_x = cursor_global.x - monitor.logical_bounds.x;
    let local_y = cursor_global.y - monitor.logical_bounds.y;
    let scale = monitor.scale_factor.max(0.25);
    let phys_x = (local_x * scale).floor() as i32;
    let phys_y = (local_y * scale).floor() as i32;

    const RADIUS: i32 = 5; // 11x11 grid
    const CELL_PX: f32 = 13.0;
    const GRID_PX: f32 = 11.0 * CELL_PX; // 143px
    const PANEL_W: f32 = 220.0;
    const PANEL_H: f32 = 228.0;

    let sample = sample_magnifier(source_frame, phys_x, phys_y, RADIUS);
    let center = sample.center_color;
    let color_text = center.format(color_format);
    let coord_text = format!("({}, {})", phys_x.max(0), phys_y.max(0));

    // Position offset from cursor, flipping automatically near right or bottom edges.
    let mut panel_x = local_x + 22.0;
    let mut panel_y = local_y + 22.0;
    if panel_x + PANEL_W > monitor.logical_bounds.width - 8.0 {
        panel_x = (local_x - PANEL_W - 22.0).max(8.0);
    }
    if panel_y + PANEL_H > monitor.logical_bounds.height - 8.0 {
        panel_y = (local_y - PANEL_H - 22.0).max(8.0);
    }

    let swatch_hex = ((center.r as u32) << 16) | ((center.g as u32) << 8) | (center.b as u32);
    let grid_pixels = sample.pixels;
    let grid_side = sample.grid_size as usize;

    let pixel_grid = canvas(
        |bounds, _, _| bounds,
        move |bounds, _, window, _cx| {
            for row in 0..grid_side {
                for col in 0..grid_side {
                    let c = grid_pixels[row * grid_side + col];
                    let x = bounds.origin.x + px(col as f32 * CELL_PX);
                    let y = bounds.origin.y + px(row as f32 * CELL_PX);
                    window.paint_quad(fill(
                        Bounds::new(point(x, y), size(px(CELL_PX), px(CELL_PX))),
                        rgba8_to_hsla(c),
                    ));
                }
            }

            // Crosshair band highlighting the exact center pixel.
            let mid = (grid_side / 2) as f32;
            let cross_color: Hsla = rgba(0xFFFFFF36).into();
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.origin.x, bounds.origin.y + px(mid * CELL_PX)),
                    size(px(GRID_PX), px(CELL_PX)),
                ),
                cross_color,
            ));
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.origin.x + px(mid * CELL_PX), bounds.origin.y),
                    size(px(CELL_PX), px(GRID_PX)),
                ),
                cross_color,
            ));
            // Crisp white outline around center pixel.
            let cx_x = bounds.origin.x + px(mid * CELL_PX);
            let cx_y = bounds.origin.y + px(mid * CELL_PX);
            let outline: Hsla = rgb(0xFFFFFF).into();
            window.paint_quad(fill(
                Bounds::new(point(cx_x, cx_y), size(px(CELL_PX), px(1.5))),
                outline,
            ));
            window.paint_quad(fill(
                Bounds::new(
                    point(cx_x, cx_y + px(CELL_PX - 1.5)),
                    size(px(CELL_PX), px(1.5)),
                ),
                outline,
            ));
            window.paint_quad(fill(
                Bounds::new(point(cx_x, cx_y), size(px(1.5), px(CELL_PX))),
                outline,
            ));
            window.paint_quad(fill(
                Bounds::new(
                    point(cx_x + px(CELL_PX - 1.5), cx_y),
                    size(px(1.5), px(CELL_PX)),
                ),
                outline,
            ));
        },
    )
    .w(px(GRID_PX))
    .h(px(GRID_PX));

    let panel = div()
        .absolute()
        .left(px(panel_x))
        .top(px(panel_y))
        .w(px(PANEL_W))
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(palette.toolbar_border)
        .bg(palette.toolbar_bg)
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .w(px(GRID_PX))
                .h(px(GRID_PX))
                .mx_auto()
                .overflow_hidden()
                .rounded_sm()
                .border_1()
                .border_color(palette.panel_border)
                .child(pixel_grid),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_xs()
                .text_color(palette.text_primary)
                .child(coord_text)
                .child(
                    div()
                        .w(px(12.0))
                        .h(px(12.0))
                        .rounded_sm()
                        .border_1()
                        .border_color(palette.panel_border)
                        .bg(rgb(swatch_hex)),
                ),
        )
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child(color_text),
        )
        .child(
            div()
                .text_size(px(10.0))
                .text_color(palette.text_muted)
                .whitespace_nowrap()
                .child(hint.to_string()),
        )
        .child(
            div()
                .text_size(px(9.5))
                .text_color(palette.text_muted)
                .whitespace_nowrap()
                .child(select_hint.to_string()),
        );

    Some(panel.into_any_element())
}
