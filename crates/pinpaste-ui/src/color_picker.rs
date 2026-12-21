use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, Bounds, Context, CursorStyle, InteractiveElement, IntoElement, Modifiers,
    MouseButton, MouseDownEvent, ObjectFit, ParentElement, Pixels, Point, RenderImage,
    StatefulInteractiveElement, Styled, StyledImage, Window, canvas, div, img, px, rgb, rgba,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::snip::BgraFrame;

use crate::gpui_compat;
use crate::icons::{Icon, build_tooltip};
use crate::line_input::{LineInputState, LineKeyAction, render_line_input_spans};
use crate::snip::SnipOverlayView;
use crate::theme::ThemePalette;

const SV_WIDTH: f32 = 184.0;
const SV_HEIGHT: f32 = 112.0;
const HUE_WIDTH: f32 = 184.0;
const HUE_HEIGHT: f32 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorPickerDrag {
    SvSquare,
    HueBar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HexKeyOutcome {
    Ignored,
    Editing,
    LiveUpdate(Rgba8),
    Committed(Rgba8),
    Cancelled(Rgba8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HexCommit {
    Unchanged,
    Committed(Rgba8),
    Reverted(Rgba8),
}

type BoundsCell = Rc<Cell<Option<(f32, f32, f32, f32)>>>;

/// Interactive HSV Color Wheel / Spectrum Picker state owned by `SnipOverlayView`.
pub struct ColorPickerState {
    pub open: bool,
    pub hue: f32,
    pub sat: f32,
    pub val: f32,
    dragging: Option<ColorPickerDrag>,
    sv_bounds: BoundsCell,
    hue_bounds: BoundsCell,
    hex_editing: bool,
    hex_input: LineInputState,
    hex_original: Rgba8,
    sv_cached_hue: Option<i32>,
    sv_image: Option<Arc<RenderImage>>,
    hue_image: Option<Arc<RenderImage>>,
    wheel_icon: Option<Arc<RenderImage>>,
}

impl Default for ColorPickerState {
    fn default() -> Self {
        Self {
            open: false,
            hue: 0.0,
            sat: 0.72,
            val: 0.94,
            dragging: None,
            sv_bounds: Rc::new(Cell::new(None)),
            hue_bounds: Rc::new(Cell::new(None)),
            hex_editing: false,
            hex_input: LineInputState::default(),
            hex_original: Rgba8::rgb(239, 68, 68),
            sv_cached_hue: None,
            sv_image: None,
            hue_image: None,
            wheel_icon: None,
        }
    }
}

impl ColorPickerState {
    pub fn is_dragging(&self) -> bool {
        self.dragging.is_some()
    }

    pub fn is_hex_typing(&self) -> bool {
        self.open && self.hex_editing
    }

    pub fn hex_allows_ime(&self) -> bool {
        self.hex_input.allows_ime()
    }

    pub fn current_color(&self) -> Rgba8 {
        Rgba8::from_hsv(self.hue, self.sat, self.val)
    }

    pub fn toggle(&mut self, current: Rgba8) {
        if self.open {
            self.close();
        } else {
            self.open_with(current);
        }
    }

    pub fn open_with(&mut self, current: Rgba8) {
        self.open = true;
        self.dragging = None;
        self.hex_editing = false;
        self.set_from_color(current);
    }

    pub fn close(&mut self) {
        self.open = false;
        self.dragging = None;
        self.hex_editing = false;
        self.hex_input.clear();
    }

    pub fn sync_external_color(&mut self, color: Rgba8) {
        if !self.is_dragging() && !self.hex_editing {
            self.set_from_color(color);
        }
    }

    fn set_from_color(&mut self, color: Rgba8) {
        let (h, s, v) = color.to_hsv();
        // Preserve previous hue when syncing pure gray/white/black so the SV spectrum doesn't jump to red.
        if s > 0.01 && v > 0.01 {
            self.hue = h;
        }
        self.sat = s;
        self.val = v;
    }

    pub fn begin_sv_drag(&mut self, pos: Point<Pixels>) -> Option<Rgba8> {
        self.hex_editing = false;
        self.dragging = Some(ColorPickerDrag::SvSquare);
        self.sample_sv(f32::from(pos.x), f32::from(pos.y))
    }

    pub fn begin_hue_drag(&mut self, pos: Point<Pixels>) -> Option<Rgba8> {
        self.hex_editing = false;
        self.dragging = Some(ColorPickerDrag::HueBar);
        self.sample_hue(f32::from(pos.x))
    }

    pub fn update_drag(&mut self, pos: Point<Pixels>) -> Option<Rgba8> {
        match self.dragging {
            Some(ColorPickerDrag::SvSquare) => self.sample_sv(f32::from(pos.x), f32::from(pos.y)),
            Some(ColorPickerDrag::HueBar) => self.sample_hue(f32::from(pos.x)),
            None => None,
        }
    }

    pub fn finish_drag(&mut self) -> Option<Rgba8> {
        self.dragging.take().map(|_| self.current_color())
    }

    fn sample_sv(&mut self, px_x: f32, px_y: f32) -> Option<Rgba8> {
        let (bx, by, bw, bh) = self.sv_bounds.get()?;
        if bw < 1.0 || bh < 1.0 {
            return None;
        }
        self.sat = ((px_x - bx) / bw).clamp(0.0, 1.0);
        self.val = (1.0 - (px_y - by) / bh).clamp(0.0, 1.0);
        Some(self.current_color())
    }

    fn sample_hue(&mut self, px_x: f32) -> Option<Rgba8> {
        let (bx, _, bw, _) = self.hue_bounds.get()?;
        if bw < 1.0 {
            return None;
        }
        self.hue = (((px_x - bx) / bw).clamp(0.0, 1.0) * 359.5).clamp(0.0, 359.5);
        Some(self.current_color())
    }

    pub fn begin_hex_typing(&mut self) {
        let cur = self.current_color();
        self.hex_original = cur;
        self.hex_input =
            LineInputState::new_ascii(format!("{:02X}{:02X}{:02X}", cur.r, cur.g, cur.b), true);
        self.hex_editing = true;
        self.dragging = None;
    }

    pub fn commit_hex_typing(&mut self) -> HexCommit {
        if !self.hex_editing {
            return HexCommit::Unchanged;
        }
        self.hex_editing = false;
        let parsed = parse_hex_input(&self.hex_input.text);
        self.hex_input.clear();
        if let Some(c) = parsed {
            self.set_from_color(c);
            HexCommit::Committed(c)
        } else {
            let orig = self.hex_original;
            self.set_from_color(orig);
            HexCommit::Reverted(orig)
        }
    }

    pub fn handle_hex_key(
        &mut self,
        key: &str,
        key_char: Option<&str>,
        mods: Modifiers,
        read_clipboard: impl FnOnce() -> Option<String>,
        write_clipboard: impl FnOnce(&str),
    ) -> HexKeyOutcome {
        if !self.hex_editing {
            return HexKeyOutcome::Ignored;
        }
        match key.to_ascii_lowercase().as_str() {
            "escape" => {
                self.hex_editing = false;
                self.hex_input.clear();
                let orig = self.hex_original;
                self.set_from_color(orig);
                return HexKeyOutcome::Cancelled(orig);
            }
            "enter" => {
                self.hex_editing = false;
                let parsed = parse_hex_input(&self.hex_input.text);
                self.hex_input.clear();
                return if let Some(c) = parsed {
                    self.set_from_color(c);
                    HexKeyOutcome::Committed(c)
                } else {
                    let orig = self.hex_original;
                    self.set_from_color(orig);
                    HexKeyOutcome::Cancelled(orig)
                };
            }
            _ => {}
        }

        let action = self
            .hex_input
            .handle_key_parts(key, key_char, mods, "#", 6, |ch| {
                ch.is_ascii_hexdigit().then(|| ch.to_ascii_uppercase())
            });
        match action {
            LineKeyAction::Copy(txt) => {
                write_clipboard(&txt);
                HexKeyOutcome::Editing
            }
            LineKeyAction::Cut(txt) => {
                write_clipboard(&txt);
                if let Some(c) = parse_hex_input(&self.hex_input.text) {
                    self.set_from_color(c);
                    HexKeyOutcome::LiveUpdate(c)
                } else {
                    HexKeyOutcome::Editing
                }
            }
            LineKeyAction::RequestPaste => {
                let Some(raw) = read_clipboard() else {
                    return HexKeyOutcome::Editing;
                };
                let trimmed = raw.trim();
                // Full color literal paste (e.g. `#3B82F6`, `#F0A`, `#3B82F6FF`, `rgb(59, 130, 246)`,
                // `hsl(217, 91%, 60%)`) always replaces the 6-digit HEX field cleanly regardless of
                // current cursor/selection position so `'b'` in `rgb(...)` is never spliced as hex!
                if let Some(parsed) = Rgba8::parse_str(trimmed) {
                    self.hex_input.set_text(
                        format!("{:02X}{:02X}{:02X}", parsed.r, parsed.g, parsed.b),
                        false,
                    );
                    self.set_from_color(parsed);
                    return HexKeyOutcome::LiveUpdate(parsed);
                }
                let stripped = trimmed
                    .strip_prefix('#')
                    .or_else(|| trimmed.strip_prefix("0x"))
                    .or_else(|| trimmed.strip_prefix("0X"))
                    .unwrap_or(trimmed);
                let hex_only: String = stripped
                    .chars()
                    .filter(|c| c.is_ascii_hexdigit())
                    .map(|c| c.to_ascii_uppercase())
                    .collect();
                if hex_only.is_empty() {
                    return HexKeyOutcome::Editing;
                }
                if hex_only.len() == 6 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
                    self.hex_input.set_text(hex_only, false);
                } else {
                    self.hex_input.insert_str(&hex_only, 6);
                }
                if let Some(c) = parse_hex_input(&self.hex_input.text) {
                    self.set_from_color(c);
                    HexKeyOutcome::LiveUpdate(c)
                } else {
                    HexKeyOutcome::Editing
                }
            }
            LineKeyAction::Edited => {
                if let Some(c) = parse_hex_input(&self.hex_input.text) {
                    self.set_from_color(c);
                    HexKeyOutcome::LiveUpdate(c)
                } else {
                    HexKeyOutcome::Editing
                }
            }
            LineKeyAction::CursorMoved | LineKeyAction::Consumed => HexKeyOutcome::Editing,
            LineKeyAction::Unhandled => HexKeyOutcome::Ignored,
        }
    }

    /// Return the cached conic rainbow wheel icon for the toolbar trigger button.
    pub fn ensure_wheel_icon(&mut self) -> Option<Arc<RenderImage>> {
        if self.wheel_icon.is_none() {
            let frame = generate_rainbow_wheel_icon(36);
            self.wheel_icon = gpui_compat::bgra_frame_to_render_image(&frame);
        }
        self.wheel_icon.clone()
    }

    fn ensure_sv_image(&mut self, window: &mut Window) -> Option<Arc<RenderImage>> {
        let hue_key = (self.hue * 2.0).round() as i32;
        if self.sv_cached_hue != Some(hue_key) || self.sv_image.is_none() {
            let frame = generate_sv_gradient(128, 84, self.hue);
            if let Some(new_img) = gpui_compat::bgra_frame_to_render_image(&frame) {
                if let Some(old) = self.sv_image.replace(new_img) {
                    let _ = window.drop_image(old);
                }
                self.sv_cached_hue = Some(hue_key);
            }
        }
        self.sv_image.clone()
    }

    fn ensure_hue_image(&mut self) -> Option<Arc<RenderImage>> {
        if self.hue_image.is_none() {
            let frame = generate_hue_bar(184, 12);
            self.hue_image = gpui_compat::bgra_frame_to_render_image(&frame);
        }
        self.hue_image.clone()
    }

    /// Render the floating interactive studio HSV Color Picker popover.
    #[allow(clippy::too_many_arguments)]
    pub fn render_popover(
        &mut self,
        title: String,
        recent_label: String,
        hex_hint: String,
        saved_colors: &[Rgba8],
        active_color: Rgba8,
        palette: ThemePalette,
        window: &mut Window,
        cx: &Context<SnipOverlayView>,
    ) -> AnyElement {
        let sv_img = self.ensure_sv_image(window);
        let hue_img = self.ensure_hue_image();
        let preview = self.current_color();
        let preview_hex =
            ((preview.r as u32) << 16) | ((preview.g as u32) << 8) | (preview.b as u32);
        let hex_display: AnyElement = if self.hex_editing {
            render_line_input_spans(&self.hex_input, Some("#"), palette)
        } else {
            div()
                .text_color(palette.text_primary)
                .child(format!("#{preview_hex:06X}"))
                .into_any_element()
        };

        let sv_x = (self.sat * SV_WIDTH).clamp(0.0, SV_WIDTH);
        let sv_y = ((1.0 - self.val) * SV_HEIGHT).clamp(0.0, SV_HEIGHT);
        let hue_x = ((self.hue / 360.0) * HUE_WIDTH).clamp(0.0, HUE_WIDTH);

        let sv_bounds_cell = Rc::clone(&self.sv_bounds);
        let hue_bounds_cell = Rc::clone(&self.hue_bounds);

        let mut card = div()
            .id("snip-color-picker-popover")
            .w(px(208.0))
            .p_2p5()
            .rounded_lg()
            .border_1()
            .border_color(palette.toolbar_border)
            .bg(palette.toolbar_bg)
            .shadow_lg()
            .cursor(CursorStyle::Arrow)
            .flex()
            .flex_col()
            .gap_2()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event, _, cx| {
                    this.finish_all_pointer_drags(event, cx);
                    cx.stop_propagation();
                }),
            );

        // Header: title + close button
        card = card.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_secondary)
                        .child(title),
                )
                .child(
                    div()
                        .id("snip-cp-close")
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded_sm()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(palette.surface_hover))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_color_picker(cx);
                            }),
                        )
                        .child(Icon::Cancel.render(12.0, palette.text_muted)),
                ),
        );

        // 2D Saturation x Value gradient box
        let mut sv_box = div()
            .id("snip-cp-sv")
            .relative()
            .w(px(SV_WIDTH))
            .h(px(SV_HEIGHT))
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(palette.panel_border)
            .cursor_crosshair()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.begin_color_picker_sv(ev.position, window, cx);
                }),
            );
        if let Some(image) = sv_img {
            sv_box = sv_box.child(
                img(image)
                    .object_fit(ObjectFit::Fill)
                    .absolute()
                    .inset_0()
                    .size_full(),
            );
        }
        sv_box = sv_box
            .child(
                canvas(
                    move |bounds: Bounds<Pixels>, _, _| {
                        sv_bounds_cell.set(Some((
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                        )));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            // Dual-contrast circular reticle at (sv_x, sv_y)
            .child(
                div()
                    .absolute()
                    .left(px(sv_x - 6.0))
                    .top(px(sv_y - 6.0))
                    .w(px(12.0))
                    .h(px(12.0))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(0xFFFFFF))
                    .bg(rgb(preview_hex))
                    .shadow_sm()
                    .child(
                        div()
                            .absolute()
                            .inset(px(-2.0))
                            .rounded_full()
                            .border_1()
                            .border_color(rgba(0x00000099)),
                    ),
            );
        card = card.child(sv_box);

        // 1D Rainbow Hue slider bar
        let hue_pure = Rgba8::from_hsv(self.hue, 1.0, 1.0);
        let hue_pure_hex =
            ((hue_pure.r as u32) << 16) | ((hue_pure.g as u32) << 8) | (hue_pure.b as u32);
        let mut hue_bar = div()
            .id("snip-cp-hue")
            .relative()
            .w(px(HUE_WIDTH))
            .h(px(HUE_HEIGHT))
            .rounded_full()
            .border_1()
            .border_color(palette.panel_border)
            .cursor_ew_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.begin_color_picker_hue(ev.position, window, cx);
                }),
            );
        if let Some(image) = hue_img {
            hue_bar = hue_bar.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .overflow_hidden()
                    .child(img(image).object_fit(ObjectFit::Fill).size_full()),
            );
        }
        hue_bar = hue_bar
            .child(
                canvas(
                    move |bounds: Bounds<Pixels>, _, _| {
                        hue_bounds_cell.set(Some((
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                        )));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px((hue_x - 7.0).clamp(-2.0, HUE_WIDTH - 12.0)))
                    .top(px(-1.0))
                    .w(px(14.0))
                    .h(px(14.0))
                    .rounded_full()
                    .bg(rgb(hue_pure_hex))
                    .border_2()
                    .border_color(rgb(0xFFFFFF))
                    .shadow_sm()
                    .child(
                        div()
                            .absolute()
                            .inset(px(-2.0))
                            .rounded_full()
                            .border_1()
                            .border_color(rgba(0x00000080)),
                    ),
            );
        card = card.child(hue_bar);

        // Live preview dot + editable HEX input pill + RGB readout
        let is_hex_editing = self.hex_editing;
        card = card.child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .w(px(22.0))
                        .h(px(22.0))
                        .rounded_md()
                        .bg(rgb(preview_hex))
                        .border_1()
                        .border_color(palette.panel_border),
                )
                .child(
                    div()
                        .id("snip-cp-hex")
                        .flex_1()
                        .h(px(22.0))
                        .px_2()
                        .rounded_md()
                        .bg(palette.track_bg)
                        .border_1()
                        .border_color(if is_hex_editing {
                            palette.accent
                        } else {
                            palette.divider
                        })
                        .flex()
                        .items_center()
                        .cursor_text()
                        .text_size(px(11.0))
                        .text_color(palette.text_primary)
                        .tooltip_show_delay(Duration::from_millis(220))
                        .tooltip(build_tooltip(hex_hint, None, palette))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.begin_color_picker_hex(window, cx);
                            }),
                        )
                        .child(hex_display),
                )
                .child(
                    div()
                        .text_size(px(9.5))
                        .text_color(palette.text_muted)
                        .whitespace_nowrap()
                        .child(format!("{},{},{}", preview.r, preview.g, preview.b)),
                ),
        );

        // Per-tool remembered custom color swatches (MRU, up to 8)
        if !saved_colors.is_empty() {
            let mut recent_row = div().flex().items_center().gap_1();
            for (idx, &c) in saved_colors.iter().take(8).enumerate() {
                let hex = ((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32);
                let is_sel = active_color == c;
                recent_row = recent_row.child(
                    div()
                        .id(("snip-cp-saved", idx))
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded_full()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_2()
                        .border_color(if is_sel {
                            palette.accent
                        } else {
                            rgba(0x00000000)
                        })
                        .bg(if is_sel {
                            palette.toolbar_bg
                        } else {
                            rgba(0x00000000)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.pick_saved_custom_color(c, cx);
                            }),
                        )
                        .child(
                            div()
                                .w(px(if is_sel { 11.0 } else { 14.0 }))
                                .h(px(if is_sel { 11.0 } else { 14.0 }))
                                .rounded_full()
                                .bg(rgb(hex))
                                .border_1()
                                .border_color(palette.panel_border),
                        ),
                );
            }
            card = card.child(
                div()
                    .pt_1()
                    .border_t_1()
                    .border_color(palette.divider)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(palette.text_muted)
                            .child(recent_label),
                    )
                    .child(recent_row),
            );
        }

        card.into_any_element()
    }
}

