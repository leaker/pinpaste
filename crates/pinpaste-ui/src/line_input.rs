//! Shared single-line keyboard text editor engine with full native & VSCode shortcut parity
//! (`Cmd/Ctrl+A/C/X/V`, `Left/Right`, `Shift` selection, `Home/End`, `Cmd/Option/Ctrl` word &
//! line navigation and deletion, `Backspace`/`Delete`, and macOS Emacs bindings).
//!
//! Used by both the Color Picker HEX input and every Photoshop numeric Scrubber pill across
//! the Snip toolbar and Preferences window so no input field ever drops standard text shortcuts.

use gpui::{AnyElement, IntoElement, Keystroke, Modifiers, ParentElement, Styled, div, px, rgba};

use crate::theme::ThemePalette;

/// Outcome of dispatching a single keystroke into [`LineInputState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineKeyAction {
    /// Text buffer changed (insert, paste, cut, backspace, delete).
    Edited,
    /// Only cursor or selection moved (needs repaint, buffer unchanged).
    CursorMoved,
    /// User pressed `Cmd/Ctrl+C` — caller should write this string to the OS clipboard.
    Copy(String),
    /// User pressed `Cmd/Ctrl+X` — buffer was already mutated; caller writes this to the clipboard.
    Cut(String),
    /// User pressed `Cmd/Ctrl+V` — caller reads raw clipboard text and calls `paste_filtered(...)`.
    RequestPaste,
    /// Key was intentionally consumed as a no-op (e.g. unrecognized modified chord).
    Consumed,
    /// Key was not handled by generic single-line editing (e.g. `enter`, `escape`, `up`, `down`).
    Unhandled,
}

/// Whether a single-line input field accepts multilingual OS IME composition (e.g. Chinese,
/// Japanese, Korean) or is strictly ASCII-only (e.g. HEX color codes, numeric scrubbers).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImePolicy {
    /// Suppress OS IME (`NSAllRomanInputSourcesLocaleIdentifier` on macOS, `ImmAssociateContextEx(0)`
    /// on Windows) so CJK input methods never pop up while typing HEX codes or numbers.
    #[default]
    AsciiOnly,
    /// Allow full OS IME composition for multilingual text fields.
    AllowIme,
}

/// Reusable single-line text buffer with UTF-8-safe cursor, selection range, and explicit IME policy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineInputState {
    pub text: String,
    pub cursor: usize,
    pub selection_anchor: Option<usize>,
    pub ime_policy: ImePolicy,
}

impl LineInputState {
    /// Create a strictly ASCII-only single-line input (IME disabled) initialized with `initial`.
    pub fn new_ascii(initial: String, select_all: bool) -> Self {
        Self::with_policy(initial, select_all, ImePolicy::AsciiOnly)
    }

    /// Create a multilingual single-line input (IME enabled) initialized with `initial`.
    pub fn new_multilingual(initial: String, select_all: bool) -> Self {
        Self::with_policy(initial, select_all, ImePolicy::AllowIme)
    }

    /// Create a buffer initialized with `initial`, optional select-all, and explicit [`ImePolicy`].
    pub fn with_policy(initial: String, select_all: bool, ime_policy: ImePolicy) -> Self {
        let len = initial.len();
        Self {
            text: initial,
            cursor: len,
            selection_anchor: if select_all && len > 0 { Some(0) } else { None },
            ime_policy,
        }
    }

    /// Whether the OS Input Method Editor (IME) should be active while this input is focused.
    pub fn allows_ime(&self) -> bool {
        self.ime_policy == ImePolicy::AllowIme
    }

    pub fn set_text(&mut self, text: String, select_all: bool) {
        let len = text.len();
        self.text = text;
        self.cursor = len;
        self.selection_anchor = if select_all && len > 0 { Some(0) } else { None };
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.selection_anchor = None;
    }

    fn clamp_cursor(&mut self) {
        self.cursor = self.cursor.min(self.text.len());
        while self.cursor > 0 && !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
        if let Some(a) = self.selection_anchor {
            let mut clamped = a.min(self.text.len());
            while clamped > 0 && !self.text.is_char_boundary(clamped) {
                clamped -= 1;
            }
            self.selection_anchor = (clamped != self.cursor).then_some(clamped);
        }
    }

