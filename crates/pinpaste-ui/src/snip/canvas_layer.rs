use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, FontWeight, Hsla, IntoElement, ParentElement, PathBuilder, Pixels, Styled,
    canvas, div, fill, point, px, rgb, rgba, size,
};
use pinpaste_core::annotation::{
    AnnotationGeometry, AnnotationId, AnnotationItem, AnnotationStyle, ArrowStyle,
    STEP_BADGE_FONT_FAMILY, StrokeDash, TextBackground, adjusted_ellipse_for_align,
    adjusted_rect_for_align, compute_arrow_head, compute_tapered_arrow_polygon, dash_polyline,
    ellipse_points, rounded_rect_points, step_badge_font_size,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::geometry::{LogicalRect, MonitorInfo, Vec2};
use pinpaste_core::snip::{BgraFrame, TextDraft};

fn rgba8_to_hsla(c: Rgba8, opacity: f32) -> Hsla {
    let a = ((c.a as f32 / 255.0) * opacity).clamp(0.0, 1.0);
    let alpha_u8 = (a * 255.0).round() as u8;
    let packed =
        ((c.r as u32) << 24) | ((c.g as u32) << 16) | ((c.b as u32) << 8) | alpha_u8 as u32;
    rgba(packed).into()
}

/// Build the live GPU vector annotation canvas + spotlight cutouts + step-number badges +
/// text overlays + selection highlight box for one monitor during Snip.
#[allow(clippy::too_many_arguments)]
pub fn render_annotation_layers(
    monitor: &MonitorInfo,
    source_frame: &Arc<BgraFrame>,
    selection: LogicalRect,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    selected_id: Option<AnnotationId>,
    text_draft: Option<&TextDraft>,
    draft_style: AnnotationStyle,
    text_placeholder: &str,
) -> Vec<AnyElement> {
    let offset_x = selection.x - monitor.logical_bounds.x;
    let offset_y = selection.y - monitor.logical_bounds.y;
    let scale = monitor.scale_factor.max(0.25);

    let mut elements = render_items_internal(
        source_frame,
        scale,
        monitor.logical_bounds.width,
        monitor.logical_bounds.height,
        offset_x,
        offset_y,
        selection.width,
        selection.height,
        items,
        draft,
        selected_id,
    );

    // Inline active text editing box with multi-line, bold, italic, background pill, and live IME composition.
    if let Some(td) = text_draft {
        let color = rgba8_to_hsla(draft_style.color, draft_style.opacity);
        let marked = td.marked_text.as_deref().unwrap_or("");
        let is_empty = td.content.is_empty() && marked.is_empty();
        let bg_fill = match draft_style.text_bg {
            TextBackground::Filled => rgba8_to_hsla(draft_style.fill_color, draft_style.opacity),
            TextBackground::Bordered => {
                rgba8_to_hsla(draft_style.fill_color, draft_style.opacity * 0.88)
            }
            TextBackground::None => rgba(0x18181BE6).into(),
        };
        let border_col = match draft_style.text_bg {
            TextBackground::Bordered => color,
            _ => rgba(0xE4E4E7CC).into(),
        };
        let mut box_el = div()
            .absolute()
            .left(px(offset_x + td.origin.x))
            .top(px(offset_y + td.origin.y))
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(border_col)
            .bg(bg_fill)
            .flex()
            .flex_col()
            .text_size(px(draft_style.font_size.max(12.0)));
        if td.bold {
            box_el = box_el.font_weight(FontWeight::BOLD);
        }
        if td.italic {
            box_el = box_el.italic();
        }

        if is_empty {
            box_el = box_el
                .whitespace_nowrap()
                .text_color(rgba(0xE4E4E7B0))
                .child(text_placeholder.to_string());
        } else {
            let lines: Vec<&str> = td.content.split('\n').collect();
            let last_idx = lines.len().saturating_sub(1);
            for (idx, line) in lines.into_iter().enumerate() {
                if idx < last_idx {
                    box_el = box_el.child(
                        div()
                            .whitespace_nowrap()
                            .text_color(color)
                            .child(if line.is_empty() { " " } else { line }.to_string()),
                    );
                } else {
                    let mut last_row = div().flex().items_baseline().whitespace_nowrap();
                    if !line.is_empty() {
                        last_row = last_row.child(div().text_color(color).child(line.to_string()));
                    }
                    if !marked.is_empty() {
                        last_row = last_row.child(
                            div()
                                .text_color(rgb(0xE4E4E7))
                                .border_b_1()
                                .border_color(rgb(0xF4F4F5))
                                .child(marked.to_string()),
                        );
                    }
                    last_row = last_row.child(div().text_color(rgb(0xF4F4F5)).child("|"));
                    box_el = box_el.child(last_row);
                }
            }
        }
        elements.push(box_el.into_any_element());
    }

    elements
}

/// Render non-destructive pin annotations stored in base-image logical coordinates scaled
/// smoothly to the live floating pin viewport `(vp_w, vp_h)`.
#[allow(clippy::too_many_arguments)]
pub fn render_pin_annotation_layers(
    source_frame: &Arc<BgraFrame>,
    base_w: f32,
    vp_w: f32,
    vp_h: f32,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    selected_id: Option<AnnotationId>,
) -> Vec<AnyElement> {
    if items.is_empty() && draft.is_none() {
        return Vec::new();
    }
    let display_scale = (vp_w / base_w.max(1.0)).max(0.05);
    let scaled_items: Vec<AnnotationItem> = items.iter().map(|i| i.scaled(display_scale)).collect();
    let scaled_draft = draft.map(|d| d.scaled(display_scale));
    let frame_scale = (source_frame.width as f32 / vp_w.max(1.0)).max(0.25);

    render_items_internal(
        source_frame,
        frame_scale,
        vp_w,
        vp_h,
        0.0,
        0.0,
        vp_w,
        vp_h,
        &scaled_items,
        scaled_draft.as_ref(),
        selected_id,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_items_internal(
    source_frame: &Arc<BgraFrame>,
    frame_scale: f32,
    viewport_w: f32,
    viewport_h: f32,
    offset_x: f32,
    offset_y: f32,
    sel_w: f32,
    sel_h: f32,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    selected_id: Option<AnnotationId>,
) -> Vec<AnyElement> {
    let mut elements: Vec<AnyElement> = Vec::new();
    let mut all_items: Vec<AnnotationItem> = items.to_vec();
    if let Some(d) = draft {
        all_items.push(d.clone());
    }

    if !all_items.is_empty() {
        let frame_clone = Arc::clone(source_frame);
        let paint_items = all_items.clone();

        let vec_canvas = canvas(
            |bounds, _, _| bounds,
            move |_bounds, _, window, _cx| {
                // Pass 1: Unified spotlight dimming overlay inside selection bounds.
                paint_spotlights(window, offset_x, offset_y, sel_w, sel_h, &paint_items);

                // Pass 2: Foreground vector/mosaic/blur/step annotations.
                for item in &paint_items {
                    paint_single_annotation(
                        window,
                        &frame_clone,
                        frame_scale,
                        viewport_w,
                        viewport_h,
                        offset_x,
                        offset_y,
                        item,
                    );
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full();
        elements.push(vec_canvas.into_any_element());
    }

    // Crisp text & step-number badge overlays matching resvg offscreen export 1:1.
    let mut selection_rendered_inline = false;
    for item in &all_items {
        match &item.geometry {
            AnnotationGeometry::Text {
                origin,
                content,
                bold,
                ..
            } => {
                let color = rgba8_to_hsla(item.style.color, item.style.opacity);
                let fs = item.style.font_size.max(10.0);
                let line_h = fs * 1.35;
                let mut text_box = div()
                    .flex()
                    .flex_col()
                    .text_size(px(fs))
                    .line_height(px(line_h))
                    .text_color(color);

                if *bold || item.style.text_bold {
                    text_box = text_box.font_weight(FontWeight::BOLD);
                }
                if item.style.text_italic {
                    text_box = text_box.italic();
                }

                let pad_x = (fs * 0.45).max(7.0);
                let pad_y = (fs * 0.22).max(4.0);
                let rad = (fs * 0.32).clamp(4.0, 12.0);
                match item.style.text_bg {
                    TextBackground::Filled => {
                        text_box = text_box
                            .px(px(pad_x))
                            .py(px(pad_y))
                            .rounded(px(rad))
                            .bg(rgba8_to_hsla(item.style.fill_color, item.style.opacity));
                    }
                    TextBackground::Bordered => {
                        text_box = text_box
                            .px(px(pad_x))
                            .py(px(pad_y))
                            .rounded(px(rad))
                            .border_2()
                            .border_color(color)
                            .bg(rgba8_to_hsla(
                                item.style.fill_color,
                                item.style.opacity * 0.88,
                            ));
                    }
                    TextBackground::None => {}
                }

                for line in content.split('\n') {
                    text_box = text_box.child(
                        div()
                            .whitespace_nowrap()
                            .child(if line.is_empty() { " " } else { line }.to_string()),
                    );
                }

                let mut wrapper = div()
                    .absolute()
                    .left(px(offset_x + origin.x))
                    .top(px(offset_y + origin.y))
                    .child(text_box);

                // Attach selection frame directly around the real laid-out Text element so
                // CJK / Emoji / Bold / Italic / pill chrome stays aligned to 0.0px!
                if selected_id == Some(item.id) {
                    selection_rendered_inline = true;
                    wrapper = wrapper.child(
                        render_selection_chrome()
                            .top(px(-4.0))
                            .bottom(px(-4.0))
                            .left(px(-4.0))
                            .right(px(-4.0)),
                    );
                }
                elements.push(wrapper.into_any_element());
            }
            AnnotationGeometry::StepNumber {
                center,
                number,
                radius,
            } => {
                let r = radius.max(8.0);
                let text_size = step_badge_font_size(r, *number);
                elements.push(
                    div()
                        .absolute()
                        .left(px(offset_x + center.x - r))
                        .top(px(offset_y + center.y - r))
                        .w(px(r * 2.0))
                        .h(px(r * 2.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(STEP_BADGE_FONT_FAMILY)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(text_size))
                        .line_height(px(text_size))
                        .text_color(rgb(0xFFFFFF))
                        .child(number.to_string())
                        .into_any_element(),
                );
            }
            _ => {}
        }
    }

    // Selection highlight bounding box for non-Text annotations using exact outer visual bounds.
    if !selection_rendered_inline
        && let Some(sel_id) = selected_id
        && let Some(item) = all_items.iter().find(|i| i.id == sel_id)
        && let Some((bmin, bmax)) = item.bounding_box()
    {
        let halo = 4.0;
        let x = offset_x + bmin.x - halo;
        let y = offset_y + bmin.y - halo;
        let w = (bmax.x - bmin.x + halo * 2.0).max(16.0);
        let h = (bmax.y - bmin.y + halo * 2.0).max(16.0);

        elements.push(
            render_selection_chrome()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .into_any_element(),
        );
    }

    elements
}

/// Borderless selection overlay container with a 2px frame and 4 corner handles whose centers
/// sit strictly on the 4 corner intersections of the border (`-3px` inset for `8×8` dots).
fn render_selection_chrome() -> gpui::Div {
    let dot = || {
        div()
            .absolute()
            .w(px(8.0))
            .h(px(8.0))
            .rounded_full()
            .bg(rgb(0xFFFFFF))
            .border_2()
            .border_color(rgb(0x27272A))
    };
    div()
        .absolute()
        // Subtle 1px dark outer halo keeps the white selection box crisp on pure-white screens
        .child(
            div()
                .absolute()
                .top(px(-1.0))
                .bottom(px(-1.0))
                .left(px(-1.0))
                .right(px(-1.0))
                .rounded_sm()
                .border_1()
                .border_color(rgba(0x18181B88)),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded_sm()
                .border_2()
                .border_color(rgb(0xF4F4F5))
                .bg(rgba(0xFFFFFF12)),
        )
        .child(dot().top(px(-3.0)).left(px(-3.0)))
        .child(dot().top(px(-3.0)).right(px(-3.0)))
        .child(dot().bottom(px(-3.0)).left(px(-3.0)))
        .child(dot().bottom(px(-3.0)).right(px(-3.0)))
}

/// Paint unified spotlight dimming across `[0..sel_w, 0..sel_h]` outside the union of all
/// rounded-rect spotlight cutouts using exact y-slab interval complement decomposition.
fn paint_spotlights(
    window: &mut gpui::Window,
    ox: f32,
    oy: f32,
    sel_w: f32,
    sel_h: f32,
    items: &[AnnotationItem],
) {
    if sel_w < 1.0 || sel_h < 1.0 {
        return;
    }
    let mut cutouts: Vec<(f32, f32, f32, f32, f32)> = Vec::new();
    let mut mask_color = Rgba8::rgb(24, 24, 27);
    let mut mask_opacity = 0.58_f32;

    for item in items {
        if let AnnotationGeometry::Spotlight {
            min,
            max,
            corner_radius,
        } = item.geometry
        {
            let x0 = min.x.min(max.x).clamp(0.0, sel_w);
            let y0 = min.y.min(max.y).clamp(0.0, sel_h);
            let x1 = min.x.max(max.x).clamp(0.0, sel_w);
            let y1 = min.y.max(max.y).clamp(0.0, sel_h);
            if x1 - x0 >= 2.0 && y1 - y0 >= 2.0 {
                let r = corner_radius.clamp(0.0, ((x1 - x0) * 0.5).min((y1 - y0) * 0.5));
                cutouts.push((x0, y0, x1, y1, r));
                mask_color = item.style.color;
                mask_opacity = item.style.opacity.clamp(0.05, 0.95);
            }
        }
    }
    if cutouts.is_empty() {
        return;
    }

    // Collect y split points (subdividing rounded corner arcs into smooth 2px horizontal bands).
    let mut ys: Vec<f32> = Vec::with_capacity(cutouts.len() * 14 + 2);
    ys.push(0.0);
    ys.push(sel_h);
    for &(x0, y0, x1, y1, r) in &cutouts {
        let _ = (x0, x1);
        ys.push(y0);
        ys.push(y1);
        if r >= 1.5 {
            let steps = (r / 2.0).ceil().clamp(2.0, 10.0) as usize;
            for i in 1..=steps {
                let dy = r * (i as f32 / steps as f32);
                ys.push((y0 + dy).min(y1));
                ys.push((y1 - dy).max(y0));
            }
        }
    }
    ys.sort_by(|a, b| a.total_cmp(b));
    ys.dedup_by(|a, b| (*a - *b).abs() < 0.25);

    let dim_hsla = rgba8_to_hsla(mask_color, mask_opacity);
    let mut covered: Vec<(f32, f32)> = Vec::with_capacity(cutouts.len());

    for slab in ys.windows(2) {
        let ya = slab[0];
        let yb = slab[1];
        let sh = yb - ya;
        if sh < 0.2 {
            continue;
        }
        let ym = (ya + yb) * 0.5;
        covered.clear();

        for &(x0, y0, x1, y1, r) in &cutouts {
            if ym < y0 || ym > y1 {
                continue;
            }
            let inset = if r >= 1.0 && ym < y0 + r {
                let dy = (y0 + r) - ym;
                r - (r * r - dy * dy).max(0.0).sqrt()
            } else if r >= 1.0 && ym > y1 - r {
                let dy = ym - (y1 - r);
                r - (r * r - dy * dy).max(0.0).sqrt()
            } else {
                0.0
            };
            let cx0 = (x0 + inset).clamp(0.0, sel_w);
            let cx1 = (x1 - inset).clamp(0.0, sel_w);
            if cx1 > cx0 + 0.1 {
                covered.push((cx0, cx1));
            }
        }

        if covered.is_empty() {
            window.paint_quad(fill(
                Bounds::new(point(px(ox), px(oy + ya)), size(px(sel_w), px(sh))),
                dim_hsla,
            ));
            continue;
        }

        covered.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut cursor_x = 0.0_f32;
        for (cx0, cx1) in &covered {
            if *cx0 > cursor_x + 0.1 {
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(ox + cursor_x), px(oy + ya)),
                        size(px(*cx0 - cursor_x), px(sh)),
                    ),
                    dim_hsla,
                ));
            }
            cursor_x = cursor_x.max(*cx1);
        }
        if cursor_x < sel_w - 0.1 {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(ox + cursor_x), px(oy + ya)),
                    size(px(sel_w - cursor_x), px(sh)),
                ),
                dim_hsla,
            ));
        }
    }

    // Subtle highlight rim matching OffscreenCompositor 1:1.
    let rim_color = rgba8_to_hsla(Rgba8::rgb(244, 244, 245), 0.35);
    for (x0, y0, x1, y1, r) in cutouts {
        let pts: Vec<gpui::Point<Pixels>> = rounded_rect_points(x0, y0, x1, y1, r, 8)
            .into_iter()
            .map(|v| point(px(ox + v.x), px(oy + v.y)))
            .collect();
        let mut pb = PathBuilder::stroke(px(1.5));
        pb.add_polygon(&pts, true);
        if let Ok(path) = pb.build() {
            window.paint_path(path, rim_color);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_polyline(
    window: &mut gpui::Window,
    points: &[Vec2],
    closed: bool,
    ox: f32,
    oy: f32,
    stroke_w: f32,
    dash: StrokeDash,
    color: Hsla,
) {
    if points.len() < 2 {
        return;
    }
    let sw = px(stroke_w.max(1.0));
    let to_pt = |v: Vec2| point(px(ox + v.x), px(oy + v.y));

    match dash {
        StrokeDash::Solid => {
            let mut pb = PathBuilder::stroke(sw);
            if closed {
                let gp_pts: Vec<_> = points.iter().copied().map(to_pt).collect();
                pb.add_polygon(&gp_pts, true);
            } else {
                pb.move_to(to_pt(points[0]));
                for pt in &points[1..] {
                    pb.line_to(to_pt(*pt));
                }
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        StrokeDash::Dashed => {
            let dash_len = (stroke_w * 3.0).max(6.0);
            let gap_len = (stroke_w * 2.0).max(4.0);
            for seg in dash_polyline(points, closed, dash_len, gap_len) {
                if seg.len() < 2 {
                    continue;
                }
                let mut pb = PathBuilder::stroke(sw);
                pb.move_to(to_pt(seg[0]));
                for pt in &seg[1..] {
                    pb.line_to(to_pt(*pt));
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_single_annotation(
    window: &mut gpui::Window,
    source_frame: &BgraFrame,
    scale: f32,
    mon_w: f32,
    mon_h: f32,
    ox: f32,
    oy: f32,
    item: &AnnotationItem,
) {
    let color = rgba8_to_hsla(item.style.color, item.style.opacity);
    let fill_color = rgba8_to_hsla(item.style.effective_fill_color(), item.style.opacity);
    let sw_f = item.style.stroke_width.max(1.0);
    let to_pt = |v: Vec2| point(px(ox + v.x), px(oy + v.y));

    match &item.geometry {
        AnnotationGeometry::Rect {
            min,
            max,
            corner_radius,
        } => {
            let x0 = min.x.min(max.x);
            let y0 = min.y.min(max.y);
            let x1 = min.x.max(max.x);
            let y1 = min.y.max(max.y);
            let w = x1 - x0;
            let h = y1 - y0;
            if w < 1.0 || h < 1.0 {
                return;
            }
            let r = corner_radius.max(0.0);

            if item.style.has_fill() {
                if r < 0.5 {
                    window.paint_quad(fill(
                        Bounds::new(point(px(ox + x0), px(oy + y0)), size(px(w), px(h))),
                        fill_color,
                    ));
                } else {
                    let pts: Vec<_> = rounded_rect_points(x0, y0, x1, y1, r, 8)
                        .into_iter()
                        .map(to_pt)
                        .collect();
                    let mut pb = PathBuilder::fill();
                    pb.add_polygon(&pts, true);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, fill_color);
                    }
                }
            }

            if item.style.has_stroke()
                && let Some((ax0, ay0, ax1, ay1, ar)) =
                    adjusted_rect_for_align(x0, y0, x1, y1, r, sw_f, item.style.stroke_align)
            {
                let pts = rounded_rect_points(ax0, ay0, ax1, ay1, ar, 8);
                stroke_polyline(
                    window,
                    &pts,
                    true,
                    ox,
                    oy,
                    sw_f,
                    item.style.stroke_dash,
                    color,
                );
            }
        }
        AnnotationGeometry::Ellipse { center, radii } => {
            if radii.x.abs() < 1.0 || radii.y.abs() < 1.0 {
                return;
            }
            if item.style.has_fill() {
                let pts: Vec<_> = ellipse_points(*center, *radii, 48)
                    .into_iter()
                    .map(to_pt)
                    .collect();
                let mut pb = PathBuilder::fill();
                pb.add_polygon(&pts, true);
                if let Ok(path) = pb.build() {
                    window.paint_path(path, fill_color);
                }
            }
            if item.style.has_stroke()
                && let Some(adj) = adjusted_ellipse_for_align(*radii, sw_f, item.style.stroke_align)
            {
                let pts = ellipse_points(*center, adj, 48);
                stroke_polyline(
                    window,
                    &pts,
                    true,
                    ox,
                    oy,
                    sw_f,
                    item.style.stroke_dash,
                    color,
                );
            }
        }
        AnnotationGeometry::Polyline { points } => {
            stroke_polyline(
                window,
                points,
                false,
                ox,
                oy,
                sw_f,
                item.style.stroke_dash,
                color,
            );
        }
        AnnotationGeometry::Arrow {
            start,
            end,
            head_size,
        } => match item.style.arrow_style {
            ArrowStyle::Tapered => {
                if let Some(poly) = compute_tapered_arrow_polygon(*start, *end, sw_f, *head_size) {
                    let gp_pts: Vec<_> = poly.into_iter().map(to_pt).collect();
                    let mut pb = PathBuilder::fill();
                    pb.add_polygon(&gp_pts, true);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
            }
            ArrowStyle::Single | ArrowStyle::Double => {
                let dx = end.x - start.x;
                let dy = end.y - start.y;
                let len = dx.hypot(dy);
                if len >= 1.0 {
                    let ux = dx / len;
                    let uy = dy / len;
                    let trim = (*head_size * 0.48).min(len * 0.35);
                    let shaft_start = if item.style.arrow_style == ArrowStyle::Double {
                        Vec2::new(start.x + ux * trim, start.y + uy * trim)
                    } else {
                        *start
                    };
                    let shaft_end = Vec2::new(end.x - ux * trim, end.y - uy * trim);
                    stroke_polyline(
                        window,
                        &[shaft_start, shaft_end],
                        false,
                        ox,
                        oy,
                        sw_f,
                        item.style.stroke_dash,
                        color,
                    );
                }
                if let Some([tip, left, right]) = compute_arrow_head(*start, *end, *head_size) {
                    let mut head = PathBuilder::fill();
                    head.add_polygon(&[to_pt(tip), to_pt(left), to_pt(right)], true);
                    if let Ok(path) = head.build() {
                        window.paint_path(path, color);
                    }
                }
                if item.style.arrow_style == ArrowStyle::Double
                    && let Some([tip, left, right]) = compute_arrow_head(*end, *start, *head_size)
                {
                    let mut head = PathBuilder::fill();
                    head.add_polygon(&[to_pt(tip), to_pt(left), to_pt(right)], true);
                    if let Ok(path) = head.build() {
                        window.paint_path(path, color);
                    }
                }
            }
        },
        AnnotationGeometry::Freehand {
            points,
            is_highlighter,
        } => {
            if points.len() >= 2 {
                let draw_w = if *is_highlighter {
                    px(sw_f.max(4.0))
                } else {
                    px(sw_f)
                };
                let mut pb = PathBuilder::stroke(draw_w);
                pb.move_to(to_pt(points[0].pos));
                for pt in &points[1..] {
                    pb.line_to(to_pt(pt.pos));
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            }
        }
        AnnotationGeometry::Spotlight { .. } => {
            // Painted in unified Pass 1 (`paint_spotlights`).
        }
        AnnotationGeometry::StepNumber { center, radius, .. } => {
            let r = radius.max(8.0);
            let pts: Vec<gpui::Point<Pixels>> = ellipse_points(*center, Vec2::new(r, r), 40)
                .into_iter()
                .map(to_pt)
                .collect();
            let mut fill_pb = PathBuilder::fill();
            fill_pb.add_polygon(&pts, true);
            if let Ok(path) = fill_pb.build() {
                window.paint_path(path, color);
            }
            let ring_w = px((r * 0.14).max(1.8));
            let mut ring_pb = PathBuilder::stroke(ring_w);
            ring_pb.add_polygon(&pts, true);
            if let Ok(path) = ring_pb.build() {
                let ring_alpha = (item.style.opacity * 255.0).round() as u8;
                window.paint_path(path, rgba(0xFFFFFF00 | u32::from(ring_alpha)));
            }
        }
        AnnotationGeometry::Mosaic {
            strokes,
            brush_radius,
            block_size,
        } => {
            paint_mosaic_preview(
                window,
                source_frame,
                scale,
                mon_w,
                mon_h,
                ox,
                oy,
                strokes,
                *brush_radius,
                (*block_size).max(3) as f32,
            );
        }
        AnnotationGeometry::GaussianBlur {
            strokes,
            brush_radius,
            ..
        } => {
            paint_blur_preview(
                window,
                source_frame,
                scale,
                mon_w,
                mon_h,
                ox,
                oy,
                strokes,
                *brush_radius,
            );
        }
        AnnotationGeometry::Text { .. } | AnnotationGeometry::AnnotationEraser { .. } => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_mosaic_preview(
    window: &mut gpui::Window,
    source_frame: &BgraFrame,
    scale: f32,
    mon_w: f32,
    mon_h: f32,
    ox: f32,
    oy: f32,
    strokes: &[Vec2],
    brush_radius: f32,
    block: f32,
) {
    if strokes.is_empty() || source_frame.width == 0 || source_frame.height == 0 {
        return;
    }
    let r = brush_radius.max(2.0);
    let r_sq = r * r;

    // Interpolate along stroke segments so fast brush movement stays continuous like offscreen export.
    let mut centers: Vec<Vec2> = Vec::with_capacity(strokes.len() * 2);
    centers.push(strokes[0]);
    for seg in strokes.windows(2) {
        let dx = seg[1].x - seg[0].x;
        let dy = seg[1].y - seg[0].y;
        let dist = dx.hypot(dy);
        let step = (r * 0.4).max(2.0);
        let steps = (dist / step).ceil().max(1.0) as usize;
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            centers.push(Vec2::new(seg[0].x + dx * t, seg[0].y + dy * t));
        }
    }

    let max_px_x = source_frame.width.saturating_sub(1);
    let max_px_y = source_frame.height.saturating_sub(1);
    let mut painted = std::collections::HashSet::<(i32, i32)>::new();

    for pt in centers {
        let cx = ox + pt.x;
        let cy = oy + pt.y;
        let gx0 = ((cx - r) / block).floor() as i32;
        let gx1 = ((cx + r) / block).ceil() as i32;
        let gy0 = ((cy - r) / block).floor() as i32;
        let gy1 = ((cy + r) / block).ceil() as i32;
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                let bx = gx as f32 * block;
                let by = gy as f32 * block;
                let b_cx = bx + block * 0.5;
                let b_cy = by + block * 0.5;
                let d_x = b_cx - cx;
                let d_y = b_cy - cy;
                // Strict circular brush boundary matching OffscreenCompositor 1:1.
                if d_x * d_x + d_y * d_y > r_sq {
                    continue;
                }
                if !painted.insert((gx, gy)) {
                    continue;
                }
                if bx + block < 0.0 || by + block < 0.0 || bx > mon_w || by > mon_h {
                    continue;
                }
                // True area average inside the block so text silhouettes stay crisp & smooth.
                let px0 = ((bx * scale).floor().max(0.0) as u32).min(max_px_x);
                let py0 = ((by * scale).floor().max(0.0) as u32).min(max_px_y);
                let px1 = (((bx + block) * scale).ceil().max(0.0) as u32)
                    .min(source_frame.width)
                    .max(px0 + 1);
                let py1 = (((by + block) * scale).ceil().max(0.0) as u32)
                    .min(source_frame.height)
                    .max(py0 + 1);
                let step_x = ((px1 - px0) / 4).max(1);
                let step_y = ((py1 - py0) / 4).max(1);
                let mut sr = 0u32;
                let mut sg = 0u32;
                let mut sb = 0u32;
                let mut cnt = 0u32;
                let mut sy = py0;
                while sy < py1 {
                    let mut sx = px0;
                    while sx < px1 {
                        if let Some(c) = source_frame.pixel_at(sx, sy) {
                            sr += u32::from(c.r);
                            sg += u32::from(c.g);
                            sb += u32::from(c.b);
                            cnt += 1;
                        }
                        sx += step_x;
                    }
                    sy += step_y;
                }
                if let (Some(ar), Some(ag), Some(ab)) = (
                    sr.checked_div(cnt),
                    sg.checked_div(cnt),
                    sb.checked_div(cnt),
                ) {
                    let avg = Rgba8::rgb(ar as u8, ag as u8, ab as u8);
                    window.paint_quad(fill(
                        Bounds::new(point(px(bx), px(by)), size(px(block), px(block))),
                        rgba8_to_hsla(avg, 1.0),
                    ));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_blur_preview(
    window: &mut gpui::Window,
    source_frame: &BgraFrame,
    scale: f32,
    mon_w: f32,
    mon_h: f32,
    ox: f32,
    oy: f32,
    strokes: &[Vec2],
    brush_radius: f32,
) {
    let block = 10.0_f32;
    let r = brush_radius.max(8.0);
    let mut painted = std::collections::HashSet::<(i32, i32)>::new();
    for pt in strokes {
        let cx = ox + pt.x;
        let cy = oy + pt.y;
        let gx0 = ((cx - r) / block).floor() as i32;
        let gx1 = ((cx + r) / block).ceil() as i32;
        let gy0 = ((cy - r) / block).floor() as i32;
        let gy1 = ((cy + r) / block).ceil() as i32;
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                if !painted.insert((gx, gy)) {
                    continue;
                }
                let bx = gx as f32 * block;
                let by = gy as f32 * block;
                if bx + block < 0.0 || by + block < 0.0 || bx > mon_w || by > mon_h {
                    continue;
                }
                let mut sum_r = 0u32;
                let mut sum_g = 0u32;
                let mut sum_b = 0u32;
                let mut cnt = 0u32;
                for (dx, dy) in [(0.0, 0.0), (-8.0, 0.0), (8.0, 0.0), (0.0, -8.0), (0.0, 8.0)] {
                    let sx = (((bx + block * 0.5 + dx) * scale).round().max(0.0) as u32)
                        .min(source_frame.width.saturating_sub(1));
                    let sy = (((by + block * 0.5 + dy) * scale).round().max(0.0) as u32)
                        .min(source_frame.height.saturating_sub(1));
                    if let Some(c) = source_frame.pixel_at(sx, sy) {
                        sum_r += c.r as u32;
                        sum_g += c.g as u32;
                        sum_b += c.b as u32;
                        cnt += 1;
                    }
                }
                if let (Some(r), Some(g), Some(b)) = (
                    sum_r.checked_div(cnt),
                    sum_g.checked_div(cnt),
                    sum_b.checked_div(cnt),
                ) {
                    let avg = Rgba8::rgb(r as u8, g as u8, b as u8);
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(bx), px(by)),
                            size(px(block + 1.0), px(block + 1.0)),
                        ),
                        rgba8_to_hsla(avg, 0.92),
                    ));
                }
            }
        }
    }
}
