use std::time::Duration;

use gpui::{
    CursorStyle, ElementId, InteractiveElement, ParentElement, ScrollDelta, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::icons::{Icon, build_tooltip};
use crate::theme::ThemePalette;

/// Normalize GPUI scroll deltas into a signed vertical tick direction (positive = scroll up / increase).
pub fn scroll_delta_y(delta: ScrollDelta) -> f32 {
    match delta {
        ScrollDelta::Lines(p) => p.y,
        ScrollDelta::Pixels(p) => {
            let y = f32::from(p.y);
            if y.abs() < 0.8 { 0.0 } else { y }
        }
    }
}

/// Specification for a Photoshop/Figma-style scrubbable numeric input pill.
#[derive(Debug, Clone, Copy)]
pub struct ScrubberSpec {
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub px_per_step: f32,
    pub unit: &'static str,
    pub wrap: bool,
}

impl ScrubberSpec {
    pub const fn new(min: f32, max: f32, step: f32, px_per_step: f32, unit: &'static str) -> Self {
        Self {
            min,
            max,
            step,
            px_per_step,
            unit,
            wrap: false,
        }
    }

    /// Enable circular wrap-around within `[min, max]` (e.g., signed `-180°..=180°` rotation).
    pub const fn with_wrap(mut self) -> Self {
        self.wrap = true;
        self
    }

    pub fn clamp_snap(&self, value: f32) -> f32 {
        let snapped = (value / self.step).round() * self.step;
        if self.wrap {
            let span = self.max - self.min;
            if span > 0.0 {
                if (snapped - self.min).abs() < 1e-4 {
                    return if self.min.abs() < 1e-4 { 0.0 } else { self.min };
                }
                let mut wrapped = (snapped - self.min).rem_euclid(span) + self.min;
                if (wrapped - self.min).abs() < 1e-4 {
                    wrapped = self.max;
                }
                return if wrapped.abs() < 1e-4 { 0.0 } else { wrapped };
            }
        }
        let clamped = snapped.clamp(self.min, self.max);
        if clamped.abs() < 1e-4 { 0.0 } else { clamped }
    }

    pub fn format_display(&self, value: f32) -> String {
        let clamped = self.clamp_snap(value);
        if self.step >= 1.0 || (clamped - clamped.round()).abs() < 0.05 {
            format!("{}{}", clamped.round() as i32, self.unit)
        } else {
            format!("{clamped:.1}{}", self.unit)
        }
    }

    pub fn format_edit(&self, value: f32) -> String {
        let clamped = self.clamp_snap(value);
        if self.step >= 1.0 || (clamped - clamped.round()).abs() < 0.05 {
            format!("{}", clamped.round() as i32)
        } else {
            format!("{clamped:.1}")
        }
    }
}

#[derive(Debug, Clone)]
struct ScrubDrag<K: Copy + Eq> {
    id: K,
    start_x: f32,
    start_y: f32,
    start_value: f32,
    spec: ScrubberSpec,
    moved: bool,
}

#[derive(Debug, Clone)]
struct ScrubEdit<K: Copy + Eq> {
    id: K,
    buffer: String,
    original_value: f32,
    spec: ScrubberSpec,
    replace_on_first_digit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScrubPointerEnd<K: Copy + Eq> {
    None,
    EnteredTyping(K),
    FinishedDrag(K),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScrubKeyOutcome<K: Copy + Eq> {
    Ignored,
    Editing,
    LiveUpdate(K, f32),
    Committed(K, f32),
    Cancelled(K, f32),
}

/// Reusable state controller for Photoshop-style scrubbable numeric controls:
/// 1. Drag up/down (or left/right) on the pill to scrub continuously (`Shift` = 5× coarse).
/// 2. Scroll mouse wheel over the pill to step by ±1 increment (`Shift` = 5×).
/// 3. Click (without dragging) to type exact digits, `↑`/`↓` nudge, `Enter` commit, `Esc` cancel.
#[derive(Debug, Clone)]
pub struct ScrubberState<K: Copy + Eq> {
    dragging: Option<ScrubDrag<K>>,
    typing: Option<ScrubEdit<K>>,
}

impl<K: Copy + Eq> Default for ScrubberState<K> {
    fn default() -> Self {
        Self {
            dragging: None,
            typing: None,
        }
    }
}

impl<K: Copy + Eq> ScrubberState<K> {
    pub fn is_dragging(&self) -> bool {
        self.dragging.is_some()
    }

    pub fn is_typing(&self) -> bool {
        self.typing.is_some()
    }

    pub fn active_drag_id(&self) -> Option<K> {
        self.dragging.as_ref().map(|d| d.id)
    }

    pub fn active_typing_id(&self) -> Option<K> {
        self.typing.as_ref().map(|t| t.id)
    }

    pub fn typing_buffer(&self, id: K) -> Option<&str> {
        self.typing
            .as_ref()
            .filter(|t| t.id == id)
            .map(|t| t.buffer.as_str())
    }

    pub fn cancel_all(&mut self) {
        self.dragging = None;
        self.typing = None;
    }

    /// Commit any active typed number when clicking elsewhere or changing tabs/tools.
    pub fn commit_typing(&mut self) -> Option<(K, f32)> {
        let edit = self.typing.take()?;
        let parsed = edit
            .buffer
            .trim()
            .parse::<f32>()
            .ok()
            .unwrap_or(edit.original_value);
        Some((edit.id, edit.spec.clamp_snap(parsed)))
    }

    /// Start pointer tracking on a scrubber pill. If another scrubber was being typed, commits it first.
    pub fn begin_pointer(
        &mut self,
        id: K,
        pos_x: f32,
        pos_y: f32,
        current_value: f32,
        spec: ScrubberSpec,
    ) -> Option<(K, f32)> {
        let committed_other = if self.typing.as_ref().is_some_and(|t| t.id != id) {
            self.commit_typing()
        } else {
            None
        };
        self.dragging = Some(ScrubDrag {
            id,
            start_x: pos_x,
            start_y: pos_y,
            start_value: spec.clamp_snap(current_value),
            spec,
            moved: false,
        });
        committed_other
    }

    /// Update an active drag scrub using dominant vertical (`-dy`: up = +) or horizontal (`dx`: right = +) delta.
    pub fn update_pointer(&mut self, pos_x: f32, pos_y: f32, shift: bool) -> Option<(K, f32)> {
        let drag = self.dragging.as_mut()?;
        let dx = pos_x - drag.start_x;
        let dy = pos_y - drag.start_y;
        if !drag.moved && dx.hypot(dy) >= 3.0 {
            drag.moved = true;
            // Moving past drag threshold exits typing mode seamlessly.
            self.typing = None;
        }
        if !drag.moved {
            return None;
        }
        let delta_px = if dx.abs() > dy.abs() { dx } else { -dy };
        let mult = if shift { 5.0 } else { 1.0 };
        let steps = (delta_px / drag.spec.px_per_step.max(1.0)).round() * mult;
        let next = drag
            .spec
            .clamp_snap(drag.start_value + steps * drag.spec.step);
        Some((drag.id, next))
    }

    /// Complete pointer interaction: drags finish cleanly, clicks enter exact numeric typing mode.
    pub fn finish_pointer(&mut self) -> ScrubPointerEnd<K> {
        let Some(drag) = self.dragging.take() else {
            return ScrubPointerEnd::None;
        };
        if drag.moved {
            ScrubPointerEnd::FinishedDrag(drag.id)
        } else {
            self.typing = Some(ScrubEdit {
                id: drag.id,
                buffer: drag.spec.format_edit(drag.start_value),
                original_value: drag.start_value,
                spec: drag.spec,
                replace_on_first_digit: true,
            });
            ScrubPointerEnd::EnteredTyping(drag.id)
        }
    }

    /// Apply a mouse-wheel step directly on a scrubber pill.
    pub fn apply_scroll(
        &mut self,
        current_value: f32,
        delta_y: f32,
        shift: bool,
        spec: ScrubberSpec,
    ) -> Option<f32> {
        let dir = if delta_y > 0.0 {
            1.0
        } else if delta_y < 0.0 {
            -1.0
        } else {
            return None;
        };
        let mult = if shift { 5.0 } else { 1.0 };
        let next = spec.clamp_snap(current_value + dir * spec.step * mult);
        if let Some(ref mut edit) = self.typing {
            edit.buffer = edit.spec.format_edit(next);
            edit.replace_on_first_digit = true;
        }
        Some(next)
    }

    /// Handle keyboard events while typing into a scrubber pill.
    pub fn handle_key_down(
        &mut self,
        key: &str,
        key_char: Option<&str>,
        shift: bool,
    ) -> ScrubKeyOutcome<K> {
        let Some(edit) = self.typing.as_mut() else {
            return ScrubKeyOutcome::Ignored;
        };
        match key {
            "enter" => {
                let edit = self.typing.take().unwrap();
                let parsed = edit
                    .buffer
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .unwrap_or(edit.original_value);
                ScrubKeyOutcome::Committed(edit.id, edit.spec.clamp_snap(parsed))
            }
            "escape" => {
                let edit = self.typing.take().unwrap();
                ScrubKeyOutcome::Cancelled(edit.id, edit.original_value)
            }
            "backspace" => {
                if edit.replace_on_first_digit {
                    edit.buffer.clear();
                    edit.replace_on_first_digit = false;
                } else {
                    edit.buffer.pop();
                }
                ScrubKeyOutcome::Editing
            }
            "up" | "down" => {
                let cur = edit
                    .buffer
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .unwrap_or(edit.original_value);
                let dir = if key == "up" { 1.0 } else { -1.0 };
                let mult = if shift { 5.0 } else { 1.0 };
                let next = edit.spec.clamp_snap(cur + dir * edit.spec.step * mult);
                edit.buffer = edit.spec.format_edit(next);
                edit.replace_on_first_digit = false;
                ScrubKeyOutcome::LiveUpdate(edit.id, next)
            }
            _ => {
                let is_minus = key_char == Some("-") || key == "-";
                if is_minus && edit.spec.min < 0.0 {
                    if edit.replace_on_first_digit {
                        edit.buffer.clear();
                        edit.buffer.push('-');
                        edit.replace_on_first_digit = false;
                        return ScrubKeyOutcome::Editing;
                    }
                    if edit.buffer.is_empty() {
                        edit.buffer.push('-');
                        return ScrubKeyOutcome::Editing;
                    }
                    if edit.buffer.starts_with('-') {
                        edit.buffer.remove(0);
                    } else {
                        edit.buffer.insert(0, '-');
                    }
                    if let Ok(parsed) = edit.buffer.parse::<f32>()
                        && parsed >= edit.spec.min
                        && parsed <= edit.spec.max
                    {
                        return ScrubKeyOutcome::LiveUpdate(edit.id, edit.spec.clamp_snap(parsed));
                    }
                    return ScrubKeyOutcome::Editing;
                }

                let digit_char = key_char
                    .and_then(|s| s.chars().next())
                    .filter(|c| c.is_ascii_digit())
                    .or_else(|| {
                        (key.len() == 1)
                            .then(|| key.chars().next())
                            .flatten()
                            .filter(|c| c.is_ascii_digit())
                    });
                if let Some(ch) = digit_char {
                    if edit.replace_on_first_digit {
                        edit.buffer.clear();
                        edit.replace_on_first_digit = false;
                    }
                    let max_len = if edit.spec.min < 0.0 { 5 } else { 4 };
                    if edit.buffer.len() < max_len {
                        edit.buffer.push(ch);
                    }
                    if let Ok(parsed) = edit.buffer.parse::<f32>()
                        && parsed >= edit.spec.min
                        && parsed <= edit.spec.max
                    {
                        return ScrubKeyOutcome::LiveUpdate(edit.id, edit.spec.clamp_snap(parsed));
                    }
                    return ScrubKeyOutcome::Editing;
                }
                ScrubKeyOutcome::Editing
            }
        }
    }
}

/// Visual builder for a compact studio-grade Photoshop numeric scrubber pill.
/// Attach `.on_mouse_down(...)` and `.on_scroll(...)` on the returned `Stateful<Div>`.
#[allow(clippy::too_many_arguments)]
pub fn scrubber_pill(
    id: impl Into<ElementId>,
    prefix_icon: Option<Icon>,
    prefix_text: Option<&'static str>,
    value: f32,
    spec: ScrubberSpec,
    typing_buffer: Option<&str>,
    is_dragging: bool,
    min_width: f32,
    tooltip_title: String,
    scrubber_hint: &str,
    palette: ThemePalette,
) -> Stateful<gpui::Div> {
    let is_typing = typing_buffer.is_some();
    let active = is_typing || is_dragging;
    let tip = format!("{tooltip_title} · {scrubber_hint}");

    let mut pill = div()
        .id(id)
        .min_w(px(min_width))
        .h(px(24.0))
        .px_1p5()
        .rounded_md()
        .border_1()
        .border_color(if active {
            palette.accent
        } else {
            palette.panel_border
        })
        .bg(if active {
            palette.control_active
        } else {
            palette.track_bg
        })
        .hover(move |s| {
            if active {
                s.bg(palette.control_active)
            } else {
                s.bg(palette.surface_hover)
            }
        })
        .cursor(if is_typing {
            CursorStyle::IBeam
        } else {
            CursorStyle::ResizeUpDown
        })
        .flex()
        .items_center()
        .justify_between()
        .gap_1()
        .text_size(px(11.0))
        .whitespace_nowrap()
        .tooltip_show_delay(Duration::from_millis(220))
        .tooltip(build_tooltip(tip, None, palette));

    let mut left_group = div().flex().items_center().gap_1();
    if let Some(icon) = prefix_icon {
        left_group = left_group.child(icon.render(
            11.0,
            if active {
                palette.control_active_text
            } else {
                palette.text_muted
            },
        ));
    } else if let Some(prefix) = prefix_text {
        left_group = left_group.child(
            div()
                .text_size(px(10.0))
                .text_color(palette.text_muted)
                .child(prefix),
        );
    }

    if let Some(buf) = typing_buffer {
        left_group = left_group.child(
            div()
                .flex()
                .items_center()
                .text_color(palette.control_active_text)
                .child(buf.to_string())
                .child(div().text_color(palette.accent).child("|")),
        );
    } else {
        left_group = left_group.child(
            div()
                .text_color(if active {
                    palette.control_active_text
                } else {
                    palette.text_primary
                })
                .child(spec.format_display(value)),
        );
    }

    pill = pill.child(left_group);
    if !is_typing {
        pill = pill.child(Icon::ChevronsUpDown.render(
            10.0,
            if is_dragging {
                palette.control_active_text
            } else {
                palette.text_muted
            },
        ));
    }

    pill
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_scrub_moves_smoothly_up_down_and_left_right() {
        let mut st = ScrubberState::<u8>::default();
        let spec = ScrubberSpec::new(1.0, 48.0, 1.0, 4.0, "px");

        st.begin_pointer(1, 100.0, 100.0, 4.0, spec);
        // Tiny jitter < 3px does not trigger drag
        assert_eq!(st.update_pointer(101.0, 100.5, false), None);

        // Dragging UP 20px increases value by +5
        assert_eq!(st.update_pointer(100.0, 80.0, false), Some((1, 9.0)));
        // Dragging DOWN 40px clamps at min=1
        assert_eq!(st.update_pointer(100.0, 140.0, false), Some((1, 1.0)));
        // Dragging RIGHT 16px increases by +4
        assert_eq!(st.update_pointer(116.0, 100.0, false), Some((1, 8.0)));
        assert_eq!(st.finish_pointer(), ScrubPointerEnd::FinishedDrag(1));
    }

    #[test]
    fn click_enters_typing_mode_and_parses_multi_digit_values() {
        let mut st = ScrubberState::<u8>::default();
        let spec = ScrubberSpec::new(10.0, 96.0, 1.0, 4.0, "px");

        st.begin_pointer(2, 50.0, 50.0, 18.0, spec);
        assert_eq!(st.finish_pointer(), ScrubPointerEnd::EnteredTyping(2));
        assert_eq!(st.typing_buffer(2), Some("18"));

        // First digit replaces pre-selected "18" -> "2" (not prematurely clamped to 10!)
        assert_eq!(
            st.handle_key_down("2", Some("2"), false),
            ScrubKeyOutcome::Editing
        );
        assert_eq!(st.typing_buffer(2), Some("2"));

        // Second digit completes "24" -> live updates immediately!
        assert_eq!(
            st.handle_key_down("4", Some("4"), false),
            ScrubKeyOutcome::LiveUpdate(2, 24.0)
        );
        assert_eq!(
            st.handle_key_down("enter", None, false),
            ScrubKeyOutcome::Committed(2, 24.0)
        );
        assert!(!st.is_typing());
    }

    #[test]
    fn escape_cancels_typing_and_restores_original_value() {
        let mut st = ScrubberState::<u8>::default();
        let spec = ScrubberSpec::new(10.0, 100.0, 5.0, 4.0, "%");

        st.begin_pointer(3, 10.0, 10.0, 75.0, spec);
        st.finish_pointer();
        st.handle_key_down("5", Some("5"), false);
        assert_eq!(
            st.handle_key_down("escape", None, false),
            ScrubKeyOutcome::Cancelled(3, 75.0)
        );
    }

    #[test]
    fn signed_wrapping_rotation_supports_negative_scroll_drag_typing_and_wrap() {
        let mut st = ScrubberState::<u8>::default();
        let rot = ScrubberSpec::new(-180.0, 180.0, 1.0, 3.0, "°").with_wrap();

        // Scroll down from 0° goes smoothly negative (-1°, Shift -> -5°)
        assert_eq!(st.apply_scroll(0.0, -1.0, false, rot), Some(-1.0));
        assert_eq!(st.apply_scroll(0.0, -1.0, true, rot), Some(-5.0));
        // Wrapping across ±180° stays continuous
        assert_eq!(st.apply_scroll(-180.0, -1.0, false, rot), Some(179.0));
        assert_eq!(st.apply_scroll(180.0, 1.0, false, rot), Some(-179.0));
        assert_eq!(rot.format_display(-15.0), "-15°");
        assert_eq!(rot.format_display(-180.0), "-180°");

        // Dragging down/left from 0° goes negative
        st.begin_pointer(4, 100.0, 100.0, 0.0, rot);
        assert_eq!(st.update_pointer(55.0, 100.0, false), Some((4, -15.0)));
        assert_eq!(st.finish_pointer(), ScrubPointerEnd::FinishedDrag(4));

        // Clicking and typing `-15` + Enter commits -15° with live preview
        st.begin_pointer(4, 50.0, 50.0, 0.0, rot);
        assert_eq!(st.finish_pointer(), ScrubPointerEnd::EnteredTyping(4));
        assert_eq!(
            st.handle_key_down("-", Some("-"), false),
            ScrubKeyOutcome::Editing
        );
        assert_eq!(st.typing_buffer(4), Some("-"));
        assert_eq!(
            st.handle_key_down("1", Some("1"), false),
            ScrubKeyOutcome::LiveUpdate(4, -1.0)
        );
        assert_eq!(
            st.handle_key_down("5", Some("5"), false),
            ScrubKeyOutcome::LiveUpdate(4, -15.0)
        );
        assert_eq!(
            st.handle_key_down("enter", None, false),
            ScrubKeyOutcome::Committed(4, -15.0)
        );

        // Pressing `-` toggles sign of an existing typed number
        st.begin_pointer(4, 50.0, 50.0, 0.0, rot);
        st.finish_pointer();
        st.handle_key_down("3", Some("3"), false);
        st.handle_key_down("0", Some("0"), false);
        assert_eq!(
            st.handle_key_down("-", Some("-"), false),
            ScrubKeyOutcome::LiveUpdate(4, -30.0)
        );
        assert_eq!(
            st.handle_key_down("-", Some("-"), false),
            ScrubKeyOutcome::LiveUpdate(4, 30.0)
        );

        // Non-negative scrubber ignores `-`
        let pos = ScrubberSpec::new(1.0, 48.0, 1.0, 4.0, "px");
        st.begin_pointer(5, 10.0, 10.0, 4.0, pos);
        st.finish_pointer();
        assert_eq!(
            st.handle_key_down("-", Some("-"), false),
            ScrubKeyOutcome::Editing
        );
        assert_eq!(st.typing_buffer(5), Some("4"));
    }
}