    pub fn selected_range(&self) -> Option<(usize, usize)> {
        let a = self.selection_anchor?;
        let c = self.cursor.min(self.text.len());
        let a = a.min(self.text.len());
        if a == c {
            None
        } else if a < c {
            Some((a, c))
        } else {
            Some((c, a))
        }
    }

    pub fn has_selection(&self) -> bool {
        self.selected_range().is_some()
    }

    pub fn is_all_selected(&self) -> bool {
        !self.text.is_empty() && self.selected_range() == Some((0, self.text.len()))
    }

    pub fn selected_text(&self) -> Option<&str> {
        let (s, e) = self.selected_range()?;
        self.text.get(s..e)
    }

    pub fn select_all(&mut self) {
        self.cursor = self.text.len();
        self.selection_anchor = if self.text.is_empty() { None } else { Some(0) };
    }

    /// Split into `(before_selection_or_caret, selected_slice, after_selection_or_caret)` for crisp rendering.
    pub fn split_for_render(&self) -> (&str, Option<&str>, &str) {
        if let Some((s, e)) = self.selected_range() {
            (&self.text[..s], Some(&self.text[s..e]), &self.text[e..])
        } else {
            let c = self.cursor.min(self.text.len());
            (&self.text[..c], None, &self.text[c..])
        }
    }

    pub fn delete_selection(&mut self) -> bool {
        self.clamp_cursor();
        let Some((s, e)) = self.selected_range() else {
            return false;
        };
        self.text.replace_range(s..e, "");
        self.cursor = s;
        self.selection_anchor = None;
        true
    }

    /// Replace any active selection (or insert at `cursor`) with `s`, enforcing `max_chars`.
    pub fn insert_str(&mut self, s: &str, max_chars: usize) -> bool {
        self.clamp_cursor();
        let deleted = self.delete_selection();
        let cur_chars = self.text.chars().count();
        let room = max_chars.saturating_sub(cur_chars);
        if room == 0 {
            return deleted;
        }
        let to_insert: String = s.chars().take(room).collect();
        if to_insert.is_empty() {
            return deleted;
        }
        self.text.insert_str(self.cursor, &to_insert);
        self.cursor += to_insert.len();
        true
    }