fn parse_hex_input(raw: &str) -> Option<Rgba8> {
    let trimmed = raw.trim().trim_start_matches('#');
    if trimmed.len() == 3 || trimmed.len() == 6 {
        Rgba8::parse_str(&format!("#{trimmed}"))
    } else {
        None
    }
}

fn generate_sv_gradient(width: u32, height: u32, hue: f32) -> BgraFrame {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let wm = (width.saturating_sub(1)).max(1) as f32;
    let hm = (height.saturating_sub(1)).max(1) as f32;
    for y in 0..height {
        let v = 1.0 - (y as f32 / hm);
        let row = (y * width * 4) as usize;
        for x in 0..width {
            let s = x as f32 / wm;
            let c = Rgba8::from_hsv(hue, s, v);
            let off = row + (x * 4) as usize;
            pixels[off] = c.b;
            pixels[off + 1] = c.g;
            pixels[off + 2] = c.r;
            pixels[off + 3] = 255;
        }
    }
    BgraFrame {
        width,
        height,
        stride: width * 4,
        pixels: pixels.into(),
    }
}

fn generate_hue_bar(width: u32, height: u32) -> BgraFrame {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let wm = (width.saturating_sub(1)).max(1) as f32;
    for x in 0..width {
        let h = (x as f32 / wm) * 359.5;
        let c = Rgba8::from_hsv(h, 1.0, 1.0);
        for y in 0..height {
            let off = ((y * width + x) * 4) as usize;
            pixels[off] = c.b;
            pixels[off + 1] = c.g;
            pixels[off + 2] = c.r;
            pixels[off + 3] = 255;
        }
    }
    BgraFrame {
        width,
        height,
        stride: width * 4,
        pixels: pixels.into(),
    }
}

