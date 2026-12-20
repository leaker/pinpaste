use std::time::Duration;

use gpui::{
    CursorStyle, ElementId, InteractiveElement, Modifiers, ParentElement, ScrollDelta, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::icons::{Icon, build_tooltip};
use crate::line_input::{LineInputState, LineKeyAction, render_line_input_spans};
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
    input: LineInputState,
    original_value: f32,
    spec: ScrubberSpec,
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

    pub fn typing_allows_ime(&self) -> bool {
        self.typing
            .as_ref()
            .is_some_and(|edit| edit.input.allows_ime())
    }

    pub fn active_drag_id(&self) -> Option<K> {
        self.dragging.as_ref().map(|d| d.id)
    }

    pub fn active_typing_id(&self) -> Option<K> {
        self.typing.as_ref().map(|t| t.id)
    }

    pub fn typing_input(&self, id: K) -> Option<&LineInputState> {
        self.typing
            .as_ref()
            .filter(|t| t.id == id)
            .map(|t| &t.input)
    }

    pub fn typing_buffer(&self, id: K) -> Option<&str> {
        self.typing_input(id).map(|i| i.text.as_str())
    }

    pub fn cancel_all(&mut self) {
        self.dragging = None;
        self.typing = None;
    }

    /// Commit any active typed number when clicking elsewhere or changing tabs/tools.
    pub fn commit_typing(&mut self) -> Option<(K, f32)> {
        let edit = self.typing.take()?;
        let parsed = edit
            .input
            .text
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
                input: LineInputState::new_ascii(drag.spec.format_edit(drag.start_value), true),
                original_value: drag.start_value,
                spec: drag.spec,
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
            edit.input.set_text(edit.spec.format_edit(next), true);
        }
        Some(next)
    }

    /// Handle keyboard events while typing into a scrubber pill with full native/VSCode editing
    /// shortcuts (`Cmd/Ctrl+A/C/X/V`, arrow/word/line navigation, selection, `Backspace`/`Delete`,
    /// `↑`/`↓` step, `-` sign toggle, `Enter` commit, `Esc` cancel).
    pub fn handle_key_down(
        &mut self,
        key: &str,
        key_char: Option<&str>,
        mods: Modifiers,
        read_clipboard: impl FnOnce() -> Option<String>,
        write_clipboard: impl FnOnce(&str),
    ) -> ScrubKeyOutcome<K> {
        let Some(edit) = self.typing.as_mut() else {
            return ScrubKeyOutcome::Ignored;
        };
        let key_lc = key.to_ascii_lowercase();
        match key_lc.as_str() {
            "enter" => {
                let edit = self.typing.take().unwrap();
                let parsed = edit
                    .input
                    .text
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .unwrap_or(edit.original_value);
                return ScrubKeyOutcome::Committed(edit.id, edit.spec.clamp_snap(parsed));
            }
            "escape" => {
                let edit = self.typing.take().unwrap();
                return ScrubKeyOutcome::Cancelled(edit.id, edit.original_value);
            }
            "up" | "down" => {
                let cur = edit
                    .input
                    .text
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .unwrap_or(edit.original_value);
                let dir = if key_lc == "up" { 1.0 } else { -1.0 };
                let mult = if mods.shift { 5.0 } else { 1.0 };
                let next = edit.spec.clamp_snap(cur + dir * edit.spec.step * mult);
                edit.input.set_text(edit.spec.format_edit(next), false);
                return ScrubKeyOutcome::LiveUpdate(edit.id, next);
            }
            _ => {}
        }

        // Dedicated `-` handling for signed scrubbers (e.g. `-180°..=180°` rotation):
        // replaces selection with `-` when all-selected, inserts `-` when empty, or toggles sign.
        let is_plain_minus =
            !mods.platform && !mods.control && !mods.alt && (key_char == Some("-") || key == "-");
        if is_plain_minus {
            if edit.spec.min < 0.0 {
                if edit.input.is_all_selected() || edit.input.text.is_empty() {
                    edit.input.set_text("-".into(), false);
                    return ScrubKeyOutcome::Editing;
                }
                if edit.input.text.starts_with('-') {
                    edit.input.text.remove(0);
                    edit.input.cursor = edit.input.cursor.saturating_sub(1);
                    if let Some(a) = edit.input.selection_anchor {
                        edit.input.selection_anchor = Some(a.saturating_sub(1));
                    }
                } else {
                    edit.input.text.insert(0, '-');
                    edit.input.cursor += 1;
                    if let Some(a) = edit.input.selection_anchor {
                        edit.input.selection_anchor = Some(a + 1);
                    }
                }
                if let Ok(parsed) = edit.input.text.parse::<f32>()
                    && parsed >= edit.spec.min
                    && parsed <= edit.spec.max
                {
                    return ScrubKeyOutcome::LiveUpdate(edit.id, edit.spec.clamp_snap(parsed));
                }
            }
            return ScrubKeyOutcome::Editing;
        }

        let max_len = if edit.spec.min < 0.0 { 5 } else { 4 };
        let allow_neg = edit.spec.min < 0.0;
        let action = edit
            .input
            .handle_key_parts(key, key_char, mods, "", max_len, |ch| {
                ch.is_ascii_digit().then_some(ch)
            });

        let eval_live = |edit: &ScrubEdit<K>| -> ScrubKeyOutcome<K> {
            if let Ok(parsed) = edit.input.text.trim().parse::<f32>()
                && parsed >= edit.spec.min
                && parsed <= edit.spec.max
            {
                ScrubKeyOutcome::LiveUpdate(edit.id, edit.spec.clamp_snap(parsed))
            } else {
                ScrubKeyOutcome::Editing
            }
        };

        match action {
            LineKeyAction::Copy(txt) => {
                write_clipboard(&txt);
                ScrubKeyOutcome::Editing
            }
            LineKeyAction::Cut(txt) => {
                write_clipboard(&txt);
                eval_live(edit)
            }
            LineKeyAction::RequestPaste => {
                let Some(raw) = read_clipboard() else {
                    return ScrubKeyOutcome::Editing;
                };
                let trimmed = raw
                    .trim()
                    .trim_start_matches('#')
                    .trim_end_matches("px")
                    .trim_end_matches('%')
                    .trim_end_matches('°')
                    .trim();
                if trimmed.starts_with('-') && allow_neg && trimmed.parse::<f32>().is_ok() {
                    let mut clean = String::from("-");
                    for ch in trimmed[1..].chars() {
                        if ch.is_ascii_digit() && clean.len() < max_len {
                            clean.push(ch);
                        }
                    }
                    edit.input.set_text(clean, false);
                } else {
                    let can_insert_neg = allow_neg
                        && !edit.input.text.starts_with('-')
                        && edit
                            .input
                            .selected_range()
                            .map_or(edit.input.cursor == 0, |(s, _)| s == 0);
                    let mut clean = String::new();
                    for (idx, ch) in trimmed.chars().enumerate() {
                        if ch == '-' && idx == 0 && can_insert_neg {
                            clean.push('-');
                        } else if ch.is_ascii_digit() {
                            clean.push(ch);
                        }
                    }
                    if !clean.is_empty() {
                        edit.input.insert_str(&clean, max_len);
                    }
                }
                eval_live(edit)
            }
            LineKeyAction::Edited => eval_live(edit),
            LineKeyAction::CursorMoved | LineKeyAction::Consumed | LineKeyAction::Unhandled => {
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
    typing_input: Option<&LineInputState>,
    is_dragging: bool,
    min_width: f32,
    tooltip_title: String,
    scrubber_hint: &str,
    palette: ThemePalette,
) -> Stateful<gpui::Div> {
    scrubber_pill_with_tooltip(
        id,
        prefix_icon,
        prefix_text,
        value,
        spec,
        typing_input,
        is_dragging,
        min_width,
        tooltip_title,
        scrubber_hint,
        true,
        palette,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn scrubber_pill_with_tooltip(
    id: impl Into<ElementId>,
    prefix_icon: Option<Icon>,
    prefix_text: Option<&'static str>,
    value: f32,
    spec: ScrubberSpec,
    typing_input: Option<&LineInputState>,
    is_dragging: bool,
    min_width: f32,
    tooltip_title: String,
    scrubber_hint: &str,
    show_tooltip: bool,
    palette: ThemePalette,
) -> Stateful<gpui::Div> {
    let is_typing = typing_input.is_some();
    let active = is_typing || is_dragging;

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
        .whitespace_nowrap();
    if show_tooltip {
        let tip = format!("{tooltip_title} · {scrubber_hint}");
        pill = pill
            .tooltip_show_delay(Duration::from_millis(220))
            .tooltip(build_tooltip(tip, None, palette));
    }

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

    if let Some(input) = typing_input {
        left_group = left_group.child(render_line_input_spans(input, None, palette));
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

        st.begin_pointer(2, 50.0, 50.0, 18.0, spec);
        assert_eq!(st.finish_pointer(), ScrubPointerEnd::EnteredTyping(2));
        assert_eq!(st.typing_buffer(2), Some("18"));

        // First digit replaces pre-selected "18" -> "2" (not prematurely clamped to 10!)
        assert_eq!(
            st.handle_key_down("2", Some("2"), none, || None, |_| {}),
            ScrubKeyOutcome::Editing
        );
        assert_eq!(st.typing_buffer(2), Some("2"));

        // Second digit completes "24" -> live updates immediately!
        assert_eq!(
            st.handle_key_down("4", Some("4"), none, || None, |_| {}),
            ScrubKeyOutcome::LiveUpdate(2, 24.0)
        );
        // Cmd/Ctrl+A + Cmd/Ctrl+C copies "24"; Cmd/Ctrl+V pastes "48px" -> 48
        let mut clip = String::new();
        st.handle_key_down("a", Some("a"), cmd, || None, |_| {});
        st.handle_key_down("c", Some("c"), cmd, || None, |t| clip = t.to_string());
        assert_eq!(clip, "24");
        assert_eq!(
            st.handle_key_down("v", Some("v"), cmd, || Some("48px".into()), |_| {}),
            ScrubKeyOutcome::LiveUpdate(2, 48.0)
        );
        assert_eq!(
            st.handle_key_down("enter", None, none, || None, |_| {}),
            ScrubKeyOutcome::Committed(2, 48.0)
        );
        assert!(!st.is_typing());
    }

    #[test]
    fn escape_cancels_typing_and_restores_original_value() {
        let mut st = ScrubberState::<u8>::default();
        let spec = ScrubberSpec::new(10.0, 100.0, 5.0, 4.0, "%");
        let none = Modifiers::none();

        st.begin_pointer(3, 10.0, 10.0, 75.0, spec);
        st.finish_pointer();
        st.handle_key_down("5", Some("5"), none, || None, |_| {});
        assert_eq!(
            st.handle_key_down("escape", None, none, || None, |_| {}),
            ScrubKeyOutcome::Cancelled(3, 75.0)
        );
    }

    #[test]
    fn signed_wrapping_rotation_supports_negative_scroll_drag_typing_and_wrap() {
        let mut st = ScrubberState::<u8>::default();
        let rot = ScrubberSpec::new(-180.0, 180.0, 1.0, 3.0, "°").with_wrap();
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
            st.handle_key_down("-", Some("-"), none, || None, |_| {}),
            ScrubKeyOutcome::Editing
        );
        assert_eq!(st.typing_buffer(4), Some("-"));
        assert_eq!(
            st.handle_key_down("1", Some("1"), none, || None, |_| {}),
            ScrubKeyOutcome::LiveUpdate(4, -1.0)
        );
        assert_eq!(
            st.handle_key_down("5", Some("5"), none, || None, |_| {}),
            ScrubKeyOutcome::LiveUpdate(4, -15.0)
        );
        // Pasting `-35°` after Select All parses negative angle cleanly
        st.handle_key_down("a", Some("a"), cmd, || None, |_| {});
        assert_eq!(
            st.handle_key_down("v", Some("v"), cmd, || Some("-35°".into()), |_| {}),
            ScrubKeyOutcome::LiveUpdate(4, -35.0)
        );
        assert_eq!(
            st.handle_key_down("enter", None, none, || None, |_| {}),
            ScrubKeyOutcome::Committed(4, -35.0)
        );

        // Pressing `-` toggles sign of an existing typed number
        st.begin_pointer(4, 50.0, 50.0, 0.0, rot);
        st.finish_pointer();
        st.handle_key_down("3", Some("3"), none, || None, |_| {});
        st.handle_key_down("0", Some("0"), none, || None, |_| {});
        assert_eq!(
            st.handle_key_down("-", Some("-"), none, || None, |_| {}),
            ScrubKeyOutcome::LiveUpdate(4, -30.0)
        );
        assert_eq!(
            st.handle_key_down("-", Some("-"), none, || None, |_| {}),
            ScrubKeyOutcome::LiveUpdate(4, 30.0)
        );

        // Non-negative scrubber ignores `-`
        let pos = ScrubberSpec::new(1.0, 48.0, 1.0, 4.0, "px");
        st.begin_pointer(5, 10.0, 10.0, 4.0, pos);
        st.finish_pointer();
        assert_eq!(
            st.handle_key_down("-", Some("-"), none, || None, |_| {}),
            ScrubKeyOutcome::Editing
        );
        assert_eq!(st.typing_buffer(5), Some("4"));

        // Pasting `-45°` into an unselected `-30` signed buffer replaces cleanly with `-45` (never `--45`)!
        st.begin_pointer(6, 10.0, 10.0, -30.0, rot);
        st.finish_pointer();
        st.handle_key_down("right", None, none, || None, |_| {});
        assert_eq!(
            st.handle_key_down("v", Some("v"), cmd, || Some("-45°".into()), |_| {}),
            ScrubKeyOutcome::LiveUpdate(6, -45.0)
        );
        assert_eq!(st.typing_buffer(6), Some("-45"));
    }
}