    fn prev_char_boundary(&self, idx: usize) -> usize {
        if idx == 0 {
            return 0;
        }
        self.text[..idx.min(self.text.len())]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_char_boundary(&self, idx: usize) -> usize {
        let len = self.text.len();
        let idx = idx.min(len);
        if idx >= len {
            return len;
        }
        self.text[idx..]
            .chars()
            .next()
            .map(|ch| idx + ch.len_utf8())
            .unwrap_or(len)
    }

    fn prev_word_boundary(&self, idx: usize) -> usize {
        let slice = &self.text[..idx.min(self.text.len())];
        let chars: Vec<(usize, char)> = slice.char_indices().collect();
        let mut i = chars.len();
        while i > 0 && !chars[i - 1].1.is_alphanumeric() {
            i -= 1;
        }
        while i > 0 && chars[i - 1].1.is_alphanumeric() {
            i -= 1;
        }
        if i == 0 { 0 } else { chars[i].0 }
    }

    fn next_word_boundary(&self, idx: usize) -> usize {
        let len = self.text.len();
        let idx = idx.min(len);
        let chars: Vec<(usize, char)> = self.text[idx..].char_indices().collect();
        let mut i = 0;
        while i < chars.len() && !chars[i].1.is_alphanumeric() {
            i += 1;
        }
        while i < chars.len() && chars[i].1.is_alphanumeric() {
            i += 1;
        }
        if i >= chars.len() {
            len
        } else {
            idx + chars[i].0
        }
    }

    fn move_to(&mut self, next: usize, extend: bool) {
        if extend {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
            self.cursor = next;
            if self.selection_anchor == Some(self.cursor) {
                self.selection_anchor = None;
            }
        } else {
            self.cursor = next;
            self.selection_anchor = None;
        }
    }

    pub fn move_left(&mut self, extend: bool) {
        self.clamp_cursor();
        if !extend && let Some((s, _)) = self.selected_range() {
            self.cursor = s;
            self.selection_anchor = None;
            return;
        }
        let next = self.prev_char_boundary(self.cursor);
        self.move_to(next, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        self.clamp_cursor();
        if !extend && let Some((_, e)) = self.selected_range() {
            self.cursor = e;
            self.selection_anchor = None;
            return;
        }
        let next = self.next_char_boundary(self.cursor);
        self.move_to(next, extend);
    }

    pub fn move_word_left(&mut self, extend: bool) {
        self.clamp_cursor();
        let next = self.prev_word_boundary(self.cursor);
        self.move_to(next, extend);
    }

    pub fn move_word_right(&mut self, extend: bool) {
        self.clamp_cursor();
        let next = self.next_word_boundary(self.cursor);
        self.move_to(next, extend);
    }

    pub fn move_start(&mut self, extend: bool) {
        self.clamp_cursor();
        self.move_to(0, extend);
    }

    pub fn move_end(&mut self, extend: bool) {
        self.clamp_cursor();
        let len = self.text.len();
        self.move_to(len, extend);
    }

    pub fn backspace(&mut self) -> bool {
        self.clamp_cursor();
        if self.delete_selection() {
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        let prev = self.prev_char_boundary(self.cursor);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        self.clamp_cursor();
        if self.delete_selection() {
            return true;
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        let next = self.next_char_boundary(self.cursor);
        self.text.replace_range(self.cursor..next, "");
        true
    }

    pub fn delete_word_backward(&mut self) -> bool {
        self.clamp_cursor();
        if self.delete_selection() {
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        let prev = self.prev_word_boundary(self.cursor);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        true
    }

    pub fn delete_word_forward(&mut self) -> bool {
        self.clamp_cursor();
        if self.delete_selection() {
            return true;
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        let next = self.next_word_boundary(self.cursor);
        self.text.replace_range(self.cursor..next, "");
        true
    }

    pub fn delete_to_start(&mut self) -> bool {
        self.clamp_cursor();
        if self.delete_selection() {
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        self.text.replace_range(0..self.cursor, "");
        self.cursor = 0;
        true
    }

    pub fn delete_to_end(&mut self) -> bool {
        self.clamp_cursor();
        if self.delete_selection() {
            return true;
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        self.text.truncate(self.cursor);
        true
    }

    /// Dispatch a GPUI [`Keystroke`] through full native/VSCode single-line editing shortcuts.
    ///
    /// - `copy_prefix`: optional prefix prepended when copying the full buffer (e.g. `"#"` for HEX).
    /// - `max_chars`: maximum allowed characters in the buffer.
    /// - `accept_char`: filters and optionally transforms typed characters (e.g. hex uppercase / digits).
    pub fn handle_keystroke(
        &mut self,
        keystroke: &Keystroke,
        copy_prefix: &str,
        max_chars: usize,
        accept_char: impl FnMut(char) -> Option<char>,
    ) -> LineKeyAction {
        self.handle_key_parts(
            keystroke.key.as_str(),
            keystroke.key_char.as_deref(),
            keystroke.modifiers,
            copy_prefix,
            max_chars,
            accept_char,
        )
    }

    /// Lower-level platform-aware key dispatcher (directly unit-testable without a GPUI window).
    pub fn handle_key_parts(
        &mut self,
        raw_key: &str,
        key_char: Option<&str>,
        mods: Modifiers,
        copy_prefix: &str,
        max_chars: usize,
        mut accept_char: impl FnMut(char) -> Option<char>,
    ) -> LineKeyAction {
        let key = raw_key.to_ascii_lowercase();
        let is_macos = cfg!(target_os = "macos");
        let cmd_mod = if is_macos {
            mods.platform
        } else {
            mods.control
        };
        let word_mod = if is_macos { mods.alt } else { mods.control };

        match key.as_str() {
            "a" if cmd_mod => {
                self.select_all();
                LineKeyAction::CursorMoved
            }
            "c" if cmd_mod => {
                let txt = if let Some(sel) = self.selected_text() {
                    if self.is_all_selected() && !copy_prefix.is_empty() {
                        format!("{copy_prefix}{sel}")
                    } else {
                        sel.to_string()
                    }
                } else if !self.text.is_empty() {
                    format!("{copy_prefix}{}", self.text)
                } else {
                    return LineKeyAction::Consumed;
                };
                LineKeyAction::Copy(txt)
            }
            "x" if cmd_mod => {
                let txt = if let Some(sel) = self.selected_text() {
                    let s = if self.is_all_selected() && !copy_prefix.is_empty() {
                        format!("{copy_prefix}{sel}")
                    } else {
                        sel.to_string()
                    };
                    self.delete_selection();
                    s
                } else if !self.text.is_empty() {
                    let s = format!("{copy_prefix}{}", self.text);
                    self.clear();
                    s
                } else {
                    return LineKeyAction::Consumed;
                };
                LineKeyAction::Cut(txt)
            }
            "v" if cmd_mod => LineKeyAction::RequestPaste,
            "left" => {
                if is_macos && mods.platform {
                    self.move_start(mods.shift);
                } else if word_mod {
                    self.move_word_left(mods.shift);
                } else {
                    self.move_left(mods.shift);
                }
                LineKeyAction::CursorMoved
            }
            "right" => {
                if is_macos && mods.platform {
                    self.move_end(mods.shift);
                } else if word_mod {
                    self.move_word_right(mods.shift);
                } else {
                    self.move_right(mods.shift);
                }
                LineKeyAction::CursorMoved
            }
            "home" => {
                self.move_start(mods.shift);
                LineKeyAction::CursorMoved
            }
            "end" => {
                self.move_end(mods.shift);
                LineKeyAction::CursorMoved
            }
            "backspace" => {
                let changed = if is_macos && mods.platform {
                    self.delete_to_start()
                } else if word_mod {
                    self.delete_word_backward()
                } else {
                    self.backspace()
                };
                if changed {
                    LineKeyAction::Edited
                } else {
                    LineKeyAction::Consumed
                }
            }
            "delete" => {
                let changed = if is_macos && mods.platform {
                    self.delete_to_end()
                } else if word_mod {
                    self.delete_word_forward()
                } else {
                    self.delete_forward()
                };
                if changed {
                    LineKeyAction::Edited
                } else {
                    LineKeyAction::Consumed
                }
            }
            // macOS Cocoa / Emacs standard single-line editing bindings
            "a" if is_macos && mods.control => {
                self.move_start(mods.shift);
                LineKeyAction::CursorMoved
            }
            "e" if is_macos && mods.control => {
                self.move_end(mods.shift);
                LineKeyAction::CursorMoved
            }
            "b" if is_macos && mods.control => {
                self.move_left(mods.shift);
                LineKeyAction::CursorMoved
            }
            "f" if is_macos && mods.control => {
                self.move_right(mods.shift);
                LineKeyAction::CursorMoved
            }
            "h" if is_macos && mods.control => {
                if self.backspace() {
                    LineKeyAction::Edited
                } else {
                    LineKeyAction::Consumed
                }
            }
            "d" if is_macos && mods.control => {
                if self.delete_forward() {
                    LineKeyAction::Edited
                } else {
                    LineKeyAction::Consumed
                }
            }
            "k" if is_macos && mods.control => {
                if self.delete_to_end() {
                    LineKeyAction::Edited
                } else {
                    LineKeyAction::Consumed
                }
            }
            "enter" | "escape" | "up" | "down" | "tab" => LineKeyAction::Unhandled,
            _ => {
                // Never leak Cmd/Ctrl/Alt chords (e.g. Cmd+Z, Cmd+F, Ctrl+W) as typed characters!
                if mods.platform || mods.control || mods.alt {
                    return LineKeyAction::Consumed;
                }
                let raw_ch = key_char
                    .and_then(|s| s.chars().next())
                    .or_else(|| (raw_key.chars().count() == 1).then(|| raw_key.chars().next())?);
                let Some(ch) = raw_ch.and_then(&mut accept_char) else {
                    return LineKeyAction::Unhandled;
                };
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                if self.insert_str(s, max_chars) {
                    LineKeyAction::Edited
                } else {
                    LineKeyAction::Consumed
                }
            }
        }
    }
}

/// Render a [`LineInputState`] with exact cursor placement and high-contrast selection highlight.
pub fn render_line_input_spans(
    input: &LineInputState,
    static_prefix: Option<&str>,
    palette: ThemePalette,
) -> AnyElement {
    let (before, selected, after) = input.split_for_render();
    let sel_bg = if palette.is_dark {
        rgba(0x3B82F688)
    } else {
        rgba(0x2563EB40)
    };
    let mut row = div()
        .flex()
        .items_center()
        .whitespace_nowrap()
        .text_color(palette.text_primary);

    if let Some(prefix) = static_prefix {
        row = row.child(
            div()
                .text_color(palette.text_muted)
                .child(prefix.to_string()),
        );
    }
    if !before.is_empty() {
        row = row.child(before.to_string());
    }
    if let Some(sel) = selected {
        row = row.child(
            div()
                .rounded_xs()
                .bg(sel_bg)
                .text_color(palette.text_primary)
                .child(sel.to_string()),
        );
    } else {
        // Crisp 1.5px vertical caret bar positioned at the exact cursor index
        row = row.child(div().w(px(1.5)).h(px(13.0)).bg(palette.accent));
    }
    if !after.is_empty() {
        row = row.child(after.to_string());
    }
    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd_mods() -> Modifiers {
        #[cfg(target_os = "macos")]
        {
            Modifiers {
                platform: true,
                ..Modifiers::none()
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Modifiers {
                control: true,
                ..Modifiers::none()
            }
        }
    }

    #[test]
    fn line_input_handles_select_all_copy_cut_paste_and_cursor_navigation() {
        let mut ed = LineInputState::new_ascii("EF4444".into(), true);
        assert!(!ed.allows_ime());
        assert!(LineInputState::new_multilingual("hello".into(), false).allows_ime());
        assert!(ed.is_all_selected());
        assert_eq!(ed.selected_text(), Some("EF4444"));

        // Cmd/Ctrl+C copies with `#` prefix when entire hex is selected (never leaks 'C' into buffer!)
        assert_eq!(
            ed.handle_key_parts("c", Some("c"), cmd_mods(), "#", 6, Some),
            LineKeyAction::Copy("#EF4444".into())
        );
        assert_eq!(ed.text, "EF4444");

        // Right arrow collapses selection to end; Left arrow moves cursor left by 1
        assert_eq!(
            ed.handle_key_parts("right", None, Modifiers::none(), "#", 6, Some),
            LineKeyAction::CursorMoved
        );
        assert!(!ed.has_selection());
        assert_eq!(ed.cursor, 6);
        ed.handle_key_parts("left", None, Modifiers::none(), "#", 6, Some);
        assert_eq!(ed.cursor, 5);

        // Shift+Left selects '4', Backspace deletes just that char, typing 'F' inserts at cursor
        let shift = Modifiers {
            shift: true,
            ..Modifiers::none()
        };
        ed.handle_key_parts("left", None, shift, "#", 6, Some);
        assert_eq!(ed.selected_text(), Some("4"));
        assert_eq!(
            ed.handle_key_parts("backspace", None, Modifiers::none(), "#", 6, Some),
            LineKeyAction::Edited
        );
        assert_eq!(ed.text, "EF444");
        assert_eq!(
            ed.handle_key_parts("f", Some("f"), Modifiers::none(), "#", 6, |c| {
                c.is_ascii_hexdigit().then(|| c.to_ascii_uppercase())
            }),
            LineKeyAction::Edited
        );
        assert_eq!(ed.text, "EF44F4");

        // Home moves to 0; Delete removes forward char 'E'
        ed.handle_key_parts("home", None, Modifiers::none(), "#", 6, Some);
        assert_eq!(ed.cursor, 0);
        assert_eq!(
            ed.handle_key_parts("delete", None, Modifiers::none(), "#", 6, Some),
            LineKeyAction::Edited
        );
        assert_eq!(ed.text, "F44F4");

        // Cmd/Ctrl+A selects all (never appends 'A'!), Cmd/Ctrl+X cuts all
        assert_eq!(
            ed.handle_key_parts("a", Some("a"), cmd_mods(), "#", 6, |c| {
                c.is_ascii_hexdigit().then(|| c.to_ascii_uppercase())
            }),
            LineKeyAction::CursorMoved
        );
        assert_eq!(ed.text, "F44F4");
        assert!(ed.is_all_selected());
        assert_eq!(
            ed.handle_key_parts("x", Some("x"), cmd_mods(), "#", 6, Some),
            LineKeyAction::Cut("#F44F4".into())
        );
        assert_eq!(ed.text, "");

        // Cmd/Ctrl+V requests paste
        assert_eq!(
            ed.handle_key_parts("v", Some("v"), cmd_mods(), "#", 6, Some),
            LineKeyAction::RequestPaste
        );
    }
}