/// Generate a crisp anti-aliased conic rainbow color-wheel badge (transparent outside outer ring).
fn generate_rainbow_wheel_icon(size: u32) -> BgraFrame {
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let half = size as f32 * 0.5;
    let outer_r = half - 1.0;
    let inner_r = outer_r * 0.52;
    for y in 0..size {
        let dy = y as f32 + 0.5 - half;
        for x in 0..size {
            let dx = x as f32 + 0.5 - half;
            let dist = dx.hypot(dy);
            let outer_cov = (outer_r - dist + 0.75).clamp(0.0, 1.0);
            let inner_cov = (dist - inner_r + 0.75).clamp(0.0, 1.0);
            let alpha = (outer_cov * inner_cov * 255.0).round() as u8;
            if alpha == 0 {
                continue;
            }
            let angle = dy.atan2(dx).to_degrees().rem_euclid(360.0);
            let c = Rgba8::from_hsv(angle, 0.92, 0.98);
            let off = ((y * size + x) * 4) as usize;
            pixels[off] = c.b;
            pixels[off + 1] = c.g;
            pixels[off + 2] = c.r;
            pixels[off + 3] = alpha;
        }
    }
    BgraFrame {
        width: size,
        height: size,
        stride: size * 4,
        pixels: pixels.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_typing_parses_and_cancels_cleanly() {
        let mut cp = ColorPickerState::default();
        let mut clip = String::new();
        let none = Modifiers::none();
        #[cfg(target_os = "macos")]
        let cmd = Modifiers {
            platform: true,
            ..Modifiers::none()
        };
        #[cfg(not(target_os = "macos"))]
        let cmd = Modifiers {
            control: true,
            ..Modifiers::none()
        };

        cp.open_with(Rgba8::rgb(239, 68, 68));
        cp.begin_hex_typing();
        assert!(cp.is_hex_typing());
        // Initial click pre-selects all 6 hex digits so Cmd/Ctrl+C copies `#EF4444` cleanly
        // without leaking `'C'` into the buffer.
        cp.handle_hex_key("c", Some("c"), cmd, || None, |t| clip = t.to_string());
        assert_eq!(clip, "#EF4444");
        assert_eq!(cp.hex_input.text, "EF4444");

        // Typing replaces pre-selected text cleanly
        for ch in ['1', '0', 'B', '9', '8', '1'] {
            let s = ch.to_string();
            cp.handle_hex_key(&s, Some(&s), none, || None, |_| {});
        }
        assert_eq!(
            cp.handle_hex_key("enter", None, none, || None, |_| {}),
            HexKeyOutcome::Committed(Rgba8::rgb(0x10, 0xB9, 0x81))
        );
        assert_eq!(cp.current_color(), Rgba8::rgb(0x10, 0xB9, 0x81));

        // Cmd/Ctrl+A + Cmd/Ctrl+V pastes `#3B82F6` or `rgb(59, 130, 246)` immediately
        cp.begin_hex_typing();
        cp.handle_hex_key("a", Some("a"), cmd, || None, |_| {});
        assert_eq!(cp.hex_input.text, "10B981");
        assert_eq!(
            cp.handle_hex_key(
                "v",
                Some("v"),
                cmd,
                || Some("rgb(59, 130, 246)".into()),
                |_| {},
            ),
            HexKeyOutcome::LiveUpdate(Rgba8::rgb(59, 130, 246))
        );
        assert_eq!(cp.hex_input.text, "3B82F6");

        // Left arrow + Backspace + '0' edits individual digits in-place
        cp.handle_hex_key("left", None, none, || None, |_| {});
        cp.handle_hex_key("backspace", None, none, || None, |_| {});
        cp.handle_hex_key("0", Some("0"), none, || None, |_| {});
        assert_eq!(cp.hex_input.text, "3B8206");

        // Escape cancels and restores original color
        assert_eq!(
            cp.handle_hex_key("escape", None, none, || None, |_| {}),
            HexKeyOutcome::Cancelled(Rgba8::rgb(0x10, 0xB9, 0x81))
        );

        // Pasting `rgb(...)` or `hsl(...)` even when cursor is at the end (NOT all-selected!)
        // replaces the 6-digit hex cleanly instead of splicing `'b'` as a hex digit!
        cp.begin_hex_typing();
        cp.handle_hex_key("right", None, none, || None, |_| {});
        assert!(!cp.hex_input.is_all_selected());
        assert_eq!(
            cp.handle_hex_key(
                "v",
                Some("v"),
                cmd,
                || Some("rgb(59, 130, 246)".into()),
                |_| {},
            ),
            HexKeyOutcome::LiveUpdate(Rgba8::rgb(59, 130, 246))
        );
        assert_eq!(cp.hex_input.text, "3B82F6");
        assert_eq!(
            cp.handle_hex_key(
                "v",
                Some("v"),
                cmd,
                || Some("hsl(0, 100%, 50%)".into()),
                |_| {},
            ),
            HexKeyOutcome::LiveUpdate(Rgba8::rgb(255, 0, 0))
        );
        assert_eq!(cp.hex_input.text, "FF0000");

        // Blurring (`commit_hex_typing`) after typing 3 digits ("0F0" -> live green) then 1 extra
        // invalid 4th digit ("0F01") reverts back to `hex_original` cleanly!
        cp.open_with(Rgba8::rgb(239, 68, 68));
        cp.begin_hex_typing();
        for ch in ['0', 'F', '0', '1'] {
            let s = ch.to_string();
            cp.handle_hex_key(&s, Some(&s), none, || None, |_| {});
        }
        assert_eq!(
            cp.commit_hex_typing(),
            HexCommit::Reverted(Rgba8::rgb(239, 68, 68))
        );
        assert_eq!(cp.current_color(), Rgba8::rgb(239, 68, 68));
    }
}
