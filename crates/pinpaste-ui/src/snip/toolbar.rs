use gpui::prelude::FluentBuilder;
use std::time::Duration;

use gpui::{
    AnyElement, Context, CursorStyle, Entity, FontWeight, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ObjectFit, ParentElement, Rgba, StatefulInteractiveElement,
    Styled, StyledImage, Window, div, img, px, rgb, rgba,
};
use pinpaste_core::annotation::{
    AnnotationGeometry, AnnotationStyle, AnnotationTool, ArrowStyle, MosaicEffect, MosaicShape,
    ShapeFillMode, StrokeAlign, StrokeDash, TextBackground, TextEffect, active_color_targets,
    color_distance, contrasting_text_effect_color,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::geometry::{LogicalRect, MonitorInfo};
use pinpaste_core::snip::SnipSession;

use crate::color_picker::ColorPickerState;
use crate::icons::{Icon, build_tooltip};
use crate::scrubber::{ScrubberSpec, ScrubberState, scrubber_pill_with_tooltip};
use crate::snip::SnipOverlayView;
use crate::state::{AppStore, SnipCommitMode, SnipCoordinator};
use crate::theme::ThemePalette;

/// Curated 10-color pro studio palette including Charcoal Black and Pure White (`#FFFFFF`).
pub const ANNOTATION_PALETTE: [Rgba8; 10] = [
    Rgba8::rgb(239, 68, 68),   // Red
    Rgba8::rgb(249, 115, 22),  // Orange
    Rgba8::rgb(234, 179, 8),   // Yellow / Amber
    Rgba8::rgb(34, 197, 94),   // Emerald
    Rgba8::rgb(6, 182, 212),   // Cyan
    Rgba8::rgb(59, 130, 246),  // Blue
    Rgba8::rgb(168, 85, 247),  // Purple
    Rgba8::rgb(236, 72, 153),  // Pink
    Rgba8::rgb(24, 24, 27),    // Studio Charcoal Black
    Rgba8::rgb(255, 255, 255), // Pure White
];

const TOOLTIP_DELAY: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnipScrubberId {
    StrokeWidth,
    FontSize,
    Opacity,
    CornerRadius,
    OutlineWidth,
    RotationDeg,
    MosaicBlock,
    BlurSigma,
    StepNext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorTarget {
    Stroke,
    Fill,
    Outline,
}

/// Resolve `preferred` against only the color channels that genuinely affect rendered pixels for
/// `(tool, style)`, falling back cleanly (`Stroke -> Fill -> Outline`) so every color swatch and
/// color picker action always edits a live, visible channel.
pub fn resolve_active_color_target(
    preferred: ColorTarget,
    tool: AnnotationTool,
    style: &AnnotationStyle,
) -> ColorTarget {
    let targets = active_color_targets(tool, style);
    let valid = match preferred {
        ColorTarget::Stroke => targets.stroke,
        ColorTarget::Fill => targets.fill,
        ColorTarget::Outline => targets.outline,
    };
    if valid {
        preferred
    } else if targets.stroke {
        ColorTarget::Stroke
    } else if targets.fill {
        ColorTarget::Fill
    } else if targets.outline {
        ColorTarget::Outline
    } else {
        ColorTarget::Stroke
    }
}

pub const SPEC_STROKE_WIDTH: ScrubberSpec = ScrubberSpec::new(1.0, 48.0, 1.0, 4.0, "px");
pub const SPEC_MOSAIC_WIDTH: ScrubberSpec = ScrubberSpec::new(6.0, 64.0, 2.0, 4.0, "px");
pub const SPEC_FONT_SIZE: ScrubberSpec = ScrubberSpec::new(10.0, 120.0, 1.0, 3.0, "px");
pub const SPEC_OPACITY_PCT: ScrubberSpec = ScrubberSpec::new(10.0, 100.0, 5.0, 4.0, "%");
pub const SPEC_CORNER_RADIUS: ScrubberSpec = ScrubberSpec::new(0.0, 48.0, 1.0, 4.0, "px");
pub const SPEC_OUTLINE_WIDTH: ScrubberSpec = ScrubberSpec::new(0.0, 16.0, 1.0, 5.0, "px");
pub const SPEC_ROTATION_DEG: ScrubberSpec =
    ScrubberSpec::new(-180.0, 180.0, 1.0, 3.0, "°").with_wrap();
pub const SPEC_MOSAIC_BLOCK: ScrubberSpec = ScrubberSpec::new(3.0, 24.0, 1.0, 4.0, "px");
pub const SPEC_BLUR_SIGMA: ScrubberSpec = ScrubberSpec::new(1.0, 24.0, 1.0, 4.0, "");
pub const SPEC_STEP_NEXT: ScrubberSpec = ScrubberSpec::new(1.0, 99.0, 1.0, 6.0, "");

fn color_to_rgba(c: Rgba8) -> Rgba {
    Rgba {
        r: f32::from(c.r) / 255.0,
        g: f32::from(c.g) / 255.0,
        b: f32::from(c.b) / 255.0,
        a: f32::from(c.a) / 255.0,
    }
}

fn color_to_u32(c: Rgba8) -> u32 {
    ((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32)
}

/// Horizontal anchoring mode for the floating snip toolbar & sub-toolbar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ToolbarHAnchor {
    /// Selection is near the left monitor edge: squeeze flush to `left` margin (`items_start`).
    LeftClamped { left: f32 },
    /// Plenty of space on both sides: symmetric span centered dead-on the selection (`items_center`).
    Centered { left: f32, width: f32 },
    /// Selection is near the right monitor edge: squeeze flush to `right` margin (`items_end`).
    RightClamped { right: f32 },
}

/// Vertical anchoring mode for the floating snip toolbar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ToolbarVAnchor {
    /// Outside below the selection (`top = rel_bottom + 8px`).
    Below { top: f32, space_below_bar: f32 },
    /// Outside above the selection (`bottom = mon_h - rel_top + 8px`), keeping exact 8px clearance
    /// regardless of 1-row vs 2-row sub-toolbar height.
    Above { bottom: f32, space_below_bar: f32 },
    /// Inside the selection near its bottom edge (used for fullscreen or full-height selections),
    /// anchored via `bottom` so expanding sub-toolbars never clip at the screen bottom.
    InsideBottom { bottom: f32, space_below_bar: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarPlacement {
    pub horizontal: ToolbarHAnchor,
    pub vertical: ToolbarVAnchor,
}

/// Compute horizontal centering (with automatic left/right edge squeezing only when needed)
/// and vertical below / above / inside-bottom placement relative to the active monitor.
pub fn compute_toolbar_placement(
    mon: LogicalRect,
    full_selection: LogicalRect,
    bar_w: f32,
    total_h: f32,
) -> ToolbarPlacement {
    const EDGE_MARGIN: f32 = 8.0;
    const GAP: f32 = 8.0;
    const INSIDE_BOTTOM_MARGIN: f32 = 16.0;

    let visible_sel = full_selection.intersect(mon).unwrap_or(full_selection);
    let rel_left = (visible_sel.x - mon.x).clamp(0.0, mon.width);
    let rel_right = (visible_sel.right() - mon.x).clamp(0.0, mon.width);
    let rel_top = (visible_sel.y - mon.y).clamp(0.0, mon.height);
    let rel_bottom = (visible_sel.bottom() - mon.y).clamp(0.0, mon.height);

    let sel_center_x = (rel_left + rel_right) * 0.5;
    let avail_left = (sel_center_x - EDGE_MARGIN).max(0.0);
    let avail_right = (mon.width - EDGE_MARGIN - sel_center_x).max(0.0);
    let needed_half = bar_w * 0.5;

    let horizontal = if avail_left >= needed_half && avail_right >= needed_half {
        let half_span = avail_left.min(avail_right);
        ToolbarHAnchor::Centered {
            left: sel_center_x - half_span,
            width: half_span * 2.0,
        }
    } else if avail_left <= avail_right {
        ToolbarHAnchor::LeftClamped { left: EDGE_MARGIN }
    } else {
        ToolbarHAnchor::RightClamped { right: EDGE_MARGIN }
    };

    let vertical = if rel_bottom + GAP + total_h <= mon.height - EDGE_MARGIN {
        let top = rel_bottom + GAP;
        ToolbarVAnchor::Below {
            top,
            space_below_bar: (mon.height - (top + total_h + 12.0)).max(0.0),
        }
    } else if rel_top - GAP - total_h >= EDGE_MARGIN {
        let bottom = (mon.height - (rel_top - GAP)).max(EDGE_MARGIN);
        ToolbarVAnchor::Above {
            bottom,
            space_below_bar: (bottom - 12.0).max(0.0),
        }
    } else {
        let inside_bottom = (mon.height - rel_bottom + INSIDE_BOTTOM_MARGIN).clamp(
            INSIDE_BOTTOM_MARGIN,
            (mon.height - total_h - EDGE_MARGIN).max(INSIDE_BOTTOM_MARGIN),
        );
        ToolbarVAnchor::InsideBottom {
            bottom: inside_bottom,
            space_below_bar: (inside_bottom - 12.0).max(0.0),
        }
    };

    ToolbarPlacement {
        horizontal,
        vertical,
    }
}

fn primary_tools(
    tb: &pinpaste_core::i18n::ToolbarStrings,
) -> [(AnnotationTool, Icon, &str, &'static str); 12] {
    [
        (AnnotationTool::Select, Icon::Select, &tb.select, "V"),
        (AnnotationTool::Rect, Icon::Rect, &tb.rect, "1"),
        (AnnotationTool::Ellipse, Icon::Ellipse, &tb.ellipse, "2"),
        (AnnotationTool::Arrow, Icon::Arrow, &tb.arrow, "3"),
        (AnnotationTool::Polyline, Icon::Polyline, &tb.line, "4"),
        (AnnotationTool::Brush, Icon::Brush, &tb.brush, "5"),
        (
            AnnotationTool::Highlighter,
            Icon::Highlighter,
            &tb.highlighter,
            "6",
        ),
        (AnnotationTool::Mosaic, Icon::Mosaic, &tb.mosaic, "7"),
        (AnnotationTool::Text, Icon::Text, &tb.text, "8"),
        (
            AnnotationTool::Spotlight,
            Icon::Spotlight,
            &tb.spotlight,
            "H",
        ),
        (
            AnnotationTool::StepNumber,
            Icon::StepNumber,
            &tb.step_number,
            "N",
        ),
        (AnnotationTool::Eraser, Icon::Eraser, &tb.eraser, "0"),
    ]
}

/// Render the icon-driven floating annotation toolbar + pro studio style bar anchored to the selection.
/// Supports per-tool independent styles, dual stroke/fill colors, Inside/Center/Outside borders,
/// Hollow/Filled/Stroke+Fill, Solid/Dashed lines, Single/Double/Tapered arrows, Text pills, Spotlight,
/// and Photoshop-style scrubbable + typeable numeric controls.
#[allow(clippy::too_many_arguments)]
pub fn render_snip_toolbar(
    monitor: &MonitorInfo,
    full_selection: LogicalRect,
    session_entity: &Entity<SnipSession>,
    scrubber: &ScrubberState<SnipScrubberId>,
    color_picker: &mut ColorPickerState,
    color_target: ColorTarget,
    palette: ThemePalette,
    window: &mut Window,
    cx: &mut Context<SnipOverlayView>,
) -> Option<AnyElement> {
    // Render deterministically on exactly ONE monitor (`SnipSession::toolbar_owner_display()`)
    // — zero duplicate toolbars on Monitor seams and never vanishes when panned near/past an edge!
    if session_entity.read(cx).toolbar_owner_display() != Some(monitor.id) {
        return None;
    }
    let mon = monitor.logical_bounds;

    let tb = std::sync::Arc::clone(&cx.global::<AppStore>().config.read(cx).strings.toolbar);
    let (
        active_tool,
        current_style,
        step_counter,
        can_undo,
        can_redo,
        selected_item,
        is_polyline_building,
        is_editing_text,
        is_canvas_dragging,
    ) = {
        let session = session_entity.read(cx);
        let sel = session.annotations.selected_id.and_then(|id| {
            session
                .annotations
                .items
                .iter()
                .find(|i| i.id == id)
                .cloned()
        });
        let live_style = if session.is_editing_text() {
            session.current_style
        } else {
            sel.as_ref()
                .map(|i| i.style)
                .unwrap_or(session.current_style)
        };
        (
            session.active_tool,
            live_style,
            session.step_counter,
            session.annotations.can_undo()
                || session.polyline_building
                || session.is_editing_text(),
            session.annotations.can_redo(),
            sel,
            session.polyline_building,
            session.is_editing_text(),
            session.drag_mode.is_some() || scrubber.is_dragging() || color_picker.is_dragging(),
        )
    };
    let show_tooltips = !is_canvas_dragging;
    let has_selected_item = selected_item.is_some();

    // When `Select` mode has an active annotation selected, expose that item's FULL tool inspector!
    let inspector_tool = match active_tool {
        Some(AnnotationTool::Select) => selected_item.as_ref().map(|it| it.tool_kind()),
        Some(AnnotationTool::Eraser) => None,
        other => other,
    };

    const PRIMARY_W: f32 = 626.0;
    const TOOLBAR_H: f32 = 38.0;
    let is_two_row_inspector = matches!(
        inspector_tool,
        Some(
            AnnotationTool::Rect
                | AnnotationTool::Ellipse
                | AnnotationTool::Arrow
                | AnnotationTool::Polyline
                | AnnotationTool::Text
        )
    ) || (has_selected_item
        && matches!(inspector_tool, Some(AnnotationTool::StepNumber)));
    let est_w = PRIMARY_W;
    let total_h = match (inspector_tool.is_some(), is_two_row_inspector) {
        (false, _) => TOOLBAR_H + 30.0,
        (true, false) => TOOLBAR_H + 40.0,
        (true, true) => TOOLBAR_H + 74.0,
    };

    let placement = compute_toolbar_placement(mon, full_selection, est_w, total_h);

    #[cfg(target_os = "macos")]
    let (k_undo, k_redo, k_save, k_save_as, k_pin_base) = ("⌘Z", "⇧⌘Z", "⌘S", "⇧⌘S", "⌘T");
    #[cfg(not(target_os = "macos"))]
    let (k_undo, k_redo, k_save, k_save_as, k_pin_base) =
        ("Ctrl+Z", "Ctrl+Shift+Z", "Ctrl+S", "Ctrl+Shift+S", "Ctrl+T");
    let k_pin = format!("{k_pin_base} / {}", tb.pin_hint_keys);
    let k_copy = tb.copy_hint_keys.clone();
    let k_cancel = tb.cancel_hint_keys.clone();

    let mut primary_row = div()
        .id("snip-toolbar-primary")
        .cursor(CursorStyle::Arrow)
        .flex()
        .items_center()
        .gap_0p5()
        .px_1p5()
        .py_1()
        .rounded_lg()
        .border_1()
        .border_color(palette.toolbar_border)
        .bg(palette.toolbar_bg)
        .shadow_md()
        .on_hover(cx.listener(|this, hovered, _, cx| {
            this.set_toolbar_row_hover(1, *hovered, cx);
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.commit_pending_inputs(cx);
                cx.stop_propagation();
            }),
        )
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, event, _, cx| {
                this.finish_all_pointer_drags(event, cx);
                cx.stop_propagation();
            }),
        );

    for (idx, (tool, icon, label, shortcut)) in primary_tools(&tb).into_iter().enumerate() {
        let selected = active_tool == Some(tool);
        let fg = if selected {
            palette.accent_text
        } else {
            palette.text_primary
        };
        let mut btn = div()
            .id(("snip-tool", idx))
            .w(px(28.0))
            .h(px(28.0))
            .rounded_md()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(if selected {
                palette.accent
            } else {
                rgba(0x00000000)
            })
            .hover(move |s| {
                if selected {
                    s.bg(palette.accent_hover)
                } else {
                    s.bg(palette.surface_hover)
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.select_tool(tool, cx);
                }),
            )
            .child(icon.render(16.0, fg));
        if show_tooltips {
            btn = btn.tooltip_show_delay(TOOLTIP_DELAY).tooltip(build_tooltip(
                label.to_string(),
                Some(shortcut),
                palette,
            ));
        }
        primary_row = primary_row.child(btn);
    }

    // Divider
    primary_row = primary_row.child(div().w(px(1.0)).h(px(18.0)).mx_1().bg(palette.divider));

    // Undo / Redo
    {
        let fg = if can_undo {
            palette.text_primary
        } else {
            palette.text_muted
        };
        let mut btn = div()
            .id("snip-undo")
            .w(px(28.0))
            .h(px(28.0))
            .rounded_md()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(palette.surface_hover))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.undo_annotation(cx);
                }),
            )
            .child(Icon::Undo.render(15.0, fg));
        if show_tooltips {
            btn = btn.tooltip_show_delay(TOOLTIP_DELAY).tooltip(build_tooltip(
                tb.undo.clone(),
                Some(k_undo),
                palette,
            ));
        }
        primary_row = primary_row.child(btn);
    }
    {
        let fg = if can_redo {
            palette.text_primary
        } else {
            palette.text_muted
        };
        let mut btn = div()
            .id("snip-redo")
            .w(px(28.0))
            .h(px(28.0))
            .rounded_md()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(palette.surface_hover))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.redo_annotation(cx);
                }),
            )
            .child(Icon::Redo.render(15.0, fg));
        if show_tooltips {
            btn = btn.tooltip_show_delay(TOOLTIP_DELAY).tooltip(build_tooltip(
                tb.redo.clone(),
                Some(k_redo),
                palette,
            ));
        }
        primary_row = primary_row.child(btn);
    }

    // Divider
    primary_row = primary_row.child(div().w(px(1.0)).h(px(18.0)).mx_1().bg(palette.divider));

    let ocr_fg = if palette.is_dark {
        color_to_rgba(Rgba8::rgb(212, 212, 216))
    } else {
        color_to_rgba(Rgba8::rgb(63, 63, 70))
    };
    let cancel_fg = if palette.is_dark {
        color_to_rgba(Rgba8::rgb(248, 113, 113))
    } else {
        color_to_rgba(Rgba8::rgb(220, 38, 38))
    };
    let white = color_to_rgba(Rgba8::rgb(255, 255, 255));

    // Commit icons: OCR, Save, Save As, Pin, Cancel, Copy
    let attach_tip = |mut el: gpui::Stateful<gpui::Div>, label: &str, key: Option<&str>| {
        if show_tooltips {
            el = el.tooltip_show_delay(TOOLTIP_DELAY).tooltip(build_tooltip(
                label.to_string(),
                key,
                palette,
            ));
        }
        el
    };
    primary_row = primary_row
        .when(cfg!(target_os = "macos"), |el| {
            el.child(attach_tip(
                div()
                    .id("snip-ocr")
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.surface_hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.commit_snip_mode(SnipCommitMode::OcrToClipboard, cx);
                        }),
                    )
                    .child(Icon::Ocr.render(16.0, ocr_fg)),
                &tb.ocr,
                Some("O"),
            ))
        })
        .child(attach_tip(
            div()
                .id("snip-save")
                .w(px(28.0))
                .h(px(28.0))
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(palette.surface_hover))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.commit_snip_mode(SnipCommitMode::QuickSave, cx);
                    }),
                )
                .child(Icon::Save.render(15.0, palette.text_primary)),
            &tb.save,
            Some(k_save),
        ))
        .child(attach_tip(
            div()
                .id("snip-save-as")
                .w(px(28.0))
                .h(px(28.0))
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(palette.surface_hover))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.commit_snip_mode(SnipCommitMode::SaveAs, cx);
                    }),
                )
                .child(Icon::SaveAs.render(15.0, palette.text_secondary)),
            &tb.save_as,
            Some(k_save_as),
        ))
        .child(attach_tip(
            div()
                .id("snip-pin")
                .w(px(28.0))
                .h(px(28.0))
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(palette.surface)
                .hover(move |s| s.bg(palette.surface_hover))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.commit_snip_mode(SnipCommitMode::PinToScreen, cx);
                    }),
                )
                .child(Icon::Pin.render(15.0, palette.text_primary)),
            &tb.pin,
            Some(&k_pin),
        ))
        .child(attach_tip(
            div()
                .id("snip-cancel")
                .w(px(28.0))
                .h(px(28.0))
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(palette.danger))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                    let coord = cx.global::<AppStore>().snip.clone();
                    SnipCoordinator::cancel_snip(coord, cx);
                })
                .child(Icon::Cancel.render(16.0, cancel_fg)),
            &tb.cancel,
            Some(&k_cancel),
        ))
        .child(attach_tip(
            div()
                .id("snip-copy")
                .w(px(30.0))
                .h(px(28.0))
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(palette.success)
                .hover(|s| s.bg(rgb(0x15803D)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.commit_snip_mode(SnipCommitMode::CopyToClipboard, cx);
                    }),
                )
                .child(Icon::Check.render(16.0, white)),
            &tb.copy,
            Some(&k_copy),
        ));

    // Non-interactive positioning container: centers primary & sub-toolbar symmetrically on the
    // selection when space permits (clicks in empty wings pass straight through to the canvas),
    // and smoothly clamps flush left/right only when near a monitor edge.
    let mut wrapper = div().absolute().flex().flex_col().gap_1();
    wrapper = match placement.horizontal {
        ToolbarHAnchor::LeftClamped { left } => wrapper
            .left(px(left))
            .max_w(px((mon.width - 16.0).max(200.0)))
            .items_start(),
        ToolbarHAnchor::Centered { left, width } => {
            wrapper.left(px(left)).w(px(width)).items_center()
        }
        ToolbarHAnchor::RightClamped { right } => wrapper
            .right(px(right))
            .max_w(px((mon.width - 16.0).max(200.0)))
            .items_end(),
    };
    wrapper = match placement.vertical {
        ToolbarVAnchor::Below { top, .. } => wrapper.top(px(top)),
        ToolbarVAnchor::Above { bottom, .. } | ToolbarVAnchor::InsideBottom { bottom, .. } => {
            wrapper.bottom(px(bottom))
        }
    };
    wrapper = wrapper.child(primary_row);

    // Context-aware secondary pro style bar (mirrors full tool inspector even in Select mode!).
    // Uses explicit shrink-wrapping semantic rows instead of `flex_wrap()` so the container fits
    // tightly around its widest row with zero awkward trailing void on the right edge.
    if let Some(tool) = inspector_tool {
        let mut style_card = div()
            .id("snip-toolbar-style")
            .cursor(CursorStyle::Arrow)
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .px_2()
            .py_1()
            .rounded_lg()
            .border_1()
            .border_color(palette.toolbar_border)
            .bg(palette.toolbar_bg)
            .shadow_md()
            .on_hover(cx.listener(|this, hovered, _, cx| {
                this.set_toolbar_row_hover(2, *hovered, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.commit_pending_inputs(cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event, _, cx| {
                    this.finish_all_pointer_drags(event, cx);
                    cx.stop_propagation();
                }),
            );
        let mut style_row = div().flex().items_center().gap_1();

        let targets = active_color_targets(tool, &current_style);
        let uses_color = targets.any();
        let is_text_tool = tool == AnnotationTool::Text;
        let has_outline = tool.supports_outline();
        let active_target = resolve_active_color_target(color_target, tool, &current_style);

        // Helper for compact recessed segmented icon groups
        let seg_box = || {
            div()
                .p_0p5()
                .rounded_md()
                .bg(palette.track_bg)
                .border_1()
                .border_color(palette.divider)
                .flex()
                .items_center()
                .gap_0p5()
        };

        type OverlayAction = Box<dyn Fn(&mut SnipOverlayView, &mut Context<SnipOverlayView>)>;
        let make_icon_seg_btn = |id: (&'static str, usize),
                                 icon: Icon,
                                 active: bool,
                                 tip: String,
                                 cx: &Context<SnipOverlayView>,
                                 on_click: OverlayAction| {
            let fg = if active {
                palette.control_active_text
            } else {
                palette.text_secondary
            };
            let mut btn = div()
                .id(id)
                .w(px(24.0))
                .h(px(22.0))
                .rounded_sm()
                .border_1()
                .border_color(if active {
                    palette.control_active_border
                } else {
                    rgba(0x00000000)
                })
                .bg(if active {
                    palette.control_active
                } else {
                    rgba(0x00000000)
                })
                .hover(move |s| {
                    if active {
                        s.bg(palette.control_active)
                    } else {
                        s.bg(palette.surface_hover)
                    }
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        on_click(this, cx);
                    }),
                )
                .child(icon.render(
                    if matches!(icon, Icon::StrokeSolid | Icon::StrokeDashed) {
                        15.0
                    } else {
                        13.0
                    },
                    fg,
                ));
            if show_tooltips {
                btn = btn
                    .tooltip_show_delay(TOOLTIP_DELAY)
                    .tooltip(build_tooltip(tip, None, palette));
            }
            btn
        };

        let make_scrubber = |id_tag: &'static str,
                             scrub_id: SnipScrubberId,
                             icon: Option<Icon>,
                             prefix_txt: Option<&'static str>,
                             val: f32,
                             spec: ScrubberSpec,
                             min_w: f32,
                             title: String,
                             cx: &Context<SnipOverlayView>| {
            scrubber_pill_with_tooltip(
                id_tag,
                icon,
                prefix_txt,
                val,
                spec,
                scrubber.typing_input(scrub_id),
                scrubber.active_drag_id() == Some(scrub_id),
                min_w,
                title,
                &tb.scrubber_hint,
                show_tooltips,
                palette,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.begin_scrubber(scrub_id, event.position, val, spec, window, cx);
                }),
            )
            .on_scroll(cx.listener(move |this, event, _, cx| {
                cx.stop_propagation();
                this.scroll_scrubber(scrub_id, val, event, spec, cx);
            }))
        };

        // 1. Color Target Switcher — renders ONLY the color channels that actually take effect right now,
        // and collapses cleanly when only a single channel is active (zero dead/no-op color buttons!).
        if targets.count() >= 2 {
            let stroke_hex = color_to_u32(current_style.color);
            let fill_hex = color_to_u32(current_style.fill_color);
            let outline_hex = color_to_u32(current_style.outline_color);
            let is_stroke = active_target == ColorTarget::Stroke;
            let is_fill = active_target == ColorTarget::Fill;
            let is_outline = active_target == ColorTarget::Outline;
            let mut target_box = seg_box();

            if targets.stroke {
                let stroke_tip = if is_text_tool {
                    tb.color_text.clone()
                } else if tool == AnnotationTool::StepNumber {
                    tb.color_fill.clone()
                } else {
                    tb.color_stroke.clone()
                };

                let stroke_glyph = if is_text_tool {
                    // Classic editor "A" with live color bar underneath — unmistakably Text Color!
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(11.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if is_stroke {
                                    palette.control_active_text
                                } else {
                                    palette.text_primary
                                })
                                .child("A"),
                        )
                        .child(
                            div()
                                .mt(px(1.0))
                                .w(px(12.0))
                                .h(px(3.0))
                                .rounded_full()
                                .bg(rgb(stroke_hex))
                                .border_1()
                                .border_color(rgba(0x00000038)),
                        )
                        .into_any_element()
                } else if tool == AnnotationTool::StepNumber {
                    div()
                        .w(px(12.0))
                        .h(px(12.0))
                        .rounded_full()
                        .bg(rgb(stroke_hex))
                        .border_1()
                        .border_color(palette.panel_border)
                        .into_any_element()
                } else {
                    div()
                        .w(px(14.0))
                        .h(px(14.0))
                        .rounded_full()
                        .border_1()
                        .border_color(palette.panel_border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w(px(11.0))
                                .h(px(11.0))
                                .rounded_full()
                                .border_2()
                                .border_color(rgb(stroke_hex)),
                        )
                        .into_any_element()
                };

                let mut t_btn = div()
                    .id("snip-target-stroke")
                    .w(px(24.0))
                    .h(px(22.0))
                    .rounded_sm()
                    .border_1()
                    .border_color(if is_stroke {
                        palette.control_active_border
                    } else {
                        rgba(0x00000000)
                    })
                    .bg(if is_stroke {
                        palette.control_active
                    } else {
                        rgba(0x00000000)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_color_target(ColorTarget::Stroke, cx);
                        }),
                    )
                    .child(stroke_glyph);
                if show_tooltips {
                    t_btn = t_btn
                        .tooltip_show_delay(TOOLTIP_DELAY)
                        .tooltip(build_tooltip(stroke_tip, None, palette));
                }
                target_box = target_box.child(t_btn);
            }

            if targets.fill {
                let fill_tip = if is_text_tool {
                    tb.color_text_bg.clone()
                } else {
                    tb.color_fill.clone()
                };
                let fill_glyph = if is_text_tool {
                    // Rounded background card swatch — clearly represents Text Background pill color.
                    div()
                        .w(px(14.0))
                        .h(px(11.0))
                        .rounded(px(3.0))
                        .bg(rgb(fill_hex))
                        .border_1()
                        .border_color(palette.panel_border)
                        .into_any_element()
                } else {
                    div()
                        .w(px(12.0))
                        .h(px(12.0))
                        .rounded_full()
                        .bg(rgb(fill_hex))
                        .border_1()
                        .border_color(palette.panel_border)
                        .into_any_element()
                };
                let mut t_btn = div()
                    .id("snip-target-fill")
                    .w(px(24.0))
                    .h(px(22.0))
                    .rounded_sm()
                    .border_1()
                    .border_color(if is_fill {
                        palette.control_active_border
                    } else {
                        rgba(0x00000000)
                    })
                    .bg(if is_fill {
                        palette.control_active
                    } else {
                        rgba(0x00000000)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_color_target(ColorTarget::Fill, cx);
                        }),
                    )
                    .child(fill_glyph);
                if show_tooltips {
                    t_btn = t_btn
                        .tooltip_show_delay(TOOLTIP_DELAY)
                        .tooltip(build_tooltip(fill_tip, None, palette));
                }
                target_box = target_box.child(t_btn);
            }

            if targets.outline {
                let mut t_btn = div()
                    .id("snip-target-outline")
                    .w(px(24.0))
                    .h(px(22.0))
                    .rounded_sm()
                    .border_1()
                    .border_color(if is_outline {
                        palette.control_active_border
                    } else {
                        rgba(0x00000000)
                    })
                    .bg(if is_outline {
                        palette.control_active
                    } else {
                        rgba(0x00000000)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_color_target(ColorTarget::Outline, cx);
                        }),
                    )
                    .child(
                        div()
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded_sm()
                            .border_1()
                            .border_color(palette.panel_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .w(px(11.0))
                                    .h(px(11.0))
                                    .rounded_xs()
                                    .border_2()
                                    .border_color(rgb(outline_hex))
                                    .bg(rgba(0x00000000)),
                            ),
                    );
                if show_tooltips {
                    t_btn = t_btn
                        .tooltip_show_delay(TOOLTIP_DELAY)
                        .tooltip(build_tooltip(tb.color_outline.clone(), None, palette));
                }
                target_box = target_box.child(t_btn);
            }

            style_row = style_row.child(target_box);
        }

        // 2. Expanded 10-Swatch Studio Color Palette + Interactive Color Wheel Picker Trigger
        let mut picker_popover: Option<AnyElement> = None;
        if uses_color {
            let active_color = match active_target {
                ColorTarget::Stroke => current_style.color,
                ColorTarget::Fill => current_style.fill_color,
                ColorTarget::Outline => current_style.outline_color,
            };
            color_picker.sync_external_color(active_color);

            let mut matched_preset = false;
            let mut swatch_group = div().flex().items_center().gap_0p5();
            for (c_idx, color) in ANNOTATION_PALETTE.into_iter().enumerate() {
                let is_active = color_distance(active_color, color) <= 12;
                if is_active {
                    matched_preset = true;
                }
                let hex = color_to_u32(color);
                let target = active_target;
                let luma = 0.299 * color.r as f32 + 0.587 * color.g as f32 + 0.114 * color.b as f32;
                let dot_border = if is_active {
                    if palette.is_dark && luma < 45.0 {
                        rgba(0xFFFFFF44)
                    } else {
                        rgba(0x00000038)
                    }
                } else if !palette.is_dark && luma > 215.0 {
                    rgba(0x00000044)
                } else if palette.is_dark && luma < 45.0 {
                    rgba(0xFFFFFF44)
                } else {
                    palette.panel_border
                };
                // Double-ring active indicator (outer accent ring + dark/light toolbar gap + inner dot)
                // so Pure White on dark theme and Pure Black on light theme are 100% unmistakable!
                let mut sw_btn = div()
                    .id(("snip-color", c_idx))
                    .w(px(20.0))
                    .h(px(20.0))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_2()
                    .border_color(if is_active {
                        palette.accent
                    } else {
                        rgba(0x00000000)
                    })
                    .bg(if is_active {
                        palette.toolbar_bg
                    } else {
                        rgba(0x00000000)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.apply_color_for_target(tool, target, color, true, cx);
                        }),
                    )
                    .child(
                        div()
                            .w(px(if is_active { 12.0 } else { 15.0 }))
                            .h(px(if is_active { 12.0 } else { 15.0 }))
                            .rounded_full()
                            .bg(rgb(hex))
                            .border_1()
                            .border_color(dot_border),
                    );
                if show_tooltips {
                    sw_btn = sw_btn
                        .tooltip_show_delay(TOOLTIP_DELAY)
                        .tooltip(build_tooltip(format!("#{hex:06X}"), None, palette));
                }
                swatch_group = swatch_group.child(sw_btn);
            }

            // Rainbow Color Wheel trigger button (highlights with double-ring when custom color or picker is active)
            let is_custom_active = !matched_preset || color_picker.open;
            let active_hex = color_to_u32(active_color);
            let wheel_img = color_picker.ensure_wheel_icon();
            let mut wheel_btn = div()
                .id("snip-color-wheel")
                .relative()
                .w(px(22.0))
                .h(px(22.0))
                .ml_0p5()
                .rounded_full()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .border_2()
                .border_color(if is_custom_active {
                    palette.accent
                } else {
                    rgba(0x00000000)
                })
                .bg(if is_custom_active {
                    palette.toolbar_bg
                } else {
                    rgba(0x00000000)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_color_picker(active_color, cx);
                    }),
                );
            if show_tooltips {
                wheel_btn = wheel_btn
                    .tooltip_show_delay(TOOLTIP_DELAY)
                    .tooltip(build_tooltip(tb.color_picker.clone(), None, palette));
            }
            if let Some(wheel) = wheel_img {
                wheel_btn = wheel_btn.child(
                    img(wheel)
                        .object_fit(ObjectFit::Fill)
                        .w(px(16.0))
                        .h(px(16.0)),
                );
            }
            if !matched_preset {
                wheel_btn = wheel_btn.child(
                    div()
                        .absolute()
                        .w(px(7.0))
                        .h(px(7.0))
                        .rounded_full()
                        .bg(rgb(active_hex))
                        .border_1()
                        .border_color(rgba(0x00000055)),
                );
            }
            swatch_group = swatch_group.child(wheel_btn);
            style_row = style_row.child(swatch_group);

            if color_picker.open {
                let saved_colors = session_entity.read(cx).custom_colors_for_tool(tool);
                picker_popover = Some(color_picker.render_popover(
                    tb.color_picker.clone(),
                    tb.recent_colors.clone(),
                    tb.hex_input_hint.clone(),
                    &saved_colors,
                    active_color,
                    palette,
                    window,
                    cx,
                ));
            }
        }

        // 3. Curated Quick Size Presets + Photoshop Scrubbable Numeric Pill
        // (Mosaic renders its own bar; Filled-only Rect/Ellipse has no primary stroke width.)
        let is_font_tool = matches!(tool, AnnotationTool::Text | AnnotationTool::StepNumber);
        let show_size_controls =
            !matches!(tool, AnnotationTool::Spotlight | AnnotationTool::Mosaic)
                && !(matches!(tool, AnnotationTool::Rect | AnnotationTool::Ellipse)
                    && !current_style.has_stroke());
        if show_size_controls {
            if uses_color {
                style_row =
                    style_row.child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider));
            }

            if is_font_tool {
                let font_presets: [(String, f32, f32); 4] = [
                    (tb.stroke_thin.clone(), 14.0, 4.0),
                    (tb.stroke_medium.clone(), 18.0, 6.5),
                    (tb.stroke_thick.clone(), 24.0, 9.0),
                    (tb.stroke_heavy.clone(), 32.0, 12.0),
                ];
                let mut dot_group = div().flex().items_center().gap_0p5();
                for (s_idx, (label, fs, dot_px)) in font_presets.into_iter().enumerate() {
                    let is_active = (current_style.font_size - fs).abs() <= 0.6;
                    let mut d_btn =
                        div()
                            .id(("snip-fsize", s_idx))
                            .w(px(20.0))
                            .h(px(24.0))
                            .rounded_md()
                            .border_1()
                            .border_color(if is_active {
                                palette.control_active_border
                            } else {
                                rgba(0x00000000)
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(if is_active {
                                palette.control_active
                            } else {
                                rgba(0x00000000)
                            })
                            .hover(move |s| {
                                if is_active {
                                    s.bg(palette.control_active)
                                } else {
                                    s.bg(palette.surface_hover)
                                }
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.update_style_and_persist(cx, |st| st.font_size = fs);
                                }),
                            )
                            .child(div().w(px(dot_px)).h(px(dot_px)).rounded_full().bg(
                                if is_active {
                                    palette.control_active_text
                                } else {
                                    palette.text_primary
                                },
                            ));
                    if show_tooltips {
                        d_btn = d_btn
                            .tooltip_show_delay(TOOLTIP_DELAY)
                            .tooltip(build_tooltip(format!("{label} ({fs:.0}px)"), None, palette));
                    }
                    dot_group = dot_group.child(d_btn);
                }
                style_row = style_row.child(dot_group).child(make_scrubber(
                    "snip-scrub-font",
                    SnipScrubberId::FontSize,
                    None,
                    None,
                    current_style.font_size,
                    SPEC_FONT_SIZE,
                    48.0,
                    tb.font_size.clone(),
                    cx,
                ));
            } else {
                let width_presets: [(String, f32, f32); 4] = if tool == AnnotationTool::Highlighter
                {
                    [
                        (tb.stroke_thin.clone(), 8.0, 4.5),
                        (tb.stroke_medium.clone(), 14.0, 7.0),
                        (tb.stroke_thick.clone(), 20.0, 9.5),
                        (tb.stroke_heavy.clone(), 28.0, 12.0),
                    ]
                } else {
                    [
                        (tb.stroke_thin.clone(), 2.0, 4.0),
                        (tb.stroke_medium.clone(), 4.0, 6.5),
                        (tb.stroke_thick.clone(), 7.0, 9.5),
                        (tb.stroke_heavy.clone(), 12.0, 12.0),
                    ]
                };
                let mut dot_group = div().flex().items_center().gap_0p5();
                for (s_idx, (label, sw, dot_px)) in width_presets.into_iter().enumerate() {
                    let is_active = (current_style.stroke_width - sw).abs() <= 0.6;
                    let mut d_btn =
                        div()
                            .id(("snip-stroke", s_idx))
                            .w(px(20.0))
                            .h(px(24.0))
                            .rounded_md()
                            .border_1()
                            .border_color(if is_active {
                                palette.control_active_border
                            } else {
                                rgba(0x00000000)
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(if is_active {
                                palette.control_active
                            } else {
                                rgba(0x00000000)
                            })
                            .hover(move |s| {
                                if is_active {
                                    s.bg(palette.control_active)
                                } else {
                                    s.bg(palette.surface_hover)
                                }
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.update_style_and_persist(cx, |st| st.stroke_width = sw);
                                }),
                            )
                            .child(div().w(px(dot_px)).h(px(dot_px)).rounded_full().bg(
                                if is_active {
                                    palette.control_active_text
                                } else {
                                    palette.text_primary
                                },
                            ));
                    if show_tooltips {
                        d_btn = d_btn
                            .tooltip_show_delay(TOOLTIP_DELAY)
                            .tooltip(build_tooltip(format!("{label} ({sw:.0}px)"), None, palette));
                    }
                    dot_group = dot_group.child(d_btn);
                }
                style_row = style_row.child(dot_group).child(make_scrubber(
                    "snip-scrub-width",
                    SnipScrubberId::StrokeWidth,
                    None,
                    None,
                    current_style.stroke_width,
                    SPEC_STROKE_WIDTH,
                    46.0,
                    tb.stroke_width.clone(),
                    cx,
                ));
            }
        }

        // 4. Opacity Scrubber (all color & spotlight tools)
        if uses_color {
            let op_pct = (current_style.opacity * 100.0).round();
            style_row = style_row
                .child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider))
                .child(make_scrubber(
                    "snip-scrub-opacity",
                    SnipScrubberId::Opacity,
                    None,
                    None,
                    op_pct,
                    SPEC_OPACITY_PCT,
                    50.0,
                    tb.opacity.clone(),
                    cx,
                ));
        }

        // 5. Tool-Specific Pro Controls (starts cleanly on Row 2 for multi-row inspectors!)
        if is_two_row_inspector {
            style_card = style_card.child(style_row);
            style_row = div().flex().items_center().gap_1();
        }
        match tool {
            AnnotationTool::Rect | AnnotationTool::Ellipse => {
                let fm = current_style.effective_fill_mode();
                let sa = current_style.stroke_align;
                let sd = current_style.stroke_dash;

                // Fill Mode: Hollow / Filled / Stroke+Fill
                if !is_two_row_inspector {
                    style_row =
                        style_row.child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider));
                }
                style_row = style_row.child(
                    seg_box()
                        .child(make_icon_seg_btn(
                            ("snip-fm", 0),
                            Icon::Hollow,
                            fm == ShapeFillMode::Hollow,
                            tb.hollow.clone(),
                            cx,
                            Box::new(|this, cx| {
                                this.set_color_target(ColorTarget::Stroke, cx);
                                this.update_style_and_persist(cx, |st| {
                                    st.set_fill_mode(ShapeFillMode::Hollow);
                                });
                            }),
                        ))
                        .child(make_icon_seg_btn(
                            ("snip-fm", 1),
                            Icon::Filled,
                            fm == ShapeFillMode::Filled,
                            tb.filled.clone(),
                            cx,
                            Box::new(|this, cx| {
                                this.set_color_target(ColorTarget::Fill, cx);
                                this.update_style_and_persist(cx, |st| {
                                    st.set_fill_mode(ShapeFillMode::Filled);
                                });
                            }),
                        ))
                        .child(make_icon_seg_btn(
                            ("snip-fm", 2),
                            Icon::StrokeAndFill,
                            fm == ShapeFillMode::StrokeAndFill,
                            tb.fill_both.clone(),
                            cx,
                            Box::new(|this, cx| {
                                this.update_style_and_persist(cx, |st| {
                                    st.set_fill_mode(ShapeFillMode::StrokeAndFill);
                                });
                            }),
                        )),
                );

                // Decorative Border Position (Inner / Dual Both Sides / Outer) — works across ALL fill modes!
                // Clicking any button when outline_width == 0 activates a crisp 2.5px border immediately
                // (with automatic high-contrast color); clicking the active button again turns it off.
                let border_active = current_style.outline_width > 0.5;
                let toggle_border = |target_align: StrokeAlign| {
                    Box::new(
                        move |this: &mut SnipOverlayView, cx: &mut Context<SnipOverlayView>| {
                            this.update_style_and_persist(cx, |st| {
                                if st.outline_width > 0.5 && st.stroke_align == target_align {
                                    st.outline_width = 0.0;
                                } else {
                                    st.stroke_align = target_align;
                                    if st.outline_width <= 0.5 {
                                        st.outline_width = 2.5;
                                    }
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
                        },
                    )
                        as Box<dyn Fn(&mut SnipOverlayView, &mut Context<SnipOverlayView>)>
                };
                let align_tip = |base: &str, is_on: bool| -> String {
                    if is_on {
                        format!("{base}{}", tb.toggle_off_suffix)
                    } else {
                        base.to_string()
                    }
                };
                style_row = style_row.child(
                    seg_box()
                        .child(make_icon_seg_btn(
                            ("snip-sa", 0),
                            Icon::AlignInside,
                            border_active && sa == StrokeAlign::Inside,
                            align_tip(&tb.align_inside, border_active && sa == StrokeAlign::Inside),
                            cx,
                            toggle_border(StrokeAlign::Inside),
                        ))
                        .child(make_icon_seg_btn(
                            ("snip-sa", 1),
                            Icon::AlignCenter,
                            border_active && sa == StrokeAlign::Center,
                            align_tip(&tb.align_center, border_active && sa == StrokeAlign::Center),
                            cx,
                            toggle_border(StrokeAlign::Center),
                        ))
                        .child(make_icon_seg_btn(
                            ("snip-sa", 2),
                            Icon::AlignOutside,
                            border_active && sa == StrokeAlign::Outside,
                            align_tip(
                                &tb.align_outside,
                                border_active && sa == StrokeAlign::Outside,
                            ),
                            cx,
                            toggle_border(StrokeAlign::Outside),
                        )),
                );

                // Line Dash (Solid / Dashed) when stroke visible
                if current_style.has_stroke() {
                    style_row = style_row.child(
                        seg_box()
                            .child(make_icon_seg_btn(
                                ("snip-sd", 0),
                                Icon::StrokeSolid,
                                sd == StrokeDash::Solid,
                                tb.line_solid.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.stroke_dash = StrokeDash::Solid;
                                    });
                                }),
                            ))
                            .child(make_icon_seg_btn(
                                ("snip-sd", 1),
                                Icon::StrokeDashed,
                                sd == StrokeDash::Dashed,
                                tb.line_dashed.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.stroke_dash = StrokeDash::Dashed;
                                    });
                                }),
                            )),
                    );
                }

                // Corner radius scrubber for Rect
                if tool == AnnotationTool::Rect {
                    style_row = style_row.child(make_scrubber(
                        "snip-scrub-radius",
                        SnipScrubberId::CornerRadius,
                        Some(Icon::CornerRadius),
                        None,
                        current_style.corner_radius,
                        SPEC_CORNER_RADIUS,
                        56.0,
                        tb.corner_radius.clone(),
                        cx,
                    ));
                }
            }

            AnnotationTool::Arrow => {
                let ast = current_style.arrow_style;
                let sd = current_style.stroke_dash;
                if !is_two_row_inspector {
                    style_row =
                        style_row.child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider));
                }
                style_row = style_row.child(
                    seg_box()
                        .child(make_icon_seg_btn(
                            ("snip-ast", 0),
                            Icon::Arrow,
                            ast == ArrowStyle::Single,
                            tb.arrow_single.clone(),
                            cx,
                            Box::new(|this, cx| {
                                this.update_style_and_persist(cx, |st| {
                                    st.arrow_style = ArrowStyle::Single;
                                });
                            }),
                        ))
                        .child(make_icon_seg_btn(
                            ("snip-ast", 1),
                            Icon::ArrowDouble,
                            ast == ArrowStyle::Double,
                            tb.arrow_double.clone(),
                            cx,
                            Box::new(|this, cx| {
                                this.update_style_and_persist(cx, |st| {
                                    st.arrow_style = ArrowStyle::Double;
                                });
                            }),
                        ))
                        .child(make_icon_seg_btn(
                            ("snip-ast", 2),
                            Icon::ArrowTapered,
                            ast == ArrowStyle::Tapered,
                            tb.arrow_tapered.clone(),
                            cx,
                            Box::new(|this, cx| {
                                this.update_style_and_persist(cx, |st| {
                                    st.arrow_style = ArrowStyle::Tapered;
                                });
                            }),
                        )),
                );

                if ast != ArrowStyle::Tapered {
                    style_row = style_row.child(
                        seg_box()
                            .child(make_icon_seg_btn(
                                ("snip-asd", 0),
                                Icon::StrokeSolid,
                                sd == StrokeDash::Solid,
                                tb.line_solid.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.stroke_dash = StrokeDash::Solid;
                                    });
                                }),
                            ))
                            .child(make_icon_seg_btn(
                                ("snip-asd", 1),
                                Icon::StrokeDashed,
                                sd == StrokeDash::Dashed,
                                tb.line_dashed.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.stroke_dash = StrokeDash::Dashed;
                                    });
                                }),
                            )),
                    );
                }
            }

            AnnotationTool::Polyline => {
                let sd = current_style.stroke_dash;
                if !is_two_row_inspector {
                    style_row =
                        style_row.child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider));
                }
                style_row = style_row.child(
                    seg_box()
                        .child(make_icon_seg_btn(
                            ("snip-psd", 0),
                            Icon::StrokeSolid,
                            sd == StrokeDash::Solid,
                            tb.line_solid.clone(),
                            cx,
                            Box::new(|this, cx| {
                                this.update_style_and_persist(cx, |st| {
                                    st.stroke_dash = StrokeDash::Solid;
                                });
                            }),
                        ))
                        .child(make_icon_seg_btn(
                            ("snip-psd", 1),
                            Icon::StrokeDashed,
                            sd == StrokeDash::Dashed,
                            tb.line_dashed.clone(),
                            cx,
                            Box::new(|this, cx| {
                                this.update_style_and_persist(cx, |st| {
                                    st.stroke_dash = StrokeDash::Dashed;
                                });
                            }),
                        )),
                );
            }

            AnnotationTool::Spotlight => {
                style_row = style_row
                    .child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider))
                    .child(make_scrubber(
                        "snip-scrub-sp-radius",
                        SnipScrubberId::CornerRadius,
                        Some(Icon::CornerRadius),
                        None,
                        current_style.corner_radius,
                        SPEC_CORNER_RADIUS,
                        50.0,
                        tb.corner_radius.clone(),
                        cx,
                    ));
            }

            AnnotationTool::Text => {
                let bold = current_style.text_bold;
                let italic = current_style.text_italic;
                let tbg = current_style.text_bg;
                let tfx = current_style.text_effect;
                if !is_two_row_inspector {
                    style_row =
                        style_row.child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider));
                }
                style_row = style_row
                    .child(
                        seg_box()
                            .child(make_icon_seg_btn(
                                ("snip-txt-bi", 0),
                                Icon::Bold,
                                bold,
                                tb.bold.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.text_bold = !st.text_bold;
                                    });
                                }),
                            ))
                            .child(make_icon_seg_btn(
                                ("snip-txt-bi", 1),
                                Icon::Italic,
                                italic,
                                tb.italic.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.text_italic = !st.text_italic;
                                    });
                                }),
                            )),
                    )
                    .child(
                        seg_box()
                            .child(make_icon_seg_btn(
                                ("snip-txt-bg", 0),
                                Icon::TextBgNone,
                                tbg == TextBackground::None,
                                tb.text_bg_none.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.text_bg = TextBackground::None;
                                    });
                                    this.reset_fill_target_if_hidden(cx);
                                }),
                            ))
                            .child(make_icon_seg_btn(
                                ("snip-txt-bg", 1),
                                Icon::TextBgFilled,
                                tbg == TextBackground::Filled,
                                tb.text_bg_filled.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.text_bg = TextBackground::Filled;
                                    });
                                }),
                            ))
                            .child(make_icon_seg_btn(
                                ("snip-txt-bg", 2),
                                Icon::TextBgBordered,
                                tbg == TextBackground::Bordered,
                                tb.text_bg_bordered.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.text_bg = TextBackground::Bordered;
                                    });
                                }),
                            )),
                    )
                    // 5 Artistic Text Effects: Plain, Stroke Outline, Drop Shadow, Outer Glow, 3D Emboss
                    .child(
                        seg_box()
                            .child(make_icon_seg_btn(
                                ("snip-txt-fx", 0),
                                Icon::Text,
                                tfx == TextEffect::None,
                                tb.text_fx_none.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.text_effect = TextEffect::None;
                                        st.outline_width = 0.0;
                                    });
                                }),
                            ))
                            .child(make_icon_seg_btn(
                                ("snip-txt-fx", 1),
                                Icon::TextOutline,
                                tfx == TextEffect::Outline,
                                tb.text_fx_outline.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.text_effect = TextEffect::Outline;
                                        if st.outline_width < 1.0 {
                                            st.outline_width = 3.0;
                                        }
                                        st.outline_color = contrasting_text_effect_color(
                                            st.color,
                                            TextEffect::Outline,
                                            st.outline_color,
                                        );
                                    });
                                }),
                            ))
                            .child(make_icon_seg_btn(
                                ("snip-txt-fx", 2),
                                Icon::TextShadow,
                                tfx == TextEffect::Shadow,
                                tb.text_fx_shadow.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        if matches!(
                                            st.text_effect,
                                            TextEffect::Outline | TextEffect::Emboss3d
                                        ) {
                                            st.outline_width = 0.0;
                                        }
                                        st.text_effect = TextEffect::Shadow;
                                    });
                                }),
                            ))
                            .child(make_icon_seg_btn(
                                ("snip-txt-fx", 3),
                                Icon::TextGlow,
                                tfx == TextEffect::Glow,
                                tb.text_fx_glow.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        if matches!(
                                            st.text_effect,
                                            TextEffect::Outline | TextEffect::Emboss3d
                                        ) {
                                            st.outline_width = 0.0;
                                        }
                                        st.text_effect = TextEffect::Glow;
                                        st.outline_color = contrasting_text_effect_color(
                                            st.color,
                                            TextEffect::Glow,
                                            st.outline_color,
                                        );
                                    });
                                }),
                            ))
                            .child(make_icon_seg_btn(
                                ("snip-txt-fx", 4),
                                Icon::Text3d,
                                tfx == TextEffect::Emboss3d,
                                tb.text_fx_3d.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.text_effect = TextEffect::Emboss3d;
                                        if st.outline_width < 1.0 {
                                            st.outline_width = 2.0;
                                        }
                                        st.outline_color = contrasting_text_effect_color(
                                            st.color,
                                            TextEffect::Emboss3d,
                                            st.outline_color,
                                        );
                                    });
                                }),
                            )),
                    );
            }

            AnnotationTool::StepNumber => {
                let badge_num = selected_item
                    .as_ref()
                    .and_then(|it| match it.geometry {
                        AnnotationGeometry::StepNumber { number, .. } => Some(number),
                        _ => None,
                    })
                    .unwrap_or(step_counter);
                if !is_two_row_inspector {
                    style_row =
                        style_row.child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider));
                }
                style_row = style_row.child(make_scrubber(
                    "snip-scrub-step",
                    SnipScrubberId::StepNext,
                    None,
                    Some("#"),
                    badge_num as f32,
                    SPEC_STEP_NEXT,
                    42.0,
                    tb.step_next_hint.clone(),
                    cx,
                ));
            }

            AnnotationTool::Mosaic => {
                let eff = current_style.mosaic_effect;
                let shp = current_style.mosaic_shape;

                let is_selected_redaction =
                    has_selected_item && active_tool == Some(AnnotationTool::Select);
                let is_brush_redaction = if is_selected_redaction {
                    selected_item.as_ref().is_some_and(|it| {
                        matches!(
                            it.geometry,
                            AnnotationGeometry::Mosaic { .. }
                                | AnnotationGeometry::GaussianBlur { .. }
                        )
                    })
                } else {
                    shp == MosaicShape::Brush
                };

                // Effect selector: Smooth Gaussian Blur vs Pixelate Grid (works live on selected items!)
                style_row = style_row.child(
                    seg_box()
                        .child(make_icon_seg_btn(
                            ("snip-meff", 0),
                            Icon::Blur,
                            eff == MosaicEffect::Blur,
                            tb.mosaic_blur.clone(),
                            cx,
                            Box::new(|this, cx| {
                                this.update_style_and_persist(cx, |st| {
                                    st.mosaic_effect = MosaicEffect::Blur;
                                });
                            }),
                        ))
                        .child(make_icon_seg_btn(
                            ("snip-meff", 1),
                            Icon::Mosaic,
                            eff == MosaicEffect::Pixelate,
                            tb.mosaic_pixelate.clone(),
                            cx,
                            Box::new(|this, cx| {
                                this.update_style_and_persist(cx, |st| {
                                    st.mosaic_effect = MosaicEffect::Pixelate;
                                });
                            }),
                        )),
                );

                // Drawing shape selector (shown when authoring new redactions)
                if !is_selected_redaction {
                    style_row = style_row.child(
                        seg_box()
                            .child(make_icon_seg_btn(
                                ("snip-mshp", 0),
                                Icon::Brush,
                                shp == MosaicShape::Brush,
                                tb.mosaic_brush.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.mosaic_shape = MosaicShape::Brush;
                                    });
                                }),
                            ))
                            .child(make_icon_seg_btn(
                                ("snip-mshp", 1),
                                Icon::Rect,
                                shp == MosaicShape::Rect,
                                tb.mosaic_rect.clone(),
                                cx,
                                Box::new(|this, cx| {
                                    this.update_style_and_persist(cx, |st| {
                                        st.mosaic_shape = MosaicShape::Rect;
                                    });
                                }),
                            )),
                    );
                }

                // Brush size presets + scrubber (shown in Brush mode or when editing a brush redaction)
                if is_brush_redaction {
                    let mosaic_presets: [(String, f32, f32); 4] = [
                        (tb.stroke_thin.clone(), 12.0, 4.5),
                        (tb.stroke_medium.clone(), 18.0, 7.0),
                        (tb.stroke_thick.clone(), 26.0, 9.5),
                        (tb.stroke_heavy.clone(), 36.0, 12.0),
                    ];
                    let mut dot_group = div().flex().items_center().gap_0p5();
                    for (s_idx, (label, sw, dot_px)) in mosaic_presets.into_iter().enumerate() {
                        let is_active = (current_style.stroke_width - sw).abs() <= 0.6;
                        let mut d_btn = div()
                            .id(("snip-mstroke", s_idx))
                            .w(px(20.0))
                            .h(px(24.0))
                            .rounded_md()
                            .border_1()
                            .border_color(if is_active {
                                palette.control_active_border
                            } else {
                                rgba(0x00000000)
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(if is_active {
                                palette.control_active
                            } else {
                                rgba(0x00000000)
                            })
                            .hover(move |s| {
                                if is_active {
                                    s.bg(palette.control_active)
                                } else {
                                    s.bg(palette.surface_hover)
                                }
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.update_style_and_persist(cx, |st| {
                                        st.stroke_width = sw;
                                    });
                                }),
                            )
                            .child(div().w(px(dot_px)).h(px(dot_px)).rounded_full().bg(
                                if is_active {
                                    palette.control_active_text
                                } else {
                                    palette.text_primary
                                },
                            ));
                        if show_tooltips {
                            d_btn = d_btn
                                .tooltip_show_delay(TOOLTIP_DELAY)
                                .tooltip(build_tooltip(
                                    format!("{label} ({sw:.0}px)"),
                                    None,
                                    palette,
                                ));
                        }
                        dot_group = dot_group.child(d_btn);
                    }
                    style_row = style_row
                        .child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider))
                        .child(dot_group)
                        .child(make_scrubber(
                            "snip-scrub-width",
                            SnipScrubberId::StrokeWidth,
                            None,
                            None,
                            current_style.stroke_width,
                            SPEC_MOSAIC_WIDTH,
                            46.0,
                            tb.stroke_width.clone(),
                            cx,
                        ));
                }

                // Strength scrubber tailored to active effect (Blur sigma vs Pixelate block size)
                style_row =
                    style_row.child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider));
                if eff == MosaicEffect::Blur {
                    style_row = style_row.child(make_scrubber(
                        "snip-scrub-blur",
                        SnipScrubberId::BlurSigma,
                        Some(Icon::Blur),
                        None,
                        current_style.blur_sigma,
                        SPEC_BLUR_SIGMA,
                        46.0,
                        tb.blur_strength.clone(),
                        cx,
                    ));
                } else {
                    style_row = style_row.child(make_scrubber(
                        "snip-scrub-mosaic",
                        SnipScrubberId::MosaicBlock,
                        Some(Icon::Mosaic),
                        None,
                        current_style.mosaic_block_size as f32,
                        SPEC_MOSAIC_BLOCK,
                        54.0,
                        tb.mosaic_size.clone(),
                        cx,
                    ));
                }
            }

            AnnotationTool::GaussianBlur => {
                style_row = style_row
                    .child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider))
                    .child(make_scrubber(
                        "snip-scrub-blur",
                        SnipScrubberId::BlurSigma,
                        Some(Icon::Blur),
                        None,
                        current_style.blur_sigma,
                        SPEC_BLUR_SIGMA,
                        46.0,
                        tb.blur_strength.clone(),
                        cx,
                    ));
            }

            _ => {}
        }

        // 6. Universal Outer Border Width Scrubber (for all outline-capable tools)
        if has_outline {
            style_row = style_row.child(make_scrubber(
                "snip-scrub-outline",
                SnipScrubberId::OutlineWidth,
                Some(Icon::Outline),
                None,
                current_style.outline_width,
                SPEC_OUTLINE_WIDTH,
                54.0,
                tb.outline_width.clone(),
                cx,
            ));
        }

        // 7. Selected-Item Transform Controls (Rotation Angle Scrubber + Delete) whenever an item is selected
        if let Some(ref sel_item) = selected_item {
            style_row = style_row.child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider));
            if sel_item.supports_rotation() {
                let rot_tip = format!("{} · {}", tb.rotation_angle, tb.shape_selected_hint);
                style_row = style_row.child(make_scrubber(
                    "snip-scrub-rotate",
                    SnipScrubberId::RotationDeg,
                    Some(Icon::Rotate),
                    None,
                    sel_item.rotation_degrees().round(),
                    SPEC_ROTATION_DEG,
                    58.0,
                    rot_tip,
                    cx,
                ));
            }
            let mut del_btn = div()
                .id("snip-delete-selected")
                .w(px(26.0))
                .h(px(24.0))
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(palette.danger)
                .hover(move |s| s.bg(palette.danger_hover))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.delete_selected_annotation(cx);
                    }),
                )
                .child(Icon::Trash.render(14.0, palette.danger_text));
            if show_tooltips {
                del_btn = del_btn
                    .tooltip_show_delay(TOOLTIP_DELAY)
                    .tooltip(build_tooltip(
                        tb.delete_selected.clone(),
                        Some("Del"),
                        palette,
                    ));
            }
            style_row = style_row.child(del_btn);
        }

        // 8. Explicit clickable `[✓ Finish]` action pill while actively constructing a multi-vertex Polyline,
        // plus context-aware first-time-user inline guidance sized strictly within Row 1's width budget!
        if tool == AnnotationTool::Polyline && is_polyline_building {
            let mut fin_btn = div()
                .id("snip-polyline-finish")
                .h(px(22.0))
                .px_2()
                .rounded_md()
                .bg(palette.success)
                .hover(|s| s.bg(rgb(0x15803D)))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(11.0))
                .text_color(rgb(0xFFFFFF))
                .whitespace_nowrap()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.finish_active_polyline(cx);
                    }),
                )
                .child(Icon::Check.render(12.0, white))
                .child(tb.polyline_finish.clone());
            if show_tooltips {
                fin_btn = fin_btn
                    .tooltip_show_delay(TOOLTIP_DELAY)
                    .tooltip(build_tooltip(
                        tb.polyline_finish.clone(),
                        Some(tb.copy_hint_keys.as_str()),
                        palette,
                    ));
            }
            style_row = style_row
                .child(div().w(px(1.0)).h(px(16.0)).mx_0p5().bg(palette.divider))
                .child(fin_btn);
        }

        let inline_hint: Option<String> = match tool {
            AnnotationTool::Polyline => Some(if is_polyline_building {
                tb.polyline_building_hint.clone()
            } else if has_selected_item {
                tb.polyline_selected_hint.clone()
            } else {
                tb.polyline_idle_hint.clone()
            }),
            AnnotationTool::Arrow => Some(if has_selected_item {
                tb.arrow_selected_hint.clone()
            } else {
                tb.arrow_hint.clone()
            }),
            AnnotationTool::Rect if !has_selected_item => Some(tb.rect_hint.clone()),
            AnnotationTool::Ellipse if !has_selected_item => Some(tb.ellipse_hint.clone()),
            AnnotationTool::Spotlight if !has_selected_item => Some(tb.spotlight_hint.clone()),
            AnnotationTool::Mosaic
                if !has_selected_item && current_style.mosaic_shape == MosaicShape::Rect =>
            {
                Some(tb.mosaic_rect_hint.clone())
            }
            AnnotationTool::Text => {
                if is_editing_text {
                    Some(tb.text_placeholder.clone())
                } else if !has_selected_item {
                    Some(tb.text_idle_hint.clone())
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(hint_txt) = inline_hint {
            style_row = style_row.child(
                div()
                    .ml_1()
                    .px_1()
                    .text_size(px(10.5))
                    .text_color(palette.text_muted)
                    .whitespace_nowrap()
                    .child(hint_txt),
            );
        }

        style_card = style_card.child(style_row);
        wrapper = wrapper.child(style_card);
        if let Some(popover) = picker_popover {
            let (space_below, prefer_upward) = match placement.vertical {
                ToolbarVAnchor::Below {
                    space_below_bar, ..
                } => (space_below_bar, false),
                ToolbarVAnchor::Above {
                    bottom,
                    space_below_bar,
                } => {
                    let space_above_bar = (mon.height - bottom - total_h - 12.0).max(0.0);
                    (space_below_bar, space_above_bar >= 268.0)
                }
                ToolbarVAnchor::InsideBottom {
                    space_below_bar, ..
                } => (space_below_bar, true),
            };
            // ALWAYS mount the Color Picker popover out-of-flow (`.absolute()`) so opening it
            // NEVER alters `wrapper`'s height or launches `ToolbarVAnchor::Above` off the top of the screen!
            let open_downward = !prefer_upward && space_below >= 268.0;
            let mut pop_row = if open_downward {
                div().absolute().top_full().mt_1p5().w_full().flex()
            } else {
                div().absolute().bottom_full().mb_1p5().w_full().flex()
            };
            pop_row = match placement.horizontal {
                ToolbarHAnchor::LeftClamped { .. } => pop_row.justify_start(),
                ToolbarHAnchor::Centered { .. } => pop_row.justify_center(),
                ToolbarHAnchor::RightClamped { .. } => pop_row.justify_end(),
            };
            wrapper = wrapper.child(pop_row.child(popover));
        }
    } else {
        // Contextual 1-line guidance capsule when no inspector bar is open
        // (`None` = fresh selection, `Select` with no item picked yet, or `Eraser`).
        let guide_text = match active_tool {
            None => tb.idle_selection_hint.clone(),
            Some(AnnotationTool::Select) => tb.select_idle_hint.clone(),
            Some(AnnotationTool::Eraser) => tb.eraser_hint.clone(),
            _ => String::new(),
        };
        if !guide_text.is_empty() {
            wrapper = wrapper.child(
                div()
                    .id("snip-toolbar-guide")
                    .cursor(CursorStyle::Arrow)
                    .px_2p5()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(palette.toolbar_border)
                    .bg(palette.toolbar_bg)
                    .shadow_sm()
                    .text_size(px(10.5))
                    .text_color(palette.text_muted)
                    .whitespace_nowrap()
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_toolbar_row_hover(2, *hovered, cx);
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                    .child(guide_text),
            );
        }
    }

    Some(wrapper.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_tools_stay_together_in_shortcut_order() {
        use pinpaste_core::{config::Locale, i18n::Strings};
        let strings = Strings::for_locale(&Locale::en_us());
        let tools = primary_tools(&strings.toolbar).map(|(tool, _, _, key)| (tool, key));
        assert_eq!(
            &tools[1..9],
            &[
                (AnnotationTool::Rect, "1"),
                (AnnotationTool::Ellipse, "2"),
                (AnnotationTool::Arrow, "3"),
                (AnnotationTool::Polyline, "4"),
                (AnnotationTool::Brush, "5"),
                (AnnotationTool::Highlighter, "6"),
                (AnnotationTool::Mosaic, "7"),
                (AnnotationTool::Text, "8"),
            ]
        );
    }

    #[test]
    fn centers_toolbar_on_selection_when_room_exists_and_clamps_near_edges() {
        let mon = LogicalRect::new(0.0, 0.0, 1920.0, 1080.0);

        // 1. Narrow selection in middle of screen (478x255): centers symmetrically on selection!
        let mid_sel = LogicalRect::new(721.0, 360.0, 478.0, 255.0);
        let p_mid = compute_toolbar_placement(mon, mid_sel, 626.0, 38.0);
        match p_mid.horizontal {
            ToolbarHAnchor::Centered { left, width } => {
                let center = left + width * 0.5;
                assert!(
                    (center - 960.0).abs() < 0.01,
                    "expected center 960, got {center}"
                );
                assert!(left >= 8.0 && left + width <= 1912.0);
            }
            other => panic!("expected Centered, got {other:?}"),
        }
        assert!(
            matches!(p_mid.vertical, ToolbarVAnchor::Below { top, .. } if (top - 623.0).abs() < 0.01)
        );

        // 2. Left-edge selection squeezes gently against left margin (8px).
        let left_sel = LogicalRect::new(10.0, 200.0, 180.0, 160.0);
        let p_left = compute_toolbar_placement(mon, left_sel, 626.0, 38.0);
        assert_eq!(p_left.horizontal, ToolbarHAnchor::LeftClamped { left: 8.0 });

        // 3. Right-edge selection squeezes gently against right margin (8px).
        let right_sel = LogicalRect::new(1720.0, 200.0, 180.0, 160.0);
        let p_right = compute_toolbar_placement(mon, right_sel, 626.0, 38.0);
        assert_eq!(
            p_right.horizontal,
            ToolbarHAnchor::RightClamped { right: 8.0 }
        );

        // 4. Bottom-edge selection flips cleanly ABOVE the selection via bottom-anchoring.
        let bot_sel = LogicalRect::new(660.0, 760.0, 600.0, 320.0);
        let p_bot = compute_toolbar_placement(mon, bot_sel, 768.0, 112.0);
        assert!(matches!(p_bot.horizontal, ToolbarHAnchor::Centered { .. }));
        assert!(
            matches!(p_bot.vertical, ToolbarVAnchor::Above { bottom, .. } if (bottom - 328.0).abs() < 0.01)
        );

        // 5. Fullscreen selection (Cmd+A): horizontally centered + floating 16px inside bottom edge!
        let p_full = compute_toolbar_placement(mon, mon, 768.0, 112.0);
        match p_full.horizontal {
            ToolbarHAnchor::Centered { left, width } => {
                let center = left + width * 0.5;
                assert!((center - 960.0).abs() < 0.01);
            }
            other => panic!("expected Centered on fullscreen, got {other:?}"),
        }
        assert!(matches!(
            p_full.vertical,
            ToolbarVAnchor::InsideBottom {
                bottom,
                space_below_bar
            } if (bottom - 16.0).abs() < 0.01 && space_below_bar < 268.0
        ));
    }
}
