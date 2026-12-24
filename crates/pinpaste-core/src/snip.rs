use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::annotation::{
    AnnotationGeometry, AnnotationHandle, AnnotationId, AnnotationItem, AnnotationLayer,
    AnnotationStyle, AnnotationTool, MosaicEffect, MosaicShape, StrokePoint,
    constrain_point_square, normalize_signed_degrees, snap_point_45_deg, step_badge_radius,
};
use crate::color::{ColorFormat, Rgba8};
pub use crate::geometry::ResizeHandle;
use crate::geometry::{DisplayId, LogicalPoint, LogicalRect, MonitorInfo, PhysicalPoint, Vec2};

/// Raw BGRA8 pixel frame matching GPUI RenderImage byte order to avoid extra swizzles.
#[derive(Clone)]
pub struct BgraFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixels: Arc<[u8]>,
}

impl std::fmt::Debug for BgraFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BgraFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("stride", &self.stride)
            .field("bytes", &self.pixels.len())
            .finish()
    }
}

impl BgraFrame {
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Self {
        let mut bgra = vec![0u8; rgba.len()];
        for (src, dst) in rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(bgra.as_chunks_mut::<4>().0.iter_mut())
        {
            *dst = [src[2], src[1], src[0], src[3]];
        }
        Self {
            width,
            height,
            stride: width * 4,
            pixels: bgra.into(),
        }
    }

    pub fn to_rgba_vec(&self) -> Vec<u8> {
        let row_bytes = (self.width * 4) as usize;
        let total = row_bytes * self.height as usize;
        let mut rgba = vec![0u8; total];
        if self.stride as usize == row_bytes && self.pixels.len() >= total {
            for (src, dst) in self.pixels[..total]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
            {
                *dst = [src[2], src[1], src[0], src[3]];
            }
            return rgba;
        }
        for y in 0..self.height as usize {
            let s_start = y * self.stride as usize;
            let d_start = y * row_bytes;
            let s_row = &self.pixels[s_start..s_start + row_bytes];
            let d_row = &mut rgba[d_start..d_start + row_bytes];
            for (src, dst) in s_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(d_row.as_chunks_mut::<4>().0.iter_mut())
            {
                *dst = [src[2], src[1], src[0], src[3]];
            }
        }
        rgba
    }

    pub fn pixel_at(&self, x: u32, y: u32) -> Option<Rgba8> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y * self.stride + x * 4) as usize;
        let px = self.pixels.get(idx..idx + 4)?;
        Some(Rgba8::new(px[2], px[1], px[0], px[3]))
    }
}

#[derive(Debug, Clone)]
pub struct CapturedDisplay {
    pub monitor: MonitorInfo,
    pub frame: BgraFrame,
    pub mosaic_cache: Option<Arc<BgraFrame>>,
    pub blur_cache: Option<Arc<BgraFrame>>,
}

/// Win32 supplies one physical desktop. Preserve a common logical unit on
/// uniform-DPI desktops, but use physical pixels across mixed-DPI seams.
/// Native monitor descriptors used to create GPUI windows stay unchanged.
pub fn windows_snip_space(
    displays: &mut [CapturedDisplay],
    windows: &mut [DetectedElement],
) -> f32 {
    let first = displays.first().map_or(1., |d| d.monitor.scale_factor);
    let uniform = displays
        .iter()
        .all(|d| (d.monitor.scale_factor - first).abs() < 0.0001);
    let scale = if uniform { first.max(0.25) } else { 1. };
    for display in displays {
        let m = &mut display.monitor;
        let p = m.physical_bounds;
        m.logical_bounds = LogicalRect::new(
            p.x as f32 / scale,
            p.y as f32 / scale,
            p.width as f32 / scale,
            p.height as f32 / scale,
        );
        m.scale_factor = scale;
    }
    for window in windows {
        window.bounds_logical = window.bounds_logical.divided_by(scale);
    }
    scale
}

/// Convert the committed region back to the target Win32 window's DPI.
pub fn windows_pin_placement(
    monitors: &[MonitorInfo],
    selection: LogicalRect,
    source_scale: f32,
) -> (Option<MonitorInfo>, LogicalRect, f32) {
    let center = LogicalPoint::new(
        selection.x + selection.width * 0.5,
        selection.y + selection.height * 0.5,
    );
    // The snip grid is global. Restore the destination monitor's
    // native point units only after locating the physical center.
    let physical = LogicalPoint::new(center.x * source_scale, center.y * source_scale);
    let target = monitors
        .iter()
        .find(|m| {
            let p = m.physical_bounds;
            LogicalRect::new(p.x as f32, p.y as f32, p.width as f32, p.height as f32)
                .contains(physical)
        })
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .cloned();
    let scale = target.as_ref().map_or(source_scale, |m| m.scale_factor);
    (target, selection.divided_by(scale / source_scale), scale)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DetectedKind {
    Window { pid: u32, title: String },
    UiControl { role: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedElement {
    pub bounds_logical: LogicalRect,
    pub display_id: DisplayId,
    pub z_order: i32,
    pub kind: DetectedKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnipPhase {
    HoverDetect,
    DragSelecting,
    Editing,
    Committing,
}

/// Hit test the 8 resize handles (4 corners first, then 4 edges) of an active selection rect.
///
/// They reach `outside` points outwards and `inside` points inwards, though never more than a
/// quarter of the way across. Even a selection around one line of text has room to work in.
pub fn hit_test_resize_handle(
    rect: LogicalRect,
    pos: LogicalPoint,
    outside: f32,
    inside: f32,
) -> Option<ResizeHandle> {
    let within_x = pos.x >= rect.x - outside && pos.x <= rect.right() + outside;
    let within_y = pos.y >= rect.y - outside && pos.y <= rect.bottom() + outside;
    if !within_x || !within_y {
        return None;
    }
    let inside_x = inside.min(rect.width * 0.25);
    let inside_y = inside.min(rect.height * 0.25);
    let near_left = pos.x <= rect.x + inside_x;
    let near_right = pos.x >= rect.right() - inside_x;
    let near_top = pos.y <= rect.y + inside_y;
    let near_bottom = pos.y >= rect.bottom() - inside_y;

    if near_left && near_top {
        return Some(ResizeHandle::NorthWest);
    }
    if near_right && near_top {
        return Some(ResizeHandle::NorthEast);
    }
    if near_left && near_bottom {
        return Some(ResizeHandle::SouthWest);
    }
    if near_right && near_bottom {
        return Some(ResizeHandle::SouthEast);
    }
    if near_top {
        return Some(ResizeHandle::North);
    }
    if near_bottom {
        return Some(ResizeHandle::South);
    }
    if near_left {
        return Some(ResizeHandle::West);
    }
    if near_right {
        return Some(ResizeHandle::East);
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnipDragMode {
    NewSelection,
    MoveSelection,
    ResizeSelection(ResizeHandle),
    DrawAnnotation,
    MoveAnnotation,
    TransformAnnotation(AnnotationHandle),
    EraseAnnotation,
}

#[derive(Debug, Clone)]
pub struct TextDraft {
    /// Origin relative to the active selection top-left in logical pixels.
    pub origin: Vec2,
    pub content: String,
    /// Current caret UTF-8 byte offset inside `content` (always on a valid char boundary).
    pub cursor: usize,
    /// Optional selection anchor UTF-8 byte offset (`Some(a)` with `a != cursor` selects `min..max`).
    pub selection_anchor: Option<usize>,
    /// Preferred visual character column preserved across consecutive Up/Down moves (VSCode-style).
    pub preferred_col: Option<usize>,
    /// Active IME preedit/composition text inserted visually at `cursor` before confirmation.
    pub marked_text: Option<String>,
    pub bold: bool,
    pub italic: bool,
    /// When re-editing an existing `Text` annotation in place, tracks its `AnnotationId` and snapshot.
    pub editing_item: Option<AnnotationItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    Word,
    Cjk,
    Punctuation,
}

fn classify_char(ch: char) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Whitespace
    } else if ch.is_ascii_alphanumeric() || ch == '_' {
        CharClass::Word
    } else if !ch.is_ascii() && ch.is_alphanumeric() {
        CharClass::Cjk
    } else {
        CharClass::Punctuation
    }
}

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut pos = idx.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let pos = clamp_char_boundary(s, idx);
    s[..pos].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let pos = clamp_char_boundary(s, idx);
    s[pos..]
        .chars()
        .next()
        .map_or(s.len(), |ch| pos + ch.len_utf8())
}

fn line_bounds_at(s: &str, idx: usize) -> (usize, usize) {
    let pos = clamp_char_boundary(s, idx);
    let start = s[..pos].rfind('\n').map_or(0, |i| i + 1);
    let end = s[pos..].find('\n').map_or(s.len(), |rel| pos + rel);
    (start, end)
}

impl TextDraft {
    pub fn new(
        origin: Vec2,
        content: String,
        bold: bool,
        italic: bool,
        editing_item: Option<AnnotationItem>,
    ) -> Self {
        let cursor = content.len();
        Self {
            origin,
            content,
            cursor,
            selection_anchor: None,
            preferred_col: None,
            marked_text: None,
            bold,
            italic,
            editing_item,
        }
    }

    pub fn normalized_cursor(&self) -> usize {
        clamp_char_boundary(&self.content, self.cursor)
    }

    /// Sorted non-empty UTF-8 byte range `(start, end)` when text is selected.
    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = clamp_char_boundary(&self.content, self.selection_anchor?);
        let cur = self.normalized_cursor();
        if anchor == cur {
            None
        } else {
            Some((anchor.min(cur), anchor.max(cur)))
        }
    }

    pub fn selected_text(&self) -> Option<&str> {
        let (s, e) = self.selection_range()?;
        self.content.get(s..e)
    }

    /// Build the live display string with any active IME `marked_text` spliced right at `cursor`.
    /// Returns `(full_text, caret_byte_in_full, marked_byte_range, selection_byte_range)`.
    #[allow(clippy::type_complexity)]
    pub fn display_snapshot(
        &self,
    ) -> (
        String,
        usize,
        Option<(usize, usize)>,
        Option<(usize, usize)>,
    ) {
        let cur = self.normalized_cursor();
        if let Some(ref m) = self.marked_text
            && !m.is_empty()
        {
            let mut full = String::with_capacity(self.content.len() + m.len());
            full.push_str(&self.content[..cur]);
            full.push_str(m);
            full.push_str(&self.content[cur..]);
            let end = cur + m.len();
            return (full, end, Some((cur, end)), None);
        }
        (self.content.clone(), cur, None, self.selection_range())
    }

    /// Compute `(line_index, byte_offset_in_line)` for any byte offset in `text`.
    pub fn line_col_in_text(text: &str, byte_offset: usize) -> (usize, usize) {
        let pos = clamp_char_boundary(text, byte_offset);
        let before = &text[..pos];
        let line_idx = before.bytes().filter(|&b| b == b'\n').count();
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        (line_idx, pos - line_start)
    }

    pub fn utf8_to_utf16(text: &str, utf8_idx: usize) -> usize {
        let pos = clamp_char_boundary(text, utf8_idx);
        text[..pos].encode_utf16().count()
    }

    pub fn utf16_to_utf8(text: &str, utf16_idx: usize) -> usize {
        let mut acc = 0usize;
        for (byte_i, ch) in text.char_indices() {
            if acc >= utf16_idx {
                return byte_i;
            }
            acc += ch.len_utf16();
        }
        text.len()
    }

    pub fn set_content(&mut self, text: String) {
        self.cursor = text.len();
        self.content = text;
        self.selection_anchor = None;
        self.preferred_col = None;
        self.marked_text = None;
    }

    pub fn delete_selection(&mut self) -> bool {
        let Some((s, e)) = self.selection_range() else {
            self.selection_anchor = None;
            return false;
        };
        self.content.replace_range(s..e, "");
        self.cursor = s;
        self.selection_anchor = None;
        self.preferred_col = None;
        true
    }

    pub fn insert_str(&mut self, raw: &str) {
        self.marked_text = None;
        self.delete_selection();
        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
        let cur = self.normalized_cursor();
        self.content.insert_str(cur, &normalized);
        self.cursor = cur + normalized.len();
        self.selection_anchor = None;
        self.preferred_col = None;
    }

    /// Commit any active IME `marked_text` right at `cursor`.
    pub fn commit_marked(&mut self) {
        if let Some(m) = self.marked_text.take()
            && !m.is_empty()
        {
            self.insert_str(&m);
        }
    }

    /// Replace a UTF-16 range (or current selection/cursor when `None`) with committed text.
    pub fn replace_utf16_range(&mut self, utf16_range: Option<(usize, usize)>, raw: &str) {
        let had_marked = self.marked_text.take();
        if let Some((u_start, u_end)) = utf16_range {
            let cur = self.normalized_cursor();
            let marked_len_u16 = had_marked
                .as_deref()
                .map_or(0, |m| m.encode_utf16().count());
            let cur_u16 = Self::utf8_to_utf16(&self.content, cur);
            // If OS requests replacing the marked range itself, simply insert at `cursor`.
            if marked_len_u16 > 0 && u_start == cur_u16 && u_end == cur_u16 + marked_len_u16 {
                self.insert_str(raw);
                return;
            }
            // Adjust offsets past the transient marked slice back into `content` UTF-16 space.
            let adj = |u: usize| {
                if marked_len_u16 > 0 && u > cur_u16 {
                    u.saturating_sub(marked_len_u16).max(cur_u16)
                } else {
                    u
                }
            };
            let s = Self::utf16_to_utf8(&self.content, adj(u_start));
            let e = Self::utf16_to_utf8(&self.content, adj(u_end));
            let (lo, hi) = (s.min(e), s.max(e));
            let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
            self.content.replace_range(lo..hi, &normalized);
            self.cursor = lo + normalized.len();
            self.selection_anchor = None;
            self.preferred_col = None;
        } else {
            self.insert_str(raw);
        }
    }

    /// Update active IME preedit `marked_text` at `cursor` (or replacing an explicit UTF-16 range).
    pub fn replace_and_mark_utf16_range(
        &mut self,
        utf16_range: Option<(usize, usize)>,
        new_marked: &str,
    ) {
        if let Some((u_start, u_end)) = utf16_range {
            let had_marked = self.marked_text.take();
            let cur = self.normalized_cursor();
            let marked_len_u16 = had_marked
                .as_deref()
                .map_or(0, |m| m.encode_utf16().count());
            let cur_u16 = Self::utf8_to_utf16(&self.content, cur);
            if !(marked_len_u16 > 0 && u_start == cur_u16 && u_end == cur_u16 + marked_len_u16) {
                let adj = |u: usize| {
                    if marked_len_u16 > 0 && u > cur_u16 {
                        u.saturating_sub(marked_len_u16).max(cur_u16)
                    } else {
                        u
                    }
                };
                let s = Self::utf16_to_utf8(&self.content, adj(u_start));
                let e = Self::utf16_to_utf8(&self.content, adj(u_end));
                let (lo, hi) = (s.min(e), s.max(e));
                if lo < hi {
                    self.content.replace_range(lo..hi, "");
                }
                self.cursor = lo;
                self.selection_anchor = None;
            }
        } else if !new_marked.is_empty() {
            self.delete_selection();
        }
        self.marked_text = if new_marked.is_empty() {
            None
        } else {
            Some(new_marked.to_string())
        };
        self.preferred_col = None;
    }

    fn apply_move(&mut self, target: usize, extend: bool, clear_preferred_col: bool) {
        let cur = self.normalized_cursor();
        let next = clamp_char_boundary(&self.content, target);
        if extend {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(cur);
            }
            self.cursor = next;
            if self.selection_anchor == Some(self.cursor) {
                self.selection_anchor = None;
            }
        } else {
            self.cursor = next;
            self.selection_anchor = None;
        }
        if clear_preferred_col {
            self.preferred_col = None;
        }
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && let Some((s, _)) = self.selection_range() {
            self.apply_move(s, false, true);
            return;
        }
        let target = prev_char_boundary(&self.content, self.normalized_cursor());
        self.apply_move(target, extend, true);
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && let Some((_, e)) = self.selection_range() {
            self.apply_move(e, false, true);
            return;
        }
        let target = next_char_boundary(&self.content, self.normalized_cursor());
        self.apply_move(target, extend, true);
    }

    fn word_boundary_left(&self, from: usize) -> usize {
        let mut pos = clamp_char_boundary(&self.content, from);
        if pos == 0 {
            return 0;
        }
        // Step across a single newline if sitting right after one (VSCode word-left rule).
        if self.content[..pos].ends_with('\n') {
            return pos - 1;
        }
        // Skip horizontal whitespace on the current line.
        while pos > 0 {
            let p = prev_char_boundary(&self.content, pos);
            let ch = self.content[p..pos].chars().next().unwrap();
            if ch == '\n' || !ch.is_whitespace() {
                break;
            }
            pos = p;
        }
        if pos == 0 || self.content[..pos].ends_with('\n') {
            return pos;
        }
        let p = prev_char_boundary(&self.content, pos);
        let target_class = classify_char(self.content[p..pos].chars().next().unwrap());
        pos = p;
        while pos > 0 {
            let p2 = prev_char_boundary(&self.content, pos);
            let ch = self.content[p2..pos].chars().next().unwrap();
            if ch == '\n' || classify_char(ch) != target_class {
                break;
            }
            pos = p2;
        }
        pos
    }

    fn word_boundary_right(&self, from: usize) -> usize {
        let mut pos = clamp_char_boundary(&self.content, from);
        let len = self.content.len();
        if pos >= len {
            return len;
        }
        if self.content[pos..].starts_with('\n') {
            return pos + 1;
        }
        // Skip horizontal whitespace on the current line.
        while pos < len {
            let ch = self.content[pos..].chars().next().unwrap();
            if ch == '\n' || !ch.is_whitespace() {
                break;
            }
            pos += ch.len_utf8();
        }
        if pos >= len || self.content[pos..].starts_with('\n') {
            return pos;
        }
        let first = self.content[pos..].chars().next().unwrap();
        let target_class = classify_char(first);
        pos += first.len_utf8();
        while pos < len {
            let ch = self.content[pos..].chars().next().unwrap();
            if ch == '\n' || classify_char(ch) != target_class {
                break;
            }
            pos += ch.len_utf8();
        }
        pos
    }

    pub fn move_word_left(&mut self, extend: bool) {
        let target = self.word_boundary_left(self.normalized_cursor());
        self.apply_move(target, extend, true);
    }

    pub fn move_word_right(&mut self, extend: bool) {
        let target = self.word_boundary_right(self.normalized_cursor());
        self.apply_move(target, extend, true);
    }

    pub fn move_line_start(&mut self, extend: bool) {
        let (start, _) = line_bounds_at(&self.content, self.normalized_cursor());
        self.apply_move(start, extend, true);
    }

    pub fn move_line_end(&mut self, extend: bool) {
        let (_, end) = line_bounds_at(&self.content, self.normalized_cursor());
        self.apply_move(end, extend, true);
    }

    pub fn move_doc_start(&mut self, extend: bool) {
        self.apply_move(0, extend, true);
    }

    pub fn move_doc_end(&mut self, extend: bool) {
        self.apply_move(self.content.len(), extend, true);
    }

    pub fn move_up(&mut self, extend: bool) {
        let cur = if !extend && let Some((s, _)) = self.selection_range() {
            s
        } else {
            self.normalized_cursor()
        };
        let (line_start, _) = line_bounds_at(&self.content, cur);
        let col_chars = self.content[line_start..cur].chars().count();
        let target_col = self.preferred_col.unwrap_or(col_chars);
        if line_start == 0 {
            self.apply_move(0, extend, true);
            return;
        }
        let prev_line_end = line_start - 1;
        let (prev_line_start, _) = line_bounds_at(&self.content, prev_line_end);
        let prev_line = &self.content[prev_line_start..prev_line_end];
        let byte_in_line = prev_line
            .char_indices()
            .nth(target_col)
            .map_or(prev_line.len(), |(i, _)| i);
        self.preferred_col = Some(target_col);
        self.apply_move(prev_line_start + byte_in_line, extend, false);
    }

    pub fn move_down(&mut self, extend: bool) {
        let cur = if !extend && let Some((_, e)) = self.selection_range() {
            e
        } else {
            self.normalized_cursor()
        };
        let (line_start, line_end) = line_bounds_at(&self.content, cur);
        let col_chars = self.content[line_start..cur].chars().count();
        let target_col = self.preferred_col.unwrap_or(col_chars);
        if line_end >= self.content.len() {
            self.apply_move(self.content.len(), extend, true);
            return;
        }
        let next_line_start = line_end + 1;
        let (_, next_line_end) = line_bounds_at(&self.content, next_line_start);
        let next_line = &self.content[next_line_start..next_line_end];
        let byte_in_line = next_line
            .char_indices()
            .nth(target_col)
            .map_or(next_line.len(), |(i, _)| i);
        self.preferred_col = Some(target_col);
        self.apply_move(next_line_start + byte_in_line, extend, false);
    }

    pub fn select_all(&mut self) {
        if self.content.is_empty() {
            self.cursor = 0;
            self.selection_anchor = None;
        } else {
            self.selection_anchor = Some(0);
            self.cursor = self.content.len();
        }
        self.preferred_col = None;
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        let cur = self.normalized_cursor();
        if cur == 0 {
            return;
        }
        let prev = prev_char_boundary(&self.content, cur);
        self.content.replace_range(prev..cur, "");
        self.cursor = prev;
        self.preferred_col = None;
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection() {
            return;
        }
        let cur = self.normalized_cursor();
        if cur >= self.content.len() {
            return;
        }
        let next = next_char_boundary(&self.content, cur);
        self.content.replace_range(cur..next, "");
        self.preferred_col = None;
    }

    pub fn delete_word_backward(&mut self) {
        if self.delete_selection() {
            return;
        }
        let cur = self.normalized_cursor();
        let start = self.word_boundary_left(cur);
        if start < cur {
            self.content.replace_range(start..cur, "");
            self.cursor = start;
            self.preferred_col = None;
        }
    }

    pub fn delete_word_forward(&mut self) {
        if self.delete_selection() {
            return;
        }
        let cur = self.normalized_cursor();
        let end = self.word_boundary_right(cur);
        if cur < end {
            self.content.replace_range(cur..end, "");
            self.preferred_col = None;
        }
    }

    pub fn delete_to_line_start(&mut self) {
        if self.delete_selection() {
            return;
        }
        let cur = self.normalized_cursor();
        let (start, _) = line_bounds_at(&self.content, cur);
        if start < cur {
            self.content.replace_range(start..cur, "");
            self.cursor = start;
            self.preferred_col = None;
        }
    }

    pub fn delete_to_line_end(&mut self) {
        if self.delete_selection() {
            return;
        }
        let cur = self.normalized_cursor();
        let (_, end) = line_bounds_at(&self.content, cur);
        if cur < end {
            self.content.replace_range(cur..end, "");
            self.preferred_col = None;
        }
    }
}

#[derive(Debug, Clone)]
pub struct SnipSession {
    pub id: u64,
    pub phase: SnipPhase,
    pub displays: HashMap<DisplayId, CapturedDisplay>,
    pub detected_windows: Vec<DetectedElement>,
    pub active_hover_rect: Option<LogicalRect>,
    pub snap_to_windows: bool,
    /// What the user wants of new redactions, see `AnnotationStyle::mosaic_from_original`.
    pub mosaic_from_original: bool,
    hovered_control: Option<HoveredControl>,
    pub selection: Option<LogicalRect>,
    pub drag_anchor: Option<LogicalPoint>,
    pub drag_mode: Option<SnipDragMode>,
    pub move_initial_selection: Option<LogicalRect>,
    pub cursor_pos: LogicalPoint,
    pub color_format: ColorFormat,
    pub active_tool: Option<AnnotationTool>,
    pub current_style: AnnotationStyle,
    /// Independent per-tool annotation styles remembered across tool switches & restarts.
    pub tool_styles: BTreeMap<String, AnnotationStyle>,
    /// Independent per-tool remembered custom color-wheel palettes (MRU, up to 8 each).
    pub tool_custom_colors: BTreeMap<String, Vec<Rgba8>>,
    /// Next badge number dropped by `AnnotationTool::StepNumber` (`1..=99`).
    pub step_counter: u32,
    pub text_bold: bool,
    pub text_draft: Option<TextDraft>,
    pub polyline_building: bool,
    /// Shared across all per-display overlays so releasing Space or losing window focus on ANY
    /// monitor clears Space-pan cleanly without getting stuck on a sibling display.
    pub space_pressed: bool,
    /// Coalesces continuous scrubber / color-wheel drag updates into a single Undo command.
    pub style_coalesce_active: bool,
    pub moving_annotation_before: Option<AnnotationItem>,
    /// Most recently authored item in the active tool so immediate toolbar tweaks live-restyle
    /// even rapid freehand/mosaic/step strokes without cluttering the canvas with selection handles.
    pub last_authored_id: Option<AnnotationId>,
    pub annotations: AnnotationLayer,
}

#[derive(Clone, Copy, Debug)]
struct HoveredControl {
    parent: Option<(u32, LogicalRect)>,
    rect: LogicalRect,
}

impl SnipSession {
    pub fn new(
        id: u64,
        captured: Vec<CapturedDisplay>,
        detected_windows: Vec<DetectedElement>,
    ) -> Self {
        Self::new_with_tool_styles(id, captured, detected_windows, BTreeMap::new())
    }

    pub fn new_with_tool_styles(
        id: u64,
        captured: Vec<CapturedDisplay>,
        detected_windows: Vec<DetectedElement>,
        tool_styles: BTreeMap<String, AnnotationStyle>,
    ) -> Self {
        let displays = captured.into_iter().map(|d| (d.monitor.id, d)).collect();
        let initial_style = tool_styles
            .get(AnnotationTool::Rect.config_key())
            .copied()
            .unwrap_or_else(|| AnnotationStyle::default_for_tool(AnnotationTool::Rect));
        let text_bold = tool_styles
            .get(AnnotationTool::Text.config_key())
            .map(|s| s.text_bold)
            .unwrap_or(true);
        Self {
            id,
            phase: SnipPhase::HoverDetect,
            displays,
            detected_windows,
            active_hover_rect: None,
            snap_to_windows: true,
            mosaic_from_original: false,
            hovered_control: None,
            selection: None,
            drag_anchor: None,
            drag_mode: None,
            move_initial_selection: None,
            cursor_pos: LogicalPoint::default(),
            color_format: ColorFormat::Hex,
            active_tool: None,
            current_style: initial_style,
            tool_styles,
            tool_custom_colors: BTreeMap::new(),
            step_counter: 1,
            text_bold,
            text_draft: None,
            polyline_building: false,
            space_pressed: false,
            style_coalesce_active: false,
            moving_annotation_before: None,
            last_authored_id: None,
            annotations: AnnotationLayer::default(),
        }
    }

    pub fn with_tool_custom_colors(
        mut self,
        tool_custom_colors: BTreeMap<String, Vec<Rgba8>>,
    ) -> Self {
        self.tool_custom_colors = tool_custom_colors;
        self
    }

    pub fn custom_colors_for_tool(&self, tool: AnnotationTool) -> Vec<Rgba8> {
        self.tool_custom_colors
            .get(tool.config_key())
            .cloned()
            .unwrap_or_default()
    }

    pub fn record_custom_color(&mut self, tool: AnnotationTool, color: Rgba8) {
        if !tool.has_persistent_style() {
            return;
        }
        let list = self
            .tool_custom_colors
            .entry(tool.config_key().into())
            .or_default();
        list.retain(|&c| c != color);
        list.insert(0, color);
        list.truncate(8);
    }

    pub fn style_for_tool(&self, tool: AnnotationTool) -> AnnotationStyle {
        self.tool_styles
            .get(tool.config_key())
            .copied()
            .unwrap_or_else(|| AnnotationStyle::default_for_tool(tool))
    }

    pub fn is_editing_text(&self) -> bool {
        self.text_draft.is_some()
    }

    /// Save the outgoing tool's style into `tool_styles` and restore the incoming tool's
    /// independent style so Brush, Highlighter, Rect, Arrow, Text, Spotlight never overwrite each other.
    pub fn set_active_tool(&mut self, tool: Option<AnnotationTool>) {
        self.commit_text_draft();
        self.commit_polyline_draft();
        self.annotations.selected_id = None;
        self.last_authored_id = None;

        if let Some(prev) = self.active_tool
            && prev.has_persistent_style()
        {
            self.tool_styles
                .insert(prev.config_key().into(), self.current_style);
        }

        if self.active_tool == tool {
            self.active_tool = None;
        } else {
            self.active_tool = tool;
            if let Some(next) = tool
                && next.has_persistent_style()
            {
                self.current_style = self.style_for_tool(next);
                if next == AnnotationTool::Text {
                    self.text_bold = self.current_style.text_bold;
                }
            }
        }
    }

    /// Take up the mosaic tool with `effect`, switch it over to `effect`, or put it down if that is
    /// what it already does.
    pub fn toggle_redaction(&mut self, effect: MosaicEffect) {
        let active = self.active_tool == Some(AnnotationTool::Mosaic);
        if !active || self.current_style.mosaic_effect == effect {
            self.set_active_tool(Some(AnnotationTool::Mosaic));
        }
        if self.active_tool.is_some() {
            self.update_active_style(|style| style.mosaic_effect = effect);
        }
    }

    fn register_authored_item(&mut self, id: AnnotationId, tool: AnnotationTool) {
        self.last_authored_id = Some(id);
        if tool.selects_after_draw() {
            self.annotations.selected_id = Some(id);
        } else {
            self.annotations.selected_id = None;
        }
    }

    /// Mutate the active tool's style, persist it into `tool_styles`, sync any active text or
    /// multi-vertex polyline draft live, and restyle the currently selected or just-authored item!
    pub fn update_active_style(&mut self, f: impl FnOnce(&mut AnnotationStyle)) {
        f(&mut self.current_style);
        if let Some(ref mut td) = self.text_draft {
            self.text_bold = self.current_style.text_bold;
            td.bold = self.current_style.text_bold;
            td.italic = self.current_style.text_italic;
        }
        if let Some(ref mut draft) = self.annotations.draft {
            let next = self.current_style;
            draft.apply_style_sync(next);
        }
        if let Some(tool) = self.active_tool {
            if tool.has_persistent_style() {
                self.tool_styles
                    .insert(tool.config_key().into(), self.current_style);
            }
            if tool == AnnotationTool::Text {
                self.text_bold = self.current_style.text_bold;
            }
            if self.text_draft.is_none()
                && let Some(target_id) = self.annotations.selected_id
            {
                let matches_context = self
                    .annotations
                    .items
                    .iter()
                    .find(|i| i.id == target_id)
                    .is_some_and(|item| tool == AnnotationTool::Select || item.tool_kind() == tool);
                if matches_context {
                    let updated = self.current_style;
                    self.restyle_annotation_by_id(target_id, |st| *st = updated);
                }
            }
        }
    }

    /// Snapshot current `tool_styles` (including the currently active tool) for atomic persistence.
    pub fn export_tool_styles(&self) -> BTreeMap<String, AnnotationStyle> {
        let mut map = self.tool_styles.clone();
        if let Some(tool) = self.active_tool
            && tool.has_persistent_style()
        {
            map.insert(tool.config_key().into(), self.current_style);
        }
        map
    }

    /// Commit any multi-vertex polyline currently being constructed.
    pub fn commit_polyline_draft(&mut self) {
        if !self.polyline_building {
            return;
        }
        self.polyline_building = false;
        if let Some(mut draft) = self.annotations.draft.take() {
            if let AnnotationGeometry::Polyline { ref mut points } = draft.geometry {
                if points.len() >= 3 {
                    points.pop();
                }
                let mut deduped: Vec<Vec2> = Vec::with_capacity(points.len());
                for p in points.drain(..) {
                    if deduped
                        .last()
                        .is_none_or(|prev| (prev.x - p.x).hypot(prev.y - p.y) >= 1.5)
                    {
                        deduped.push(p);
                    }
                }
                *points = deduped;
            }
            if is_non_trivial_annotation(&draft) {
                let id = self.annotations.push_item(draft);
                self.register_authored_item(id, AnnotationTool::Polyline);
            }
        }
    }

    /// Remove the last placed vertex while actively constructing a multi-vertex `Polyline`
    /// (`Backspace` / `Delete`), or cancel the draft when only the initial anchor remains.
    pub fn undo_last_polyline_vertex(&mut self) -> bool {
        if !self.polyline_building {
            return false;
        }
        let Some(ref mut draft) = self.annotations.draft else {
            self.polyline_building = false;
            return false;
        };
        if let AnnotationGeometry::Polyline { ref mut points } = draft.geometry {
            if points.len() >= 3 {
                let live_cursor = points.pop().unwrap();
                points.pop();
                points.push(live_cursor);
                return true;
            }
            self.polyline_building = false;
            self.annotations.draft = None;
            return true;
        }
        false
    }

    /// Delete the currently selected annotation (and clear any active inline re-edit draft for it),
    /// undoable via `Cmd/Ctrl+Z`.
    pub fn delete_selected_annotation(&mut self) -> bool {
        if let Some(id) = self.annotations.selected_id {
            if self
                .text_draft
                .as_ref()
                .and_then(|td| td.editing_item.as_ref())
                .is_some_and(|ed| ed.id == id)
            {
                self.text_draft = None;
            }
            if self.last_authored_id == Some(id) {
                self.last_authored_id = None;
            }
            let removed = self.annotations.remove_by_id(id);
            if removed {
                self.sync_step_counter_after_layer_mutation();
            }
            removed
        } else {
            false
        }
    }

    /// Synchronize `step_counter` with remaining `StepNumber` items after Undo / Redo / Delete / Clear.
    pub fn sync_step_counter_after_layer_mutation(&mut self) {
        self.step_counter = self.annotations.next_step_number();
    }

    /// Undo the last committed annotation command and keep `step_counter` & `current_style` synced.
    pub fn undo_committed_annotation(&mut self) -> bool {
        self.style_coalesce_active = false;
        let had_steps = self
            .annotations
            .items
            .iter()
            .any(|i| matches!(i.geometry, AnnotationGeometry::StepNumber { .. }));
        if !self.annotations.undo() {
            return false;
        }
        let has_steps_now = self
            .annotations
            .items
            .iter()
            .any(|i| matches!(i.geometry, AnnotationGeometry::StepNumber { .. }));
        if had_steps || has_steps_now {
            self.sync_step_counter_after_layer_mutation();
        }
        if let Some(lid) = self.last_authored_id
            && !self.annotations.items.iter().any(|i| i.id == lid)
        {
            self.last_authored_id = None;
        }
        if let Some(sid) = self.annotations.selected_id
            && let Some(item) = self.annotations.items.iter().find(|i| i.id == sid)
        {
            self.current_style = item.style;
        }
        true
    }

    /// Redo the last undone annotation command and keep `step_counter` & `current_style` synced.
    pub fn redo_committed_annotation(&mut self) -> bool {
        self.style_coalesce_active = false;
        if !self.annotations.redo() {
            return false;
        }
        if self
            .annotations
            .items
            .iter()
            .any(|i| matches!(i.geometry, AnnotationGeometry::StepNumber { .. }))
        {
            self.sync_step_counter_after_layer_mutation();
        }
        if let Some(sid) = self.annotations.selected_id
            && let Some(item) = self.annotations.items.iter().find(|i| i.id == sid)
        {
            self.current_style = item.style;
        }
        true
    }

    /// Restyle an annotation by id (syncing geometry-backed properties like corner radius,
    /// arrow head size, step radius, and live Blur <-> Pixelate conversion).
    pub fn restyle_annotation_by_id(
        &mut self,
        id: AnnotationId,
        f: impl FnOnce(&mut AnnotationStyle),
    ) {
        if let Some(before) = self.annotations.items.iter().find(|i| i.id == id).cloned() {
            let mut after = before.clone();
            let mut next_style = after.style;
            f(&mut next_style);
            after.apply_style_sync(next_style);
            let coalesce = self.style_coalesce_active;
            self.annotations
                .commit_modify_with_coalesce(id, before, after, coalesce);
        }
    }

    /// Restyle the currently selected annotation (syncing geometry-backed properties like corner
    /// radius, arrow head size, step radius, and live Blur <-> Pixelate conversion).
    pub fn restyle_selected_annotation(&mut self, f: impl FnOnce(&mut AnnotationStyle)) {
        let Some(id) = self.annotations.selected_id else {
            return;
        };
        self.restyle_annotation_by_id(id, f);
    }

    /// Set the selected annotation's rotation angle in degrees (undoable via Cmd/Ctrl+Z,
    /// and live-synced with any active `TextDraft` re-editing that item!).
    pub fn set_selected_rotation_deg(&mut self, deg: f32) {
        let Some(id) = self.annotations.selected_id else {
            return;
        };
        let rad = normalize_signed_degrees(deg).to_radians();
        if let Some(ref mut td) = self.text_draft
            && let Some(ref mut ed) = td.editing_item
            && ed.id == id
        {
            ed.rotation_rad = rad;
        }
        if let Some(before) = self.annotations.items.iter().find(|i| i.id == id).cloned() {
            if !before.supports_rotation() {
                return;
            }
            let mut after = before.clone();
            after.rotation_rad = rad;
            let coalesce = self.style_coalesce_active;
            self.annotations
                .commit_modify_with_coalesce(id, before, after, coalesce);
        }
    }

    /// Update the numeric badge value of a selected `StepNumber` annotation (undoable).
    pub fn set_selected_step_number(&mut self, num: u32) {
        let Some(id) = self.annotations.selected_id else {
            return;
        };
        if let Some(before) = self.annotations.items.iter().find(|i| i.id == id).cloned() {
            let mut after = before.clone();
            if let AnnotationGeometry::StepNumber { ref mut number, .. } = after.geometry {
                *number = num.clamp(1, 99);
                let coalesce = self.style_coalesce_active;
                self.annotations
                    .commit_modify_with_coalesce(id, before, after, coalesce);
            }
        }
    }

    /// Deterministically pick a single monitor to own the floating toolbar for `selection`
    /// (never duplicating on monitor seams and never disappearing when panned partially off-screen
    /// or into an L-shaped dual-monitor dead zone!).
    pub fn toolbar_owner_display(&self) -> Option<DisplayId> {
        let sel = self.selection?;
        let anchor = LogicalPoint::new(sel.right() - 1.0, sel.bottom() - 1.0);
        self.owner_display_for_point_or_rect(anchor, sel)
    }

    /// Deterministically pick a single monitor to own the top-left dimension badge for `rect`.
    pub fn badge_owner_display(&self, rect: LogicalRect) -> Option<DisplayId> {
        let anchor = LogicalPoint::new(rect.x + 0.5, rect.y + 0.5);
        self.owner_display_for_point_or_rect(anchor, rect)
    }

    fn owner_display_for_point_or_rect(
        &self,
        anchor: LogicalPoint,
        rect: LogicalRect,
    ) -> Option<DisplayId> {
        // Half-open containment `[x, right) x [y, bottom)` guarantees <= 1 owner even on exact seams.
        let mut ids: Vec<DisplayId> = self.displays.keys().copied().collect();
        ids.sort_by_key(|d| d.0);
        for id in &ids {
            let b = self.displays[id].monitor.logical_bounds;
            if anchor.x >= b.x && anchor.x < b.right() && anchor.y >= b.y && anchor.y < b.bottom() {
                return Some(*id);
            }
        }
        // Fallback 1: monitor with largest intersection area with `rect`.
        let best_overlap = ids
            .iter()
            .filter_map(|id| {
                let inter = rect.intersect(self.displays[id].monitor.logical_bounds)?;
                Some((*id, inter.width * inter.height))
            })
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(id, _)| id);
        if best_overlap.is_some() {
            return best_overlap;
        }
        // Fallback 2: nearest monitor center.
        let rc = LogicalPoint::new(rect.x + rect.width * 0.5, rect.y + rect.height * 0.5);
        ids.into_iter().min_by(|a, b| {
            let ma = self.displays[a].monitor.logical_bounds;
            let mb = self.displays[b].monitor.logical_bounds;
            let da = (ma.x + ma.width * 0.5 - rc.x).hypot(ma.y + ma.height * 0.5 - rc.y);
            let db = (mb.x + mb.width * 0.5 - rc.x).hypot(mb.y + mb.height * 0.5 - rc.y);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
    }

    /// Maximum `scale_factor` across all monitors intersecting `rect` — matching
    /// `OffscreenCompositor::crop_displays` output pixel dimensions 1:1 on mixed-DPI setups!
    pub fn effective_scale_for_rect(&self, rect: LogicalRect) -> f32 {
        let mut max_scale = 0.0_f32;
        for disp in self.displays.values() {
            if rect.intersect(disp.monitor.logical_bounds).is_some() {
                max_scale = max_scale.max(disp.monitor.scale_factor);
            }
        }
        if max_scale > 0.0 {
            max_scale
        } else {
            self.displays
                .values()
                .next()
                .map_or(1.0, |d| d.monitor.scale_factor.max(1.0))
        }
    }

    /// Pixel size of the image `OffscreenCompositor::crop_displays` produces for `rect`.
    pub fn export_size_for_rect(&self, rect: LogicalRect) -> (u32, u32) {
        let mut touched = self
            .displays
            .values()
            .map(|d| &d.monitor)
            .filter(|m| rect.intersect(m.logical_bounds).is_some());
        if let (Some(monitor), None) = (touched.next(), touched.next())
            && rect.x >= monitor.logical_bounds.x
            && rect.y >= monitor.logical_bounds.y
            && rect.right() <= monitor.logical_bounds.right()
            && rect.bottom() <= monitor.logical_bounds.bottom()
        {
            return monitor
                .logical_rect_to_local_physical(rect)
                .map_or((0, 0), |r| (r.width, r.height));
        }
        let scale = self.effective_scale_for_rect(rect);
        (
            (rect.width * scale).round() as u32,
            (rect.height * scale).round() as u32,
        )
    }

    /// Return `(pid, window_bounds)` of the topmost detected application window containing `pos`,
    /// used to query `AXUIElementCreateApplication(pid)` directly past PinPaste's fullscreen overlay.
    pub fn topmost_window_at(&self, pos: LogicalPoint) -> Option<(u32, LogicalRect)> {
        self.detected_windows
            .iter()
            .filter(|el| el.bounds_logical.contains(pos))
            .min_by_key(|el| el.z_order)
            .and_then(|el| match el.kind {
                DetectedKind::Window { pid, .. } => Some((pid, el.bounds_logical)),
                DetectedKind::UiControl { .. } => None,
            })
    }

    /// The handle of the selection at `pos`. While a drawing tool is active, they give way to it
    /// everywhere but on the frame and the dots themselves, so that strokes can begin near an edge.
    pub fn resize_handle_at(&self, pos: LogicalPoint) -> Option<ResizeHandle> {
        let drawing = self
            .active_tool
            .is_some_and(|tool| tool != AnnotationTool::Select);
        let inside = if drawing { 4.0 } else { 8.0 };
        hit_test_resize_handle(self.selection?, pos, 8.0, inside)
    }

    /// Hit-test annotations in true 3-pass visual compositing z-order:
    /// Foreground vector/text/badge items (top) -> Spotlights (middle) -> Redactions (bottom).
    pub fn hit_test_visual_topmost(&self, local: Vec2, tol: f32) -> Option<AnnotationItem> {
        // Tier 0: Foreground vector / text / step items
        if let Some(fg) = self.annotations.items.iter().rev().find(|item| {
            !item.is_redaction()
                && !matches!(item.geometry, AnnotationGeometry::Spotlight { .. })
                && item.hit_test(local, tol)
        }) {
            return Some(fg.clone());
        }
        // Tier 1: Spotlights
        if let Some(sp) = self.annotations.items.iter().rev().find(|item| {
            matches!(item.geometry, AnnotationGeometry::Spotlight { .. })
                && item.hit_test(local, tol)
        }) {
            return Some(sp.clone());
        }
        // Tier 2: Redactions
        self.annotations
            .items
            .iter()
            .rev()
            .find(|item| item.is_redaction() && item.hit_test(local, tol))
            .cloned()
    }

    /// Re-open an existing `Text` annotation at `global` for live inline re-editing (Photoshop-style).
    pub fn begin_edit_text_at(&mut self, global: LogicalPoint) -> bool {
        let Some(sel) = self.selection else {
            return false;
        };
        if !sel.contains(global) {
            return false;
        }
        let local = Vec2::new(global.x - sel.x, global.y - sel.y);
        let found = self
            .annotations
            .items
            .iter()
            .rev()
            .find(|item| {
                matches!(item.geometry, AnnotationGeometry::Text { .. })
                    && item.hit_test(local, 10.0)
            })
            .cloned();
        let Some(existing) = found else {
            return false;
        };
        if let AnnotationGeometry::Text {
            origin,
            ref content,
            bold,
            ..
        } = existing.geometry
        {
            self.annotations.selected_id = Some(existing.id);
            self.current_style = existing.style;
            self.text_bold = existing.style.text_bold || bold;
            self.text_draft = Some(TextDraft::new(
                origin,
                content.clone(),
                existing.style.text_bold || bold,
                existing.style.text_italic,
                Some(existing),
            ));
            return true;
        }
        false
    }

    pub fn commit_text_draft(&mut self) {
        if let Some(mut draft) = self.text_draft.take() {
            draft.commit_marked();
            let trimmed = draft.content.trim_end();
            if let Some(before) = draft.editing_item {
                if trimmed.is_empty() {
                    self.annotations.remove_by_id(before.id);
                } else {
                    let mut after = before.clone();
                    let mut style = self.current_style;
                    style.text_bold = draft.bold;
                    style.text_italic = draft.italic;
                    after.style = style;
                    after.geometry = AnnotationGeometry::Text {
                        origin: draft.origin,
                        content: trimmed.to_string(),
                        max_width: None,
                        bold: draft.bold,
                    };
                    self.annotations.commit_modify(before.id, before, after);
                }
            } else if !trimmed.is_empty() {
                let mut style = self.current_style;
                style.text_bold = draft.bold;
                style.text_italic = draft.italic;
                let item = AnnotationItem {
                    id: AnnotationId(0),
                    style,
                    geometry: AnnotationGeometry::Text {
                        origin: draft.origin,
                        content: trimmed.to_string(),
                        max_width: None,
                        bold: draft.bold,
                    },
                    z_index: 0,
                    rotation_rad: 0.0,
                };
                let id = self.annotations.push_item(item);
                self.register_authored_item(id, AnnotationTool::Text);
            }
        }
    }

    pub fn cancel_text_draft(&mut self) {
        self.text_draft = None;
    }

    /// Apply a delayed hit only while its window and control still cover the cursor.
    /// A miss at an old position says nothing about the current position.
    pub fn apply_control_probe(&mut self, sampled: LogicalPoint, bounds: Option<LogicalRect>) {
        if self.phase != SnipPhase::HoverDetect {
            return;
        }
        if sampled != self.cursor_pos
            && (!bounds.is_some_and(|rect| rect.contains(self.cursor_pos))
                || self.topmost_window_at(sampled) != self.topmost_window_at(self.cursor_pos))
        {
            return;
        }
        self.set_hovered_control(bounds);
    }

    pub fn set_hovered_control(&mut self, bounds: Option<LogicalRect>) {
        let parent = self.topmost_window_at(self.cursor_pos);
        self.hovered_control = bounds.map(|rect| HoveredControl { parent, rect });
        self.refresh_hover(parent);
    }

    fn refresh_hover(&mut self, parent: Option<(u32, LogicalRect)>) {
        // Keep the last verified control during small moves, but never through
        // a different foreground window, even if it belongs to the same app.
        self.hovered_control = self
            .hovered_control
            .filter(|hit| hit.parent == parent && hit.rect.contains(self.cursor_pos));
        self.active_hover_rect = self.hovered_control.map(|hit| hit.rect).or_else(|| {
            parent
                .filter(|_| self.snap_to_windows)
                .map(|(_, bounds)| bounds)
        });
    }

    pub fn update_hover(&mut self, cursor: LogicalPoint) {
        self.update_hover_with_modifiers(cursor, false);
    }

    /// Update hover highlight or active multi-vertex polyline preview (`Shift` snaps to 45° rays).
    pub fn update_hover_with_modifiers(&mut self, cursor: LogicalPoint, shift_constrained: bool) {
        self.cursor_pos = cursor;
        if self.polyline_building
            && let Some(sel) = self.selection
        {
            let local = Vec2::new(cursor.x - sel.x, cursor.y - sel.y);
            if let Some(ref mut draft) = self.annotations.draft
                && let AnnotationGeometry::Polyline { ref mut points } = draft.geometry
            {
                let target = if shift_constrained && points.len() >= 2 {
                    snap_point_45_deg(points[points.len() - 2], local)
                } else {
                    local
                };
                if let Some(last) = points.last_mut() {
                    *last = target;
                }
            }
            return;
        }
        if self.phase != SnipPhase::HoverDetect {
            return;
        }
        self.refresh_hover(self.topmost_window_at(cursor));
    }

    pub fn begin_drag(&mut self, start: LogicalPoint) {
        self.begin_drag_with_space(start, false);
    }

    /// Begin a selection or annotation drag. Supports Photoshop conventions at ALL times:
    /// - Holding `Space` + drag pans/repositions the entire screenshot selection regardless of tool.
    /// - Dragging any of the 8 selection border/corner handles resizes the screenshot selection
    ///   at ANY time (even while a drawing tool is active!), keeping annotations pinned 1:1.
    /// - Dragging empty canvas in `Select` tool (or with no tool active) repositions the selection.
    pub fn begin_drag_with_space(&mut self, start: LogicalPoint, space_pan: bool) {
        self.begin_drag_with_modifiers(start, space_pan, false);
    }

    pub fn begin_drag_with_modifiers(&mut self, start: LogicalPoint, space_pan: bool, shift: bool) {
        self.cursor_pos = start;

        if self.phase == SnipPhase::Editing
            && let Some(sel) = self.selection
        {
            // Photoshop Spacebar Hand Tool: drag anywhere to reposition the capture frame cleanly.
            if space_pan {
                if self.text_draft.is_some() {
                    self.commit_text_draft();
                }
                self.commit_polyline_draft();
                self.drag_anchor = Some(start);
                self.drag_mode = Some(SnipDragMode::MoveSelection);
                self.move_initial_selection = Some(sel);
                return;
            }

            // Priority 1: Active selected annotation's transform handles (even if protruding outside `sel`).
            let can_transform_selected = self
                .active_tool
                .is_some_and(|t| t != AnnotationTool::Eraser)
                && !(self.active_tool == Some(AnnotationTool::Polyline) && self.polyline_building)
                && self.text_draft.is_none();
            if can_transform_selected
                && let Some(sel_id) = self.annotations.selected_id
                && let Some(selected_item) = self
                    .annotations
                    .items
                    .iter()
                    .find(|i| i.id == sel_id)
                    .cloned()
            {
                let local = Vec2::new(start.x - sel.x, start.y - sel.y);
                if let Some(handle) = selected_item.hit_test_handle(local, 10.0) {
                    self.moving_annotation_before = Some(selected_item);
                    self.drag_anchor = Some(start);
                    self.drag_mode = Some(SnipDragMode::TransformAnnotation(handle));
                    return;
                }
            }

            // Priority 2: Always-available 8 selection border/corner resize handles (Photoshop Crop!).
            if let Some(handle) = self.resize_handle_at(start) {
                if self.text_draft.is_some() {
                    self.commit_text_draft();
                }
                self.commit_polyline_draft();
                self.drag_anchor = Some(start);
                self.drag_mode = Some(SnipDragMode::ResizeSelection(handle));
                self.move_initial_selection = Some(sel);
                return;
            }

            // When an annotation tool is active, dragging inside the selection authors/selects annotations.
            if let Some(tool) = self.active_tool {
                if self.text_draft.is_some() {
                    self.commit_text_draft();
                }
                if sel.contains(start) {
                    let local = Vec2::new(start.x - sel.x, start.y - sel.y);

                    // Clicking the body of the currently selected shape lets you move it immediately
                    // without switching to Select.
                    let check_active_selection = tool != AnnotationTool::Eraser
                        && tool != AnnotationTool::Select
                        && !(tool == AnnotationTool::Polyline && self.polyline_building);
                    if check_active_selection
                        && let Some(sel_id) = self.annotations.selected_id
                        && let Some(selected_item) = self
                            .annotations
                            .items
                            .iter()
                            .find(|i| i.id == sel_id)
                            .cloned()
                        && selected_item.hit_test(local, 10.0)
                    {
                        self.moving_annotation_before = Some(selected_item);
                        self.drag_anchor = Some(start);
                        self.drag_mode = Some(SnipDragMode::MoveAnnotation);
                        return;
                    }

                    match tool {
                        AnnotationTool::Select => {
                            // Hit-test any annotation body in 3-pass visual z-order to select & move;
                            // dragging empty selection space smoothly repositions the selection frame!
                            let hit = self.hit_test_visual_topmost(local, 10.0);
                            if let Some(item) = hit {
                                self.annotations.selected_id = Some(item.id);
                                self.last_authored_id = Some(item.id);
                                self.current_style = item.style;
                                self.moving_annotation_before = Some(item);
                                self.drag_anchor = Some(start);
                                self.drag_mode = Some(SnipDragMode::MoveAnnotation);
                            } else {
                                self.annotations.selected_id = None;
                                self.last_authored_id = None;
                                self.drag_anchor = Some(start);
                                self.drag_mode = Some(SnipDragMode::MoveSelection);
                                self.move_initial_selection = Some(sel);
                            }
                            return;
                        }
                        AnnotationTool::StepNumber => {
                            let num = self.step_counter.clamp(1, 99);
                            self.step_counter = (num + 1).min(99);
                            let radius = step_badge_radius(self.current_style.font_size);
                            let item = AnnotationItem {
                                id: AnnotationId(0),
                                style: self.current_style,
                                geometry: AnnotationGeometry::StepNumber {
                                    center: local,
                                    number: num,
                                    radius,
                                },
                                z_index: 0,
                                rotation_rad: 0.0,
                            };
                            let id = self.annotations.push_item(item);
                            self.register_authored_item(id, AnnotationTool::StepNumber);
                            return;
                        }
                        AnnotationTool::Polyline if self.polyline_building => {
                            if let Some(ref mut draft) = self.annotations.draft
                                && let AnnotationGeometry::Polyline { ref mut points } =
                                    draft.geometry
                            {
                                let local = if shift && points.len() >= 2 {
                                    snap_point_45_deg(points[points.len() - 2], local)
                                } else {
                                    local
                                };
                                let distinct = points.len() < 2
                                    || (points[points.len() - 2].x - local.x)
                                        .hypot(points[points.len() - 2].y - local.y)
                                        >= 2.0;
                                if let Some(last) = points.last_mut() {
                                    *last = local;
                                }
                                if distinct {
                                    points.push(local);
                                }
                            }
                            return;
                        }
                        AnnotationTool::Text => {
                            self.annotations.selected_id = None;
                            self.last_authored_id = None;
                            self.text_draft = Some(TextDraft::new(
                                local,
                                String::new(),
                                self.current_style.text_bold,
                                self.current_style.text_italic,
                                None,
                            ));
                            return;
                        }
                        AnnotationTool::Eraser => {
                            self.annotations.selected_id = None;
                            self.last_authored_id = None;
                            self.drag_anchor = Some(start);
                            self.drag_mode = Some(SnipDragMode::EraseAnnotation);
                            let _ = self.erase_at(local);
                            return;
                        }
                        _ => {
                            self.annotations.selected_id = None;
                            self.last_authored_id = None;
                            self.drag_anchor = Some(start);
                            self.drag_mode = Some(SnipDragMode::DrawAnnotation);
                            self.start_annotation_draft(tool, local);
                            return;
                        }
                    }
                }
                // Clicking outside the selection while an annotation tool is active must NOT
                // accidentally wipe the selection and existing annotations.
                self.commit_polyline_draft();
                return;
            }

            // No annotation tool active: dragging inside `sel` moves the selection frame cleanly.
            if sel.contains(start) {
                self.drag_anchor = Some(start);
                self.drag_mode = Some(SnipDragMode::MoveSelection);
                self.move_initial_selection = Some(sel);
                return;
            }
        }

        // Clicks can arrive without a preceding move, and editing does not track
        // hover targets. Never reuse a control from the previous selection.
        if self.phase != SnipPhase::HoverDetect {
            self.hovered_control = None;
        }
        self.refresh_hover(self.topmost_window_at(start));

        // Starting a fresh selection resets any previous annotations and per-snip counters.
        self.commit_text_draft();
        self.polyline_building = false;
        self.style_coalesce_active = false;
        self.active_tool = None;
        self.step_counter = 1;
        self.last_authored_id = None;
        self.moving_annotation_before = None;
        self.annotations = AnnotationLayer::default();
        self.phase = SnipPhase::DragSelecting;
        self.drag_anchor = Some(start);
        self.drag_mode = Some(SnipDragMode::NewSelection);
        self.move_initial_selection = None;
        self.selection = Some(LogicalRect::new(start.x, start.y, 0.0, 0.0));
    }

    pub fn update_drag(&mut self, current: LogicalPoint) {
        self.update_drag_with_modifiers(current, false, false);
    }

    /// Update an active selection/annotation drag with Shift constraint.
    pub fn update_drag_ex(&mut self, current: LogicalPoint, shift_constrained: bool) {
        self.update_drag_with_modifiers(current, shift_constrained, false);
    }

    /// Full Photoshop-grade drag update supporting both `Shift` (aspect lock / 15° & 45° snap)
    /// and `Alt/Option` (symmetric resize from center anchor).
    pub fn update_drag_with_modifiers(
        &mut self,
        current: LogicalPoint,
        shift_constrained: bool,
        alt_from_center: bool,
    ) {
        let _ =
            self.update_drag_with_modifiers_changed(current, shift_constrained, alt_from_center);
    }

    /// Update an active drag and return `true` strictly when visible session geometry/selection
    /// changed (allowing callers to ignore stationary 16ms OS synthetic drag replays).
    pub fn update_drag_with_modifiers_changed(
        &mut self,
        current: LogicalPoint,
        shift_constrained: bool,
        alt_from_center: bool,
    ) -> bool {
        self.cursor_pos = current;
        let Some(anchor) = self.drag_anchor else {
            return false;
        };
        match self.drag_mode {
            Some(SnipDragMode::MoveSelection) => {
                if let Some(initial) = self.move_initial_selection {
                    let dx = current.x - anchor.x;
                    let dy = current.y - anchor.y;
                    let prev_sel = self.selection.unwrap_or(initial);
                    let next_sel = initial.nudge(dx, dy);
                    if next_sel == prev_sel {
                        return false;
                    }
                    self.selection = Some(next_sel);
                    self.shift_annotations_for_selection_delta(
                        prev_sel.x - next_sel.x,
                        prev_sel.y - next_sel.y,
                    );
                    true
                } else {
                    false
                }
            }
            Some(SnipDragMode::ResizeSelection(handle)) => {
                if let Some(initial) = self.move_initial_selection {
                    let prev_sel = self.selection.unwrap_or(initial);
                    let next_sel = apply_resize_handle_with_modifiers(
                        initial,
                        handle,
                        current,
                        shift_constrained,
                        alt_from_center,
                    );
                    if next_sel == prev_sel {
                        return false;
                    }
                    self.selection = Some(next_sel);
                    self.shift_annotations_for_selection_delta(
                        prev_sel.x - next_sel.x,
                        prev_sel.y - next_sel.y,
                    );
                    true
                } else {
                    false
                }
            }
            Some(SnipDragMode::DrawAnnotation) => {
                if let Some(sel) = self.selection {
                    let local = Vec2::new(current.x - sel.x, current.y - sel.y);
                    self.update_annotation_draft(local, shift_constrained)
                } else {
                    false
                }
            }
            Some(SnipDragMode::MoveAnnotation) => {
                if let Some(ref before) = self.moving_annotation_before {
                    let dx = current.x - anchor.x;
                    let dy = current.y - anchor.y;
                    let mut moved = before.clone();
                    moved.translate(dx, dy);
                    if let Some(slot) = self
                        .annotations
                        .items
                        .iter_mut()
                        .find(|item| item.id == before.id)
                        && *slot != moved
                    {
                        *slot = moved;
                        return true;
                    }
                }
                false
            }
            Some(SnipDragMode::TransformAnnotation(handle)) => {
                if let (Some(before), Some(sel)) = (&self.moving_annotation_before, self.selection)
                {
                    let local = Vec2::new(current.x - sel.x, current.y - sel.y);
                    let transformed = match handle {
                        AnnotationHandle::Box(rh) => AnnotationItem::resize_with_handle(
                            before,
                            rh,
                            local,
                            shift_constrained,
                            alt_from_center,
                        ),
                        AnnotationHandle::Rotate | AnnotationHandle::CornerRotate(_) => {
                            let start_local = Vec2::new(anchor.x - sel.x, anchor.y - sel.y);
                            AnnotationItem::rotate_by_drag(
                                before,
                                start_local,
                                local,
                                shift_constrained,
                            )
                        }
                        AnnotationHandle::ArrowStart
                        | AnnotationHandle::ArrowEnd
                        | AnnotationHandle::PolylineVertex(_) => {
                            AnnotationItem::move_endpoint_handle(
                                before,
                                handle,
                                local,
                                shift_constrained,
                            )
                        }
                    };
                    self.current_style = transformed.style;
                    if let Some(slot) = self
                        .annotations
                        .items
                        .iter_mut()
                        .find(|item| item.id == before.id)
                        && *slot != transformed
                    {
                        *slot = transformed;
                        return true;
                    }
                }
                false
            }
            Some(SnipDragMode::EraseAnnotation) => {
                if let Some(sel) = self.selection {
                    let local = Vec2::new(current.x - sel.x, current.y - sel.y);
                    self.erase_at(local)
                } else {
                    false
                }
            }
            Some(SnipDragMode::NewSelection) | None => {
                let next = LogicalRect::from_points(anchor, current);
                if self.selection == Some(next) {
                    false
                } else {
                    self.selection = Some(next);
                    true
                }
            }
        }
    }

    pub fn finish_drag_at(&mut self, end: LogicalPoint, shift: bool, alt: bool) {
        if self.drag_anchor.is_some() && self.cursor_pos != end {
            self.update_drag_with_modifiers(end, shift, alt);
        }
        self.finish_drag();
    }

    pub fn prepare_export(&mut self) {
        if self.drag_mode.is_some() {
            self.finish_drag();
        }
        self.commit_text_draft();
        self.commit_polyline_draft();
    }

    pub fn finish_drag(&mut self) {
        let mode = self.drag_mode.take();
        self.drag_anchor = None;
        self.move_initial_selection = None;

        match mode {
            Some(SnipDragMode::MoveSelection) | Some(SnipDragMode::ResizeSelection(_)) => {
                self.phase = SnipPhase::Editing;
            }
            Some(SnipDragMode::DrawAnnotation) => {
                // Short click with Polyline starts multi-vertex mode; dragging commits a single line.
                let is_short_polyline_click = self.active_tool == Some(AnnotationTool::Polyline)
                    && self.annotations.draft.as_ref().is_some_and(|d| {
                        matches!(
                            &d.geometry,
                            AnnotationGeometry::Polyline { points }
                                if points.len() == 2
                                    && (points[1].x - points[0].x)
                                        .hypot(points[1].y - points[0].y)
                                        < 4.0
                        )
                    });
                if is_short_polyline_click {
                    self.polyline_building = true;
                } else if let Some(mut draft) = self.annotations.draft.take()
                    && is_non_trivial_annotation(&draft)
                {
                    // Normalize box corners (min <= max) for up-left drags before committing.
                    match &mut draft.geometry {
                        AnnotationGeometry::Rect { min, max, .. }
                        | AnnotationGeometry::Spotlight { min, max, .. }
                        | AnnotationGeometry::RedactRect { min, max, .. } => {
                            let (x0, x1) = (min.x.min(max.x), min.x.max(max.x));
                            let (y0, y1) = (min.y.min(max.y), min.y.max(max.y));
                            *min = Vec2::new(x0, y0);
                            *max = Vec2::new(x1, y1);
                        }
                        _ => {}
                    }
                    let kind = draft.tool_kind();
                    let id = self.annotations.push_item(draft);
                    self.register_authored_item(id, kind);
                }
                self.phase = SnipPhase::Editing;
            }
            Some(SnipDragMode::MoveAnnotation) | Some(SnipDragMode::TransformAnnotation(_)) => {
                if let Some(before) = self.moving_annotation_before.take()
                    && let Some(after) = self
                        .annotations
                        .items
                        .iter()
                        .find(|item| item.id == before.id)
                        .cloned()
                {
                    self.annotations.commit_modify(before.id, before, after);
                }
                self.phase = SnipPhase::Editing;
            }
            Some(SnipDragMode::EraseAnnotation) => {
                self.phase = SnipPhase::Editing;
            }
            Some(SnipDragMode::NewSelection) | None => {
                let valid = self
                    .selection
                    .is_some_and(|r| r.width >= 2.0 && r.height >= 2.0);
                if valid {
                    self.phase = SnipPhase::Editing;
                } else if let Some(hover) = self.active_hover_rect {
                    self.selection = Some(hover);
                    self.phase = SnipPhase::Editing;
                } else {
                    self.selection = None;
                    self.phase = SnipPhase::HoverDetect;
                }
            }
        }
    }

    pub fn clear_selection(&mut self) {
        self.text_draft = None;
        self.polyline_building = false;
        self.active_tool = None;
        self.selection = None;
        self.drag_anchor = None;
        self.drag_mode = None;
        self.move_initial_selection = None;
        self.last_authored_id = None;
        self.step_counter = 1;
        self.annotations = AnnotationLayer::default();
        self.phase = SnipPhase::HoverDetect;
        self.set_hovered_control(None);
    }

    /// Select a full rectangle directly (e.g., Cmd/Ctrl+A to capture an entire monitor),
    /// keeping any already-drawn annotations pinned 1:1 to their desktop coordinates.
    pub fn select_rect(&mut self, rect: LogicalRect) {
        self.commit_text_draft();
        self.commit_polyline_draft();
        self.drag_anchor = None;
        self.drag_mode = None;
        self.move_initial_selection = None;
        let prev = self.selection;
        self.selection = Some(rect);
        if let Some(prev_sel) = prev {
            self.shift_annotations_for_selection_delta(prev_sel.x - rect.x, prev_sel.y - rect.y);
        }
        self.phase = SnipPhase::Editing;
    }

    /// Start over with the area and the annotations of an earlier snip. They cover something new
    /// now, so its redactions follow the present setting.
    pub fn replay(&mut self, selection: LogicalRect, annotations: Vec<AnnotationItem>) {
        self.text_draft = None;
        self.polyline_building = false;
        self.drag_anchor = None;
        self.drag_mode = None;
        self.move_initial_selection = None;
        self.last_authored_id = None;
        self.selection = Some(selection);
        self.phase = SnipPhase::Editing;
        self.annotations = AnnotationLayer::default();
        for mut item in annotations {
            item.style.mosaic_from_original = self.mosaic_from_original;
            self.annotations.push_item(item);
        }
        self.sync_step_counter_after_layer_mutation();
    }

    fn shift_annotations_for_selection_delta(&mut self, dx: f32, dy: f32) {
        if dx.abs() <= 1e-4 && dy.abs() <= 1e-4 {
            return;
        }
        self.annotations.translate_all(dx, dy);
        if let Some(ref mut td) = self.text_draft {
            td.origin.x += dx;
            td.origin.y += dy;
            if let Some(ref mut ed) = td.editing_item {
                ed.translate(dx, dy);
            }
        }
        if let Some(ref mut before) = self.moving_annotation_before {
            before.translate(dx, dy);
        }
    }

    pub fn nudge_selection(&mut self, dx: f32, dy: f32) {
        if let Some(sel) = self.selection {
            let next = sel.nudge(dx, dy);
            self.selection = Some(next);
            self.shift_annotations_for_selection_delta(sel.x - next.x, sel.y - next.y);
        }
    }

    /// Nudge the currently selected annotation by `(dx, dy)` logical pixels (undoable via Cmd/Ctrl+Z).
    /// Returns `true` if an annotation was selected and moved.
    pub fn nudge_selected_annotation(&mut self, dx: f32, dy: f32) -> bool {
        let Some(id) = self.annotations.selected_id else {
            return false;
        };
        if let Some(before) = self.annotations.items.iter().find(|i| i.id == id).cloned() {
            let mut after = before.clone();
            after.translate(dx, dy);
            self.annotations.commit_modify(id, before, after);
            true
        } else {
            false
        }
    }

    /// Sample the pixel color and local physical coordinates at a global desktop logical point.
    pub fn sample_pixel_at(
        &self,
        global: LogicalPoint,
    ) -> Option<(Rgba8, PhysicalPoint, DisplayId)> {
        let disp = self
            .displays
            .values()
            .find(|d| d.monitor.logical_bounds.contains(global))?;
        let scale = disp.monitor.scale_factor.max(0.25);
        let px_x = ((global.x - disp.monitor.logical_bounds.x) * scale)
            .floor()
            .clamp(0.0, disp.frame.width.saturating_sub(1) as f32) as u32;
        let px_y = ((global.y - disp.monitor.logical_bounds.y) * scale)
            .floor()
            .clamp(0.0, disp.frame.height.saturating_sub(1) as f32) as u32;
        let color = disp.frame.pixel_at(px_x, px_y)?;
        Some((
            color,
            PhysicalPoint {
                x: px_x as i32,
                y: px_y as i32,
            },
            disp.monitor.id,
        ))
    }

    fn start_annotation_draft(&mut self, tool: AnnotationTool, local: Vec2) {
        // The current style may come from an older annotation.
        self.current_style.mosaic_from_original = self.mosaic_from_original;
        let style = self.current_style;
        let geometry = match tool {
            AnnotationTool::Rect => AnnotationGeometry::Rect {
                min: local,
                max: local,
                corner_radius: style.corner_radius.max(0.0),
            },
            AnnotationTool::Spotlight => AnnotationGeometry::Spotlight {
                min: local,
                max: local,
                corner_radius: style.corner_radius.max(0.0),
            },
            AnnotationTool::Ellipse => AnnotationGeometry::Ellipse {
                center: local,
                radii: Vec2::new(0.0, 0.0),
            },
            AnnotationTool::Polyline => AnnotationGeometry::Polyline {
                points: vec![local, local],
            },
            AnnotationTool::Arrow => AnnotationGeometry::Arrow {
                start: local,
                end: local,
                head_size: (style.stroke_width * 4.2).max(14.0),
            },
            AnnotationTool::Brush => AnnotationGeometry::Freehand {
                points: vec![StrokePoint {
                    pos: local,
                    pressure: 1.0,
                }],
                is_highlighter: false,
            },
            AnnotationTool::Highlighter => AnnotationGeometry::Freehand {
                points: vec![StrokePoint {
                    pos: local,
                    pressure: 1.0,
                }],
                is_highlighter: true,
            },
            AnnotationTool::Mosaic => {
                if style.mosaic_shape == MosaicShape::Rect {
                    AnnotationGeometry::RedactRect {
                        min: local,
                        max: local,
                        effect: style.mosaic_effect,
                        block_size: style.mosaic_block_size.clamp(3, 32),
                        sigma: style.blur_sigma.clamp(1.0, 30.0),
                    }
                } else if style.mosaic_effect == MosaicEffect::Blur {
                    AnnotationGeometry::GaussianBlur {
                        strokes: vec![local],
                        brush_radius: (style.stroke_width * 0.5).clamp(3.0, 48.0),
                        sigma: style.blur_sigma.clamp(1.0, 30.0),
                    }
                } else {
                    AnnotationGeometry::Mosaic {
                        strokes: vec![local],
                        brush_radius: (style.stroke_width * 0.5).clamp(3.0, 48.0),
                        block_size: style.mosaic_block_size.clamp(3, 32),
                    }
                }
            }
            AnnotationTool::GaussianBlur => AnnotationGeometry::GaussianBlur {
                strokes: vec![local],
                brush_radius: (style.stroke_width * 0.5).clamp(3.0, 48.0),
                sigma: style.blur_sigma.clamp(1.0, 30.0),
            },
            AnnotationTool::Select
            | AnnotationTool::StepNumber
            | AnnotationTool::Text
            | AnnotationTool::Eraser => return,
        };
        self.annotations.draft = Some(AnnotationItem {
            id: AnnotationId(0),
            style,
            geometry,
            z_index: self.annotations.items.len() as u32,
            rotation_rad: 0.0,
        });
    }

    fn update_annotation_draft(&mut self, local: Vec2, shift_constrained: bool) -> bool {
        let Some(ref mut draft) = self.annotations.draft else {
            return false;
        };
        match &mut draft.geometry {
            AnnotationGeometry::Rect { min, max, .. }
            | AnnotationGeometry::Spotlight { min, max, .. }
            | AnnotationGeometry::RedactRect { min, max, .. } => {
                let next = if shift_constrained {
                    constrain_point_square(*min, local)
                } else {
                    local
                };
                if *max == next {
                    false
                } else {
                    *max = next;
                    true
                }
            }
            AnnotationGeometry::Ellipse { center, radii } => {
                if let (Some(anchor), Some(sel)) = (self.drag_anchor, self.selection) {
                    let start = Vec2::new(anchor.x - sel.x, anchor.y - sel.y);
                    let end = if shift_constrained {
                        constrain_point_square(start, local)
                    } else {
                        local
                    };
                    let next_c = Vec2::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5);
                    let next_r =
                        Vec2::new((end.x - start.x).abs() * 0.5, (end.y - start.y).abs() * 0.5);
                    if *center == next_c && *radii == next_r {
                        false
                    } else {
                        *center = next_c;
                        *radii = next_r;
                        true
                    }
                } else {
                    false
                }
            }
            AnnotationGeometry::Polyline { points } => {
                let target = if shift_constrained && points.len() >= 2 {
                    snap_point_45_deg(points[points.len() - 2], local)
                } else {
                    local
                };
                if let Some(last) = points.last_mut()
                    && *last != target
                {
                    *last = target;
                    true
                } else {
                    false
                }
            }
            AnnotationGeometry::Arrow { start, end, .. } => {
                let next = if shift_constrained {
                    snap_point_45_deg(*start, local)
                } else {
                    local
                };
                if *end == next {
                    false
                } else {
                    *end = next;
                    true
                }
            }
            AnnotationGeometry::Freehand { points, .. } => {
                // Zero-dead-zone live tip tracking + locked >= 1.5px spine spacing:
                // - Stationary synthetic drag replays (< 0.25px) return `false` (0 redraws).
                // - Sub-1.5px movements slide the live trailing tip directly under the cursor.
                // - Once the trailing tip clears 1.5px from the previous spine vertex, it locks
                //   into the immutable prefix spine and starts a new live tip point.
                match points.len() {
                    0 => {
                        points.push(StrokePoint {
                            pos: local,
                            pressure: 1.0,
                        });
                        true
                    }
                    1 => {
                        if (points[0].pos.x - local.x).hypot(points[0].pos.y - local.y) >= 0.4 {
                            points.push(StrokePoint {
                                pos: local,
                                pressure: 1.0,
                            });
                            true
                        } else {
                            false
                        }
                    }
                    n => {
                        let tip = points[n - 1].pos;
                        if (tip.x - local.x).hypot(tip.y - local.y) < 0.25 {
                            return false;
                        }
                        let anchor = points[n - 2].pos;
                        if (anchor.x - tip.x).hypot(anchor.y - tip.y) >= 1.5 {
                            points.push(StrokePoint {
                                pos: local,
                                pressure: 1.0,
                            });
                        } else {
                            points[n - 1].pos = local;
                        }
                        true
                    }
                }
            }
            AnnotationGeometry::Mosaic { strokes, .. }
            | AnnotationGeometry::GaussianBlur { strokes, .. } => {
                let should_push = strokes
                    .last()
                    .is_none_or(|p| (p.x - local.x).hypot(p.y - local.y) >= 1.5);
                if should_push {
                    strokes.push(local);
                    true
                } else {
                    false
                }
            }
            AnnotationGeometry::Text { .. }
            | AnnotationGeometry::StepNumber { .. }
            | AnnotationGeometry::AnnotationEraser { .. } => false,
        }
    }

    fn erase_at(&mut self, local: Vec2) -> bool {
        let hit_id = self
            .hit_test_visual_topmost(local, 10.0)
            .map(|item| item.id);
        if let Some(id) = hit_id {
            if self.last_authored_id == Some(id) {
                self.last_authored_id = None;
            }
            if self.annotations.remove_by_id(id) {
                self.sync_step_counter_after_layer_mutation();
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
fn apply_resize_handle(
    initial: LogicalRect,
    handle: ResizeHandle,
    cursor: LogicalPoint,
) -> LogicalRect {
    apply_resize_handle_with_modifiers(initial, handle, cursor, false, false)
}

/// Photoshop-grade crop/selection resize supporting `Shift` (lock aspect ratio on corners)
/// and `Alt/Option` (symmetric resize around the initial selection center).
fn apply_resize_handle_with_modifiers(
    initial: LogicalRect,
    handle: ResizeHandle,
    cursor: LogicalPoint,
    shift_aspect: bool,
    alt_from_center: bool,
) -> LogicalRect {
    let mut x0 = initial.x;
    let mut y0 = initial.y;
    let mut x1 = initial.right();
    let mut y1 = initial.bottom();
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;

    match handle {
        ResizeHandle::North => {
            y0 = cursor.y;
            if alt_from_center {
                y1 = 2.0 * cy - y0;
            }
        }
        ResizeHandle::South => {
            y1 = cursor.y;
            if alt_from_center {
                y0 = 2.0 * cy - y1;
            }
        }
        ResizeHandle::West => {
            x0 = cursor.x;
            if alt_from_center {
                x1 = 2.0 * cx - x0;
            }
        }
        ResizeHandle::East => {
            x1 = cursor.x;
            if alt_from_center {
                x0 = 2.0 * cx - x1;
            }
        }
        ResizeHandle::NorthWest
        | ResizeHandle::NorthEast
        | ResizeHandle::SouthWest
        | ResizeHandle::SouthEast => {
            let (ax, ay) = if alt_from_center {
                (cx, cy)
            } else {
                match handle {
                    ResizeHandle::NorthWest => (x1, y1),
                    ResizeHandle::NorthEast => (x0, y1),
                    ResizeHandle::SouthWest => (x1, y0),
                    ResizeHandle::SouthEast => (x0, y0),
                    _ => unreachable!(),
                }
            };
            let mut dx = cursor.x - ax;
            let mut dy = cursor.y - ay;
            if shift_aspect && initial.width > 1.0 && initial.height > 1.0 {
                let aspect = initial.width / initial.height;
                if dx.abs() / aspect >= dy.abs() {
                    let sy = if dy == 0.0 {
                        match handle {
                            ResizeHandle::NorthWest | ResizeHandle::NorthEast => -1.0,
                            _ => 1.0,
                        }
                    } else {
                        dy.signum()
                    };
                    dy = sy * (dx.abs() / aspect);
                } else {
                    let sx = if dx == 0.0 {
                        match handle {
                            ResizeHandle::NorthWest | ResizeHandle::SouthWest => -1.0,
                            _ => 1.0,
                        }
                    } else {
                        dx.signum()
                    };
                    dx = sx * (dy.abs() * aspect);
                }
            }
            if alt_from_center {
                x0 = cx - dx.abs();
                x1 = cx + dx.abs();
                y0 = cy - dy.abs();
                y1 = cy + dy.abs();
            } else {
                x0 = ax.min(ax + dx);
                x1 = ax.max(ax + dx);
                y0 = ay.min(ay + dy);
                y1 = ay.max(ay + dy);
            }
        }
    }

    let min_x = x0.min(x1);
    let min_y = y0.min(y1);
    let width = (x1 - x0).abs().max(4.0);
    let height = (y1 - y0).abs().max(4.0);
    LogicalRect::new(min_x, min_y, width, height)
}

fn is_non_trivial_annotation(item: &AnnotationItem) -> bool {
    match &item.geometry {
        AnnotationGeometry::Rect { min, max, .. }
        | AnnotationGeometry::Spotlight { min, max, .. }
        | AnnotationGeometry::RedactRect { min, max, .. } => {
            (max.x - min.x).abs() >= 2.0 || (max.y - min.y).abs() >= 2.0
        }
        AnnotationGeometry::Ellipse { radii, .. } => radii.x >= 2.0 || radii.y >= 2.0,
        AnnotationGeometry::Polyline { points } => {
            points.len() >= 2
                && points
                    .windows(2)
                    .map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y))
                    .sum::<f32>()
                    >= 3.0
        }
        AnnotationGeometry::Arrow { start, end, .. } => {
            (end.x - start.x).hypot(end.y - start.y) >= 3.0
        }
        AnnotationGeometry::Freehand { points, .. } => !points.is_empty(),
        AnnotationGeometry::Mosaic { strokes, .. }
        | AnnotationGeometry::GaussianBlur { strokes, .. } => !strokes.is_empty(),
        AnnotationGeometry::Text { content, .. } => !content.trim().is_empty(),
        AnnotationGeometry::StepNumber { .. } => true,
        AnnotationGeometry::AnnotationEraser { points, .. } => !points.is_empty(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnipHistoryEntry {
    pub id: u64,
    pub created_at_ms: i64,
    pub image_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub selection: LogicalRect,
    pub annotations: Vec<AnnotationItem>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_window_session() -> SnipSession {
        let windows = [0, 1].map(|i| DetectedElement {
            bounds_logical: LogicalRect::new(i as f32 * 300., 0., 250., 200.),
            display_id: DisplayId(1),
            z_order: i,
            kind: DetectedKind::Window {
                pid: 42,
                title: String::new(),
            },
        });
        let mut s = SnipSession::new(1, vec![], windows.to_vec());
        let p = LogicalPoint::new(20., 20.);
        s.update_hover(p);
        s.set_hovered_control(Some(LogicalRect::new(10., 10., 30., 30.)));
        s.begin_drag(p);
        s.finish_drag();
        s
    }

    #[test]
    fn reselect_click_uses_current_window_without_another_mouse_move() {
        let mut s = two_window_session();
        let next = LogicalPoint::new(350., 50.);
        s.update_hover(next);
        s.begin_drag(next);
        s.finish_drag();
        assert_eq!(s.selection, Some(s.detected_windows[1].bounds_logical));
    }

    #[test]
    fn reselect_after_clear_drops_the_old_control() {
        let mut s = two_window_session();
        s.update_hover(LogicalPoint::new(350., 50.));
        s.clear_selection();
        assert_eq!(
            s.active_hover_rect,
            Some(s.detected_windows[1].bounds_logical)
        );
    }

    #[test]
    fn control_snap_survives_small_moves_and_respects_window_occlusion() {
        let window = |bounds_logical, z_order| DetectedElement {
            bounds_logical,
            z_order,
            display_id: DisplayId(1),
            kind: DetectedKind::Window {
                pid: 42,
                title: String::new(),
            },
        };
        let back = LogicalRect::new(0., 0., 500., 500.);
        let front = LogicalRect::new(50., 0., 100., 100.);
        let control = LogicalRect::new(10., 10., 80., 30.);
        let mut s = SnipSession::new(1, vec![], vec![window(back, 1), window(front, 0)]);
        s.update_hover(LogicalPoint::new(20., 20.));
        let sample = s.cursor_pos;
        s.update_hover(LogicalPoint::new(21., 20.));
        s.apply_control_probe(sample, Some(control));
        assert_eq!(s.active_hover_rect, Some(control));
        s.apply_control_probe(sample, None);
        assert_eq!(s.active_hover_rect, Some(control));
        s.update_hover(LogicalPoint::new(55., 20.));
        s.apply_control_probe(sample, Some(control));
        assert_eq!(s.active_hover_rect, Some(front));
        s.snap_to_windows = false;
        s.update_hover(LogicalPoint::new(20., 20.));
        assert_eq!(s.active_hover_rect, None);
        assert_eq!(s.topmost_window_at(s.cursor_pos), Some((42, back)));
        s.set_hovered_control(Some(control));
        assert_eq!(s.active_hover_rect, Some(control));
        s.set_hovered_control(None);
        assert_eq!(s.active_hover_rect, None);
    }

    #[test]
    fn hover_and_click_follow_front_window_across_overlap() {
        let front = LogicalRect::new(68., 28., 760., 612.);
        let back = LogicalRect::new(0., 0., 694., 690.);
        let window = |pid, bounds_logical, z_order| DetectedElement {
            bounds_logical,
            z_order,
            display_id: DisplayId(1),
            kind: DetectedKind::Window {
                pid,
                title: String::new(),
            },
        };
        let own = std::process::id();
        let mut session =
            SnipSession::new(1, vec![], vec![window(0, back, 1), window(own, front, 0)]);
        session.update_hover(LogicalPoint::new(20., 150.));
        assert_eq!(session.active_hover_rect, Some(back));
        let pos = LogicalPoint::new(600., 150.);
        session.update_hover(pos);
        assert_eq!(session.topmost_window_at(pos), Some((own, front)));
        assert_eq!(session.active_hover_rect, Some(front));
        session.begin_drag(pos);
        session.finish_drag();
        assert_eq!(session.selection, Some(front));
    }

    #[test]
    fn resizes_selection_from_corner_and_edge_handles() {
        let sel = LogicalRect::new(100.0, 100.0, 200.0, 150.0);
        assert_eq!(
            hit_test_resize_handle(sel, LogicalPoint::new(100.0, 100.0), 8.0, 8.0),
            Some(ResizeHandle::NorthWest)
        );
        assert_eq!(
            hit_test_resize_handle(sel, LogicalPoint::new(300.0, 175.0), 8.0, 8.0),
            Some(ResizeHandle::East)
        );
        let resized = apply_resize_handle(
            sel,
            ResizeHandle::SouthEast,
            LogicalPoint::new(350.0, 300.0),
        );
        assert_eq!(resized, LogicalRect::new(100.0, 100.0, 250.0, 200.0));
    }

    #[test]
    fn strokes_can_begin_near_the_edges_of_a_selection_around_one_line() {
        let line = LogicalRect::new(200.0, 140.0, 160.0, 18.0);
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(line);
        session.phase = SnipPhase::Editing;
        let handle = |session: &SnipSession, x: f32, y: f32| {
            session.resize_handle_at(LogicalPoint::new(x, y))
        };

        // Its middle belongs to what is inside, with or without a tool.
        assert_eq!(handle(&session, 280.0, 145.0), None);
        assert_eq!(handle(&session, 206.0, 149.0), Some(ResizeHandle::West));

        session.set_active_tool(Some(AnnotationTool::Mosaic));
        session.begin_drag(LogicalPoint::new(206.0, 149.0));
        session.update_drag(LogicalPoint::new(352.0, 149.0));
        session.finish_drag();
        assert_eq!(session.selection, Some(line));
        assert_eq!(session.annotations.items.len(), 1);

        // The frame can still be dragged, on its line and from just outside.
        for x in [193.0, 200.0, 203.0] {
            assert_eq!(handle(&session, x, 149.0), Some(ResizeHandle::West));
        }
        assert_eq!(handle(&session, 190.0, 149.0), None);
    }

    #[test]
    fn draws_and_erases_annotation_with_undo() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(10.0, 10.0, 300.0, 200.0));
        session.phase = SnipPhase::Editing;
        session.set_active_tool(Some(AnnotationTool::Rect));

        session.begin_drag(LogicalPoint::new(30.0, 30.0));
        session.update_drag(LogicalPoint::new(130.0, 110.0));
        session.finish_drag();
        assert_eq!(session.annotations.items.len(), 1);

        // Erase by hitting the rectangle border
        session.set_active_tool(Some(AnnotationTool::Eraser));
        session.begin_drag(LogicalPoint::new(30.0, 60.0));
        session.finish_drag();
        assert!(session.annotations.items.is_empty());

        // Undo restores the erased annotation
        assert!(session.annotations.undo());
        assert_eq!(session.annotations.items.len(), 1);
    }

    #[test]
    fn clicking_outside_selection_with_active_tool_preserves_annotations() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(100.0, 100.0, 200.0, 150.0));
        session.phase = SnipPhase::Editing;
        session.set_active_tool(Some(AnnotationTool::Rect));

        session.begin_drag(LogicalPoint::new(120.0, 120.0));
        session.update_drag(LogicalPoint::new(180.0, 170.0));
        session.finish_drag();
        assert_eq!(session.annotations.items.len(), 1);

        // Stray click outside selection while Rect tool is active must preserve selection & annotations.
        session.begin_drag(LogicalPoint::new(20.0, 20.0));
        session.finish_drag();
        assert_eq!(
            session.selection,
            Some(LogicalRect::new(100.0, 100.0, 200.0, 150.0))
        );
        assert_eq!(session.annotations.items.len(), 1);
    }

    #[test]
    fn selection_stays_resizable_and_movable_with_active_tool_and_pins_annotations() {
        let mut s = SnipSession::new(1, Vec::new(), Vec::new());
        s.selection = Some(LogicalRect::new(100.0, 100.0, 300.0, 200.0));
        s.phase = SnipPhase::Editing;
        s.set_active_tool(Some(AnnotationTool::Rect));

        // Draw a Rect at desktop (200, 150) .. (280, 210) -> local (100, 50) .. (180, 110)
        s.begin_drag(LogicalPoint::new(200.0, 150.0));
        s.update_drag(LogicalPoint::new(280.0, 210.0));
        s.finish_drag();
        assert_eq!(s.annotations.items.len(), 1);

        // 1. With Rect tool STILL active, drag West selection edge left from x=100 -> x=60!
        s.begin_drag(LogicalPoint::new(100.0, 200.0));
        s.update_drag(LogicalPoint::new(60.0, 200.0));
        s.finish_drag();
        assert_eq!(
            s.selection,
            Some(LogicalRect::new(60.0, 100.0, 340.0, 200.0))
        );
        assert_eq!(s.active_tool, Some(AnnotationTool::Rect));
        // Rect stays pinned to exact desktop (200, 150) -> local x shifted by +40 to 140!
        match s.annotations.items[0].geometry {
            AnnotationGeometry::Rect { min, max, .. } => {
                assert!((min.x - 140.0).abs() < 0.01 && (max.x - 220.0).abs() < 0.01);
            }
            _ => panic!("expected Rect"),
        }

        // 2. Photoshop Space+drag pans entire selection while staying in Rect tool!
        s.begin_drag_with_space(LogicalPoint::new(250.0, 200.0), true);
        s.update_drag(LogicalPoint::new(270.0, 215.0));
        s.finish_drag();
        assert_eq!(
            s.selection,
            Some(LogicalRect::new(80.0, 115.0, 340.0, 200.0))
        );
        assert_eq!(s.active_tool, Some(AnnotationTool::Rect));
        match s.annotations.items[0].geometry {
            AnnotationGeometry::Rect { min, .. } => {
                // Desktop (200, 150) - new origin (80, 115) = local (120, 35)
                assert!((min.x - 120.0).abs() < 0.01 && (min.y - 35.0).abs() < 0.01);
            }
            _ => panic!("expected Rect"),
        }

        // 3. Alt symmetric resize around center & Shift aspect-locked corner resize
        let before_alt = s.selection.unwrap();
        let cx_before = before_alt.x + before_alt.width * 0.5;
        let cy_before = before_alt.y + before_alt.height * 0.5;
        s.begin_drag(LogicalPoint::new(before_alt.right(), before_alt.bottom()));
        s.update_drag_with_modifiers(
            LogicalPoint::new(before_alt.right() + 30.0, before_alt.bottom() + 10.0),
            true,
            true,
        );
        s.finish_drag();
        let after_alt = s.selection.unwrap();
        let cx_after = after_alt.x + after_alt.width * 0.5;
        let cy_after = after_alt.y + after_alt.height * 0.5;
        assert!((cx_after - cx_before).abs() < 0.1 && (cy_after - cy_before).abs() < 0.1);
        let ratio_before = before_alt.width / before_alt.height;
        let ratio_after = after_alt.width / after_alt.height;
        assert!((ratio_after - ratio_before).abs() < 0.02);

        // 4. Select tool dragging empty canvas inside selection repositions the capture frame
        let sel_pre_move = s.selection.unwrap();
        s.set_active_tool(Some(AnnotationTool::Select));
        s.begin_drag(LogicalPoint::new(
            sel_pre_move.x + 15.0,
            sel_pre_move.y + 15.0,
        ));
        s.update_drag(LogicalPoint::new(
            sel_pre_move.x + 35.0,
            sel_pre_move.y + 25.0,
        ));
        s.finish_drag();
        let sel_post_move = s.selection.unwrap();
        assert!((sel_post_move.x - (sel_pre_move.x + 20.0)).abs() < 0.01);
        assert!((sel_post_move.y - (sel_pre_move.y + 10.0)).abs() < 0.01);
    }

    #[test]
    fn step_number_multi_vertex_polyline_and_select_drag_with_undo() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(0.0, 0.0, 400.0, 300.0));
        session.phase = SnipPhase::Editing;

        // Drop 2 sequential step badges: ① and ②
        session.set_active_tool(Some(AnnotationTool::StepNumber));
        session.begin_drag(LogicalPoint::new(50.0, 50.0));
        session.finish_drag();
        session.begin_drag(LogicalPoint::new(120.0, 50.0));
        session.finish_drag();
        assert_eq!(session.annotations.items.len(), 2);
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::StepNumber { number: 1, .. }
        ));
        assert!(matches!(
            session.annotations.items[1].geometry,
            AnnotationGeometry::StepNumber { number: 2, .. }
        ));

        // Multi-vertex polyline via short clicks + hover + commit
        session.set_active_tool(Some(AnnotationTool::Polyline));
        session.begin_drag(LogicalPoint::new(20.0, 100.0));
        session.finish_drag();
        assert!(session.polyline_building);
        session.update_hover(LogicalPoint::new(80.0, 140.0));
        session.begin_drag(LogicalPoint::new(80.0, 140.0));
        session.finish_drag();
        session.update_hover(LogicalPoint::new(160.0, 110.0));
        session.begin_drag(LogicalPoint::new(160.0, 110.0));
        session.finish_drag();
        // Mis-click a 4th vertex, then press Backspace (`undo_last_polyline_vertex`) to pop it!
        session.update_hover(LogicalPoint::new(200.0, 180.0));
        session.begin_drag(LogicalPoint::new(200.0, 180.0));
        session.finish_drag();
        assert!(session.undo_last_polyline_vertex());
        session.commit_polyline_draft();
        assert!(!session.polyline_building);
        assert_eq!(session.annotations.items.len(), 3);
        assert!(matches!(
            &session.annotations.items[2].geometry,
            AnnotationGeometry::Polyline { points } if points.len() == 3
        ));

        // Select and drag step badge ① by (+30, +40), then undo back to (50, 50)
        session.set_active_tool(Some(AnnotationTool::Select));
        session.begin_drag(LogicalPoint::new(50.0, 50.0));
        session.update_drag(LogicalPoint::new(80.0, 90.0));
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::StepNumber { center, .. }
                if (center.x - 80.0).abs() < 1e-3 && (center.y - 90.0).abs() < 1e-3
        ));
        assert!(session.annotations.undo());
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::StepNumber { center, .. }
                if (center.x - 50.0).abs() < 1e-3 && (center.y - 50.0).abs() < 1e-3
        ));
    }

    #[test]
    fn per_tool_styles_stay_independent_and_shift_constrains_shapes() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(0.0, 0.0, 400.0, 300.0));
        session.phase = SnipPhase::Editing;

        // Configure Rect to Blue 8px
        session.set_active_tool(Some(AnnotationTool::Rect));
        session.update_active_style(|s| {
            s.color = Rgba8::rgb(59, 130, 246);
            s.stroke_width = 8.0;
        });

        // Switch to Brush -> configure to Green 5px
        session.set_active_tool(Some(AnnotationTool::Brush));
        session.update_active_style(|s| {
            s.color = Rgba8::rgb(34, 197, 94);
            s.stroke_width = 5.0;
        });

        // Switch back to Rect -> must restore Blue 8px!
        session.set_active_tool(Some(AnnotationTool::Rect));
        assert_eq!(session.current_style.color, Rgba8::rgb(59, 130, 246));
        assert!((session.current_style.stroke_width - 8.0).abs() < 1e-4);

        // Shift-constrained Rect draws a perfect square
        session.begin_drag(LogicalPoint::new(20.0, 20.0));
        session.update_drag_ex(LogicalPoint::new(120.0, 60.0), true);
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::Rect { min, max, .. }
                if ((max.x - min.x) - 100.0).abs() < 1e-3 && ((max.y - min.y) - 100.0).abs() < 1e-3
        ));

        // Spotlight drafts cleanly and preserves its own opacity
        session.set_active_tool(Some(AnnotationTool::Spotlight));
        session.begin_drag(LogicalPoint::new(40.0, 40.0));
        session.update_drag_ex(LogicalPoint::new(180.0, 140.0), false);
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[1].geometry,
            AnnotationGeometry::Spotlight { .. }
        ));

        let exported = session.export_tool_styles();
        assert_eq!(exported["rect"].color, Rgba8::rgb(59, 130, 246));
        assert_eq!(exported["brush"].color, Rgba8::rgb(34, 197, 94));
    }

    #[test]
    fn new_redactions_follow_the_present_setting() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(0.0, 0.0, 400.0, 300.0));
        session.phase = SnipPhase::Editing;
        // As saved from a session in which the setting was the other way round.
        let last = AnnotationStyle {
            mosaic_from_original: true,
            mosaic_shape: MosaicShape::Rect,
            ..AnnotationStyle::default_for_tool(AnnotationTool::Mosaic)
        };
        session
            .tool_styles
            .insert(AnnotationTool::Mosaic.config_key().into(), last);
        session.set_active_tool(Some(AnnotationTool::Mosaic));
        let cover = |session: &mut SnipSession, top: f32| {
            session.begin_drag(LogicalPoint::new(20.0, top));
            session.update_drag_ex(LogicalPoint::new(120.0, top + 40.0), false);
            session.finish_drag();
        };
        let drawn = |session: &SnipSession| -> Vec<bool> {
            let items = session.annotations.items.iter();
            items.map(|item| item.style.mosaic_from_original).collect()
        };

        cover(&mut session, 20.0);
        session.mosaic_from_original = true;
        cover(&mut session, 80.0);
        session.mosaic_from_original = false;
        cover(&mut session, 140.0);
        assert_eq!(drawn(&session), [false, true, false]);

        // A new style leaves older ones as they were drawn.
        session.set_active_tool(Some(AnnotationTool::Select));
        for (id, top) in [(0, 20.0), (1, 80.0)] {
            session.begin_drag(LogicalPoint::new(60.0, top + 20.0));
            session.finish_drag();
            let selected = session.annotations.selected_id;
            assert_eq!(selected, Some(session.annotations.items[id].id));
            session.current_style.mosaic_from_original = id == 0;
            session.update_active_style(|style| style.mosaic_block_size = 12);
            assert_eq!(session.annotations.items[id].style.mosaic_block_size, 12);
        }
        assert_eq!(drawn(&session), [false, true, false]);

        // In a replay they cover something new, too.
        let earlier = session.annotations.items.clone();
        session.mosaic_from_original = true;
        session.replay(LogicalRect::new(10.0, 0.0, 400.0, 300.0), earlier.clone());
        assert_eq!(drawn(&session), [true; 3]);
        session.mosaic_from_original = false;
        session.replay(LogicalRect::new(10.0, 0.0, 400.0, 300.0), earlier);
        assert_eq!(drawn(&session), [false; 3]);
    }

    #[test]
    fn each_redaction_key_stands_for_one_effect() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(0.0, 0.0, 400.0, 300.0));
        session.phase = SnipPhase::Editing;
        let mut press = |effect| {
            session.toggle_redaction(effect);
            session
                .active_tool
                .map(|tool| (tool, session.current_style.mosaic_effect))
        };
        let (mosaic, blur) = (MosaicEffect::Pixelate, MosaicEffect::Blur);
        let holding = |effect| Some((AnnotationTool::Mosaic, effect));

        // Whatever the tool did last, a key brings its own effect, or takes the other one over.
        assert_eq!(press(blur), holding(blur));
        assert_eq!(press(mosaic), holding(mosaic));
        assert_eq!(press(blur), holding(blur));
        // The same key again puts the tool down, like the keys of all other tools.
        assert_eq!(press(blur), None);
        assert_eq!(press(mosaic), holding(mosaic));
        assert_eq!(press(mosaic), None);
    }

    #[test]
    fn mosaic_tool_defaults_to_pixelate_26px_6px_and_supports_blur_and_rect() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(0.0, 0.0, 400.0, 300.0));
        session.phase = SnipPhase::Editing;

        // Default Mosaic tool matches 26px Pixelate Brush with 6px blocks
        session.set_active_tool(Some(AnnotationTool::Mosaic));
        assert_eq!(session.current_style.mosaic_effect, MosaicEffect::Pixelate);
        assert_eq!(session.current_style.mosaic_shape, MosaicShape::Brush);
        assert!((session.current_style.stroke_width - 26.0).abs() < 1e-4);
        assert_eq!(session.current_style.mosaic_block_size, 6);

        session.begin_drag(LogicalPoint::new(20.0, 40.0));
        session.update_drag(LogicalPoint::new(120.0, 40.0));
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::Mosaic { brush_radius, block_size: 6, .. }
                if (brush_radius - 13.0).abs() < 1e-4
        ));

        // Switch to Blur + Rectangle shape + Shift square constraint -> drafts RedactRect(Blur)
        session.update_active_style(|st| {
            st.mosaic_effect = MosaicEffect::Blur;
            st.mosaic_shape = MosaicShape::Rect;
        });
        session.begin_drag(LogicalPoint::new(50.0, 80.0));
        session.update_drag_ex(LogicalPoint::new(130.0, 110.0), true);
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[1].geometry,
            AnnotationGeometry::RedactRect { min, max, effect: MosaicEffect::Blur, .. }
                if ((max.x - min.x) - 80.0).abs() < 1e-3 && ((max.y - min.y) - 80.0).abs() < 1e-3
        ));

        // Switch to Blur + Brush -> drafts GaussianBlur
        session.update_active_style(|st| {
            st.mosaic_effect = MosaicEffect::Blur;
            st.mosaic_shape = MosaicShape::Brush;
        });
        session.begin_drag(LogicalPoint::new(20.0, 200.0));
        session.update_drag(LogicalPoint::new(90.0, 200.0));
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[2].geometry,
            AnnotationGeometry::GaussianBlur { .. }
        ));
    }

    #[test]
    fn select_handles_resize_rotate_arrow_endpoints_and_reedit_text_with_undo() {
        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(0.0, 0.0, 500.0, 400.0));
        session.phase = SnipPhase::Editing;

        // Draw an arrow from (40, 60) -> (180, 60)
        session.set_active_tool(Some(AnnotationTool::Arrow));
        session.begin_drag(LogicalPoint::new(40.0, 60.0));
        session.update_drag(LogicalPoint::new(180.0, 60.0));
        session.finish_drag();

        // Select the arrow, then drag its ArrowEnd handle down to (180, 180)
        session.set_active_tool(Some(AnnotationTool::Select));
        session.begin_drag(LogicalPoint::new(110.0, 60.0));
        session.finish_drag();
        assert!(session.annotations.selected_id.is_some());

        session.begin_drag(LogicalPoint::new(180.0, 60.0));
        session.update_drag_with_modifiers(LogicalPoint::new(180.0, 180.0), false, false);
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::Arrow { start, end, .. }
                if (start.x - 40.0).abs() < 1.0 && (end.y - 180.0).abs() < 1.0
        ));

        // Undo reverts arrow endpoint cleanly
        assert!(session.annotations.undo());
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::Arrow { end, .. } if (end.y - 60.0).abs() < 1.0
        ));

        // Verify default Text style is crisp white + #EF4444 red 3px outline with no background box
        session.set_active_tool(Some(AnnotationTool::Text));
        assert_eq!(session.current_style.color, Rgba8::rgb(255, 255, 255));
        assert_eq!(session.current_style.outline_color, Rgba8::rgb(239, 68, 68));
        assert_eq!(session.current_style.outline_width, 3.0);
        assert_eq!(
            session.current_style.text_effect,
            crate::annotation::TextEffect::Outline
        );
        assert_eq!(
            session.current_style.text_bg,
            crate::annotation::TextBackground::None
        );

        // Add text annotation, adjust style while typing (whole paragraph), then re-edit in Select mode
        session.begin_drag(LogicalPoint::new(50.0, 220.0));
        if let Some(ref mut td) = session.text_draft {
            td.set_content("Before".into());
        }
        session.update_active_style(|st| {
            st.text_effect = crate::annotation::TextEffect::Glow;
            st.text_italic = true;
        });
        assert!(session.text_draft.as_ref().unwrap().italic);
        session.commit_text_draft();
        assert_eq!(
            session.annotations.items[1].style.text_effect,
            crate::annotation::TextEffect::Glow
        );
        assert!(session.annotations.items[1].style.text_italic);

        session.set_active_tool(Some(AnnotationTool::Select));
        assert!(session.begin_edit_text_at(LogicalPoint::new(70.0, 232.0)));
        if let Some(ref mut td) = session.text_draft {
            td.set_content("After Edited".into());
        }
        // Restyling while re-editing in Select mode syncs the active draft and commits in one undo step
        session.update_active_style(|st| {
            st.text_bold = false;
            st.text_effect = crate::annotation::TextEffect::Emboss3d;
        });
        assert!(!session.text_draft.as_ref().unwrap().bold);
        session.commit_text_draft();
        assert!(matches!(
            &session.annotations.items[1].geometry,
            AnnotationGeometry::Text { content, bold: false, .. } if content == "After Edited"
        ));
        assert_eq!(
            session.annotations.items[1].style.text_effect,
            crate::annotation::TextEffect::Emboss3d
        );
        // Single Undo reverts BOTH content and style back to pre-edit state cleanly
        assert!(session.annotations.undo());
        assert!(matches!(
            &session.annotations.items[1].geometry,
            AnnotationGeometry::Text { content, .. } if content == "Before"
        ));
        assert_eq!(
            session.annotations.items[1].style.text_effect,
            crate::annotation::TextEffect::Glow
        );
    }

    #[test]
    fn all_twelve_tools_full_lifecycle_matrix() {
        use crate::annotation::{
            ArrowStyle, MosaicShape, ShapeFillMode, StrokeAlign, StrokeDash, TextBackground,
            TextEffect,
        };

        let mut session = SnipSession::new(1, Vec::new(), Vec::new());
        session.selection = Some(LogicalRect::new(0.0, 0.0, 800.0, 600.0));
        session.phase = SnipPhase::Editing;

        // 1. Rect: up-left drag normalizes min <= max, supports Filled+Outline+Rotate+Resize
        session.set_active_tool(Some(AnnotationTool::Rect));
        session.update_active_style(|st| {
            st.set_fill_mode(ShapeFillMode::StrokeAndFill);
            st.stroke_align = StrokeAlign::Outside;
            st.stroke_dash = StrokeDash::Dashed;
            st.outline_width = 2.0;
            st.corner_radius = 8.0;
        });
        session.begin_drag(LogicalPoint::new(140.0, 120.0));
        session.update_drag(LogicalPoint::new(40.0, 40.0));
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[0].geometry,
            AnnotationGeometry::Rect { min, max, .. } if min.x <= max.x && min.y <= max.y
        ));

        // 2. Ellipse: Shift forces perfect circle
        session.set_active_tool(Some(AnnotationTool::Ellipse));
        session.begin_drag(LogicalPoint::new(200.0, 40.0));
        session.update_drag_with_modifiers(LogicalPoint::new(300.0, 80.0), true, false);
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[1].geometry,
            AnnotationGeometry::Ellipse { radii, .. } if (radii.x - radii.y).abs() < 0.5
        ));

        // 3. Arrow: Tapered -> Single -> Double + Shift 45°
        session.set_active_tool(Some(AnnotationTool::Arrow));
        session.update_active_style(|st| st.arrow_style = ArrowStyle::Double);
        session.begin_drag(LogicalPoint::new(350.0, 60.0));
        session.update_drag_with_modifiers(LogicalPoint::new(460.0, 70.0), true, false);
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[2].geometry,
            AnnotationGeometry::Arrow { start, end, .. } if (end.y - start.y).abs() < 1.0
        ));

        // 4. Polyline: multi-vertex click + Shift 45° hover snap + commit
        session.set_active_tool(Some(AnnotationTool::Polyline));
        session.begin_drag(LogicalPoint::new(40.0, 200.0));
        session.finish_drag();
        assert!(session.polyline_building);
        session.update_hover_with_modifiers(LogicalPoint::new(140.0, 210.0), true);
        session.begin_drag(LogicalPoint::new(140.0, 200.0));
        session.update_hover_with_modifiers(LogicalPoint::new(220.0, 275.0), true);
        session.commit_polyline_draft();
        assert!(matches!(
            &session.annotations.items[3].geometry,
            AnnotationGeometry::Polyline { points } if points.len() >= 2
        ));

        // 5. Brush (Freehand)
        session.set_active_tool(Some(AnnotationTool::Brush));
        session.begin_drag(LogicalPoint::new(260.0, 200.0));
        session.update_drag(LogicalPoint::new(310.0, 230.0));
        session.update_drag(LogicalPoint::new(360.0, 210.0));
        session.finish_drag();
        assert!(matches!(
            &session.annotations.items[4].geometry,
            AnnotationGeometry::Freehand {
                is_highlighter: false,
                ..
            }
        ));

        // 6. Highlighter (Translucent Freehand)
        session.set_active_tool(Some(AnnotationTool::Highlighter));
        session.begin_drag(LogicalPoint::new(400.0, 200.0));
        session.update_drag(LogicalPoint::new(500.0, 200.0));
        session.finish_drag();
        assert!(matches!(
            &session.annotations.items[5].geometry,
            AnnotationGeometry::Freehand {
                is_highlighter: true,
                ..
            }
        ));

        // 7. Spotlight (Up-left drag normalized)
        session.set_active_tool(Some(AnnotationTool::Spotlight));
        session.begin_drag(LogicalPoint::new(660.0, 260.0));
        session.update_drag(LogicalPoint::new(540.0, 180.0));
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[6].geometry,
            AnnotationGeometry::Spotlight { min, max, .. } if min.x <= max.x && min.y <= max.y
        ));

        // 8. StepNumber: click stamp + rotate needs rich bitmap
        session.set_active_tool(Some(AnnotationTool::StepNumber));
        session.begin_drag(LogicalPoint::new(80.0, 340.0));
        session.finish_drag();
        assert!(matches!(
            session.annotations.items[7].geometry,
            AnnotationGeometry::StepNumber { number: 1, .. }
        ));
        session.annotations.items[7].rotation_rad = 25.0_f32.to_radians();
        assert!(session.annotations.items[7].needs_rich_text_bitmap());

        // 9. Mosaic: horizontal stroke resize must stay vertically centered (no top-edge collapse)
        session.set_active_tool(Some(AnnotationTool::Mosaic));
        session.update_active_style(|st| {
            st.mosaic_effect = MosaicEffect::Pixelate;
            st.mosaic_shape = MosaicShape::Brush;
            st.stroke_width = 26.0;
        });
        session.begin_drag(LogicalPoint::new(150.0, 340.0));
        session.update_drag(LogicalPoint::new(290.0, 340.0));
        session.finish_drag();
        let before_mosaic = session.annotations.items[8].clone();
        let resized_mosaic = AnnotationItem::resize_with_handle(
            &before_mosaic,
            ResizeHandle::South,
            Vec2::new(220.0, 400.0),
            false,
            false,
        );
        if let AnnotationGeometry::Mosaic { strokes, .. } = &resized_mosaic.geometry {
            let avg_y: f32 = strokes.iter().map(|p| p.y).sum::<f32>() / strokes.len() as f32;
            // Resized box spans ~[327..400], centered around ~363.5 (must NOT collapse to ~340)
            assert!(
                avg_y > 350.0,
                "horizontal mosaic collapsed vertically: avg_y={avg_y}"
            );
        } else {
            panic!("expected Mosaic geometry");
        }

        // 10. Text: default white + red outline, live switches across all 5 effects + 3 bg modes
        session.set_active_tool(Some(AnnotationTool::Text));
        session.begin_drag(LogicalPoint::new(360.0, 330.0));
        if let Some(ref mut td) = session.text_draft {
            td.set_content("All Tools".into());
        }
        for fx in [
            TextEffect::Outline,
            TextEffect::Shadow,
            TextEffect::Glow,
            TextEffect::Emboss3d,
            TextEffect::None,
        ] {
            session.update_active_style(|st| st.text_effect = fx);
            assert_eq!(session.current_style.text_effect, fx);
        }
        session.update_active_style(|st| {
            st.text_bg = TextBackground::Bordered;
            st.text_effect = TextEffect::Outline;
            st.outline_width = 3.0;
        });
        session.commit_text_draft();
        assert_eq!(session.annotations.items.len(), 10);

        // 11. Select: every single created item resolves its exact owning tool_kind() & can rotate/delete
        session.set_active_tool(Some(AnnotationTool::Select));
        let expected_tools = [
            AnnotationTool::Rect,
            AnnotationTool::Ellipse,
            AnnotationTool::Arrow,
            AnnotationTool::Polyline,
            AnnotationTool::Brush,
            AnnotationTool::Highlighter,
            AnnotationTool::Spotlight,
            AnnotationTool::StepNumber,
            AnnotationTool::Mosaic,
            AnnotationTool::Text,
        ];
        for (idx, expected) in expected_tools.into_iter().enumerate() {
            assert_eq!(session.annotations.items[idx].tool_kind(), expected);
        }

        // 12. Eraser: erases item under cursor and Undo restores it cleanly
        let count_before = session.annotations.items.len();
        session.set_active_tool(Some(AnnotationTool::Eraser));
        session.begin_drag(LogicalPoint::new(80.0, 340.0));
        session.finish_drag();
        assert_eq!(session.annotations.items.len(), count_before - 1);
        assert!(session.annotations.undo());
        assert_eq!(session.annotations.items.len(), count_before);
    }

    #[test]
    fn text_draft_vscode_cursor_navigation_selection_and_ime_splicing() {
        let mut td = TextDraft::new(Vec2::new(10.0, 20.0), String::new(), true, false, None);
        td.insert_str("hello world\nab\n123456 你好世界");
        assert_eq!(td.cursor, td.content.len());
        assert!(td.selection_range().is_none());

        // Move to start of line 3, then move up twice preserving preferred_col across short line "ab"
        td.move_line_start(false);
        assert_eq!(&td.content[td.cursor..], "123456 你好世界");
        for _ in 0..5 {
            td.move_right(false);
        }
        assert_eq!(TextDraft::line_col_in_text(&td.content, td.cursor), (2, 5));
        td.move_up(false);
        // Line 2 is "ab" (len 2), clamped to col 2 while preferred_col remains 5
        assert_eq!(TextDraft::line_col_in_text(&td.content, td.cursor), (1, 2));
        td.move_up(false);
        // Line 1 is "hello world", returns to col 5 ("hello| world")
        assert_eq!(TextDraft::line_col_in_text(&td.content, td.cursor), (0, 5));

        // Word navigation & Shift-selection on line 1
        td.move_word_right(true);
        assert_eq!(td.selected_text(), Some(" world"));
        // Replacing selected range inserts cleanly at mid-text
        td.insert_str(" PinPaste");
        assert!(td.content.starts_with("hello PinPaste\n"));

        // Word deletion backward removes "PinPaste"
        td.delete_word_backward();
        assert!(td.content.starts_with("hello \n"));

        // Move to end of doc and test CJK word jump + Shift selection
        td.move_doc_end(false);
        td.move_word_left(true);
        assert_eq!(td.selected_text(), Some("你好世界"));
        // Collapse selection left
        td.move_left(false);
        assert!(td.selection_range().is_none());
        assert_eq!(&td.content[td.cursor..], "你好世界");

        // Mid-text IME composition splicing via UTF-16 range
        let caret_u16 = TextDraft::utf8_to_utf16(&td.content, td.cursor);
        td.replace_and_mark_utf16_range(Some((caret_u16, caret_u16)), "pin");
        let (display, disp_caret, mk_range, sel_range) = td.display_snapshot();
        assert!(display.ends_with("123456 pin你好世界"));
        assert!(sel_range.is_none());
        assert_eq!(mk_range.map(|(s, e)| &display[s..e]), Some("pin"));
        assert_eq!(disp_caret, mk_range.unwrap().1);
        // Commit IME preedit splices in-place before "你好世界"
        td.commit_marked();
        assert!(td.content.ends_with("123456 pin你好世界"));
        assert_eq!(&td.content[td.cursor..], "你好世界");

        // Delete to line start / end
        td.delete_to_line_end();
        assert!(td.content.ends_with("123456 pin"));
        td.delete_to_line_start();
        assert!(td.content.ends_with("\nab\n"));

        // Select all & backspace clears cleanly
        td.select_all();
        assert_eq!(td.selected_text(), Some(td.content.as_str()));
        td.backspace();
        assert!(td.content.is_empty());
        assert_eq!(td.cursor, 0);
    }

    #[test]
    fn polyline_live_restyle_double_tap_resilience_and_fullscreen_pinning() {
        let mut s = SnipSession::new(1, Vec::new(), Vec::new());
        s.selection = Some(LogicalRect::new(200.0, 150.0, 400.0, 300.0));
        s.phase = SnipPhase::Editing;
        s.set_active_tool(Some(AnnotationTool::Polyline));

        // Click 1 at (250, 200) -> local (50, 50)
        s.begin_drag(LogicalPoint::new(250.0, 200.0));
        s.finish_drag();
        assert!(s.polyline_building);

        // Accidental micro double-tap at (250.5, 200.5) (< 2px) must NOT add a duplicate zero-length vertex!
        s.update_hover(LogicalPoint::new(250.5, 200.5));
        s.begin_drag(LogicalPoint::new(250.5, 200.5));
        s.finish_drag();

        // Click 2 at (360, 240) and Click 3 at (480, 190)
        s.update_hover(LogicalPoint::new(360.0, 240.0));
        s.begin_drag(LogicalPoint::new(360.0, 240.0));
        s.finish_drag();
        s.update_hover(LogicalPoint::new(480.0, 190.0));
        s.begin_drag(LogicalPoint::new(480.0, 190.0));
        s.finish_drag();

        // Live-restyle color + dashed + outer border WHILE `polyline_building == true`!
        s.update_active_style(|st| {
            st.color = Rgba8::rgb(59, 130, 246);
            st.stroke_dash = crate::annotation::StrokeDash::Dashed;
            st.outline_width = 2.0;
        });
        assert_eq!(
            s.annotations.draft.as_ref().unwrap().style.color,
            Rgba8::rgb(59, 130, 246)
        );
        assert_eq!(
            s.annotations.draft.as_ref().unwrap().style.stroke_dash,
            crate::annotation::StrokeDash::Dashed
        );

        // Commit polyline -> must succeed with 3 clean vertices and the live-updated style
        s.commit_polyline_draft();
        assert!(!s.polyline_building);
        assert_eq!(s.annotations.items.len(), 1);
        let item = &s.annotations.items[0];
        assert_eq!(item.style.color, Rgba8::rgb(59, 130, 246));
        assert_eq!(
            item.style.stroke_dash,
            crate::annotation::StrokeDash::Dashed
        );
        assert_eq!(item.style.outline_width, 2.0);
        match &item.geometry {
            AnnotationGeometry::Polyline { points } => {
                assert_eq!(points.len(), 3);
                // First vertex at desktop (250.5, 200.5) -> local (50.5, 50.5)
                assert!((points[0].x - 50.5).abs() < 1.0 && (points[0].y - 50.5).abs() < 1.0);
            }
            _ => panic!("expected Polyline"),
        }

        // Expanding to fullscreen (0, 0, 1920, 1080) via `select_rect` (Cmd/Ctrl+A) must keep
        // existing annotations pinned 1:1 to desktop coordinates (50.5 + 200 = 250.5, 50.5 + 150 = 200.5)!
        s.select_rect(LogicalRect::new(0.0, 0.0, 1920.0, 1080.0));
        match &s.annotations.items[0].geometry {
            AnnotationGeometry::Polyline { points } => {
                assert!((points[0].x - 250.5).abs() < 1.0 && (points[0].y - 200.5).abs() < 1.0);
                assert!((points[2].x - 480.0).abs() < 1.0 && (points[2].y - 190.0).abs() < 1.0);
            }
            _ => panic!("expected Polyline"),
        }
    }

    #[test]
    fn visual_z_order_style_coalescing_step_undo_and_dual_monitor_ownership_are_deterministic() {
        // Dual monitors: Left 2x Retina (0,0..1440x900) + Right 1x (1440,0..1920x1080)
        let d_left = CapturedDisplay {
            monitor: MonitorInfo {
                id: DisplayId(1),
                name: "Left-2x".into(),
                is_primary: true,
                logical_bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
                physical_bounds: crate::geometry::PhysicalRect::new(0, 0, 2880, 1800),
                scale_factor: 2.0,
            },
            frame: BgraFrame::from_rgba(16, 16, &vec![20u8; 16 * 16 * 4]),
            mosaic_cache: None,
            blur_cache: None,
        };
        let d_right = CapturedDisplay {
            monitor: MonitorInfo {
                id: DisplayId(2),
                name: "Right-1x".into(),
                is_primary: false,
                logical_bounds: LogicalRect::new(1440.0, 0.0, 1920.0, 1080.0),
                physical_bounds: crate::geometry::PhysicalRect::new(2880, 0, 1920, 1080),
                scale_factor: 1.0,
            },
            frame: BgraFrame::from_rgba(16, 16, &vec![40u8; 16 * 16 * 4]),
            mosaic_cache: None,
            blur_cache: None,
        };
        let mut s = SnipSession::new(99, vec![d_left, d_right], Vec::new());

        // Cross-monitor selection spanning (1200, 100, 500, 300) -> max scale is 2.0 (Retina!),
        // bottom-right is on Display 2 (toolbar owner), top-left is on Display 1 (badge owner)!
        let cross_sel = LogicalRect::new(1200.0, 100.0, 500.0, 300.0);
        s.select_rect(cross_sel);
        assert_eq!(s.toolbar_owner_display(), Some(DisplayId(2)));
        assert_eq!(s.badge_owner_display(cross_sel), Some(DisplayId(1)));
        assert!((s.effective_scale_for_rect(cross_sel) - 2.0).abs() < 1e-4);
        assert_eq!(s.export_size_for_rect(cross_sel), (1000, 600));
        // On one display the size follows the rounded edges, like the exported crop.
        let between_pixels = LogicalRect::new(1500.5, 100.4, 100.0, 100.2);
        assert_eq!(s.export_size_for_rect(between_pixels), (100, 101));

        // Even when selection top-left is panned slightly off-screen (-20, -15), BOTH toolbar and
        // dimension badge still have exactly ONE deterministic owner display!
        let off_sel = LogicalRect::new(-20.0, -15.0, 300.0, 200.0);
        s.select_rect(off_sel);
        assert_eq!(s.toolbar_owner_display(), Some(DisplayId(1)));
        assert_eq!(s.badge_owner_display(off_sel), Some(DisplayId(1)));

        // Reset to clean selection (100, 100, 400, 300)
        s.select_rect(LogicalRect::new(100.0, 100.0, 400.0, 300.0));

        // 1. Draw a foreground Rect at desktop (150, 150)..(250, 250) -> local (50, 50)..(150, 150)
        s.set_active_tool(Some(AnnotationTool::Rect));
        s.begin_drag(LogicalPoint::new(150.0, 150.0));
        s.update_drag(LogicalPoint::new(250.0, 250.0));
        s.finish_drag();
        let rect_id = s.annotations.items[0].id;

        // 2. Draw a Mosaic RedactRect AFTER the Rect covering the exact same border (higher z_index,
        //    but rendered in the bottom Redaction pass!)
        s.set_active_tool(Some(AnnotationTool::Mosaic));
        s.update_active_style(|st| st.mosaic_shape = crate::annotation::MosaicShape::Rect);
        s.begin_drag(LogicalPoint::new(140.0, 140.0));
        s.update_drag(LogicalPoint::new(260.0, 260.0));
        s.finish_drag();

        // 3. Switch to Select and click on the Rect's top border at desktop (200, 150):
        //    Visual z-order (`Foreground > Spotlight > Redaction`) MUST pick the foreground Rect!
        s.set_active_tool(Some(AnnotationTool::Select));
        s.begin_drag(LogicalPoint::new(200.0, 150.0));
        s.finish_drag();
        assert_eq!(s.annotations.selected_id, Some(rect_id));

        // 4. Simulate 15 continuous scrubber/color-wheel drag frames (`style_coalesce_active = true`):
        //    a SINGLE `undo_committed_annotation()` must revert all 15 frames back to initial width!
        let initial_width = s.annotations.items[0].style.stroke_width;
        s.style_coalesce_active = false;
        for step in 1..=15 {
            s.update_active_style(|st| st.stroke_width = initial_width + step as f32);
            s.style_coalesce_active = true;
        }
        s.style_coalesce_active = false;
        assert!((s.annotations.items[0].style.stroke_width - (initial_width + 15.0)).abs() < 1e-4);
        assert!(s.undo_committed_annotation());
        assert!((s.annotations.items[0].style.stroke_width - initial_width).abs() < 1e-4);

        // 5. StepNumber undo & delete sync `s.step_counter` immediately!
        s.set_active_tool(Some(AnnotationTool::StepNumber));
        assert_eq!(s.step_counter, 1);
        s.begin_drag(LogicalPoint::new(300.0, 200.0));
        s.finish_drag();
        assert_eq!(s.step_counter, 2);
        assert!(s.undo_committed_annotation());
        assert_eq!(s.step_counter, 1);
        assert!(s.redo_committed_annotation());
        assert_eq!(s.step_counter, 2);
    }

    #[test]
    fn brush_default_brand_red_zero_deadzone_live_tip_and_bezier_hit_test() {
        let mut s = SnipSession::new(1, Vec::new(), Vec::new());
        s.select_rect(LogicalRect::new(0.0, 0.0, 500.0, 500.0));
        s.set_active_tool(Some(AnnotationTool::Brush));

        assert_eq!(
            s.current_style.color,
            crate::annotation::DEFAULT_ANNOTATION_RED
        );
        assert_eq!(
            s.current_style.fill_color,
            crate::annotation::DEFAULT_ANNOTATION_RED
        );
        assert_eq!(s.current_style.outline_color, Rgba8::rgb(255, 255, 255));
        assert!((s.current_style.stroke_width - 4.0).abs() < 1e-4);

        // 1. Stationary / sub-0.25px synthetic drag replay returns `false` (no redundant 4K repaint)
        s.begin_drag(LogicalPoint::new(100.0, 200.0));
        assert!(!s.update_drag_with_modifiers_changed(
            LogicalPoint::new(100.1, 200.1),
            false,
            false
        ));

        // 2. Zero-dead-zone live tip: >= 0.4px move appends live tip; < 1.5px slides tip in-place
        assert!(s.update_drag_with_modifiers_changed(
            LogicalPoint::new(100.8, 200.0),
            false,
            false
        ));
        match &s.annotations.draft.as_ref().unwrap().geometry {
            AnnotationGeometry::Freehand { points, .. } => assert_eq!(points.len(), 2),
            _ => panic!("expected Freehand draft"),
        }
        assert!(s.update_drag_with_modifiers_changed(
            LogicalPoint::new(101.2, 200.0),
            false,
            false
        ));
        match &s.annotations.draft.as_ref().unwrap().geometry {
            AnnotationGeometry::Freehand { points, .. } => {
                assert_eq!(points.len(), 2);
                assert!((points[1].pos.x - 101.2).abs() < 1e-4);
            }
            _ => panic!("expected Freehand draft"),
        }

        // 3. >= 1.5px locks spine vertex; subsequent moves advance a smooth curved arc
        assert!(s.update_drag_with_modifiers_changed(LogicalPoint::new(200.0, 40.0), false, false));
        assert!(s.update_drag_with_modifiers_changed(
            LogicalPoint::new(300.0, 200.0),
            false,
            false
        ));
        s.finish_drag();

        assert_eq!(s.annotations.items.len(), 1);
        let item = &s.annotations.items[0];
        // 3-point C1 midpoint quadratic Bezier `(100,200) -> (200,40) -> (300,200)`:
        // m0 = (150, 120), ctrl = (200, 40), m1 = (250, 120) -> apex at t=0.5 is (200, 80)!
        assert!(
            item.hit_test(Vec2::new(200.0, 80.0), 5.0),
            "hit_test must match the rendered C1 quadratic Bezier apex at (200, 80)"
        );
        assert!(
            !item.hit_test(Vec2::new(200.0, 40.0), 5.0),
            "hit_test must not false-trigger at unrendered raw control point (200, 40)"
        );
    }

    #[test]
    fn release_without_move_and_export_during_redaction_preserve_the_stroke() {
        let mut s = SnipSession::new(1, Vec::new(), Vec::new());
        s.begin_drag(LogicalPoint::new(0., 0.));
        s.finish_drag_at(LogicalPoint::new(500., 400.), false, false);
        assert_eq!(s.selection.unwrap().width, 500.);
        s.set_active_tool(Some(AnnotationTool::Brush));
        s.begin_drag(LogicalPoint::new(50., 50.));
        s.finish_drag_at(LogicalPoint::new(200., 120.), false, false);
        let AnnotationGeometry::Freehand { points, .. } = &s.annotations.items[0].geometry else {
            panic!()
        };
        assert_eq!(points.last().unwrap().pos, Vec2::new(200., 120.));
        s.set_active_tool(Some(AnnotationTool::Mosaic));
        s.begin_drag(LogicalPoint::new(70., 200.));
        s.update_drag(LogicalPoint::new(350., 200.));
        s.prepare_export();
        assert!(s.annotations.items.last().unwrap().is_redaction());
        assert!(s.annotations.draft.is_none());
    }

    #[test]
    fn shift_polyline_locks_the_previewed_vertex() {
        let mut s = SnipSession::new(1, Vec::new(), Vec::new());
        s.select_rect(LogicalRect::new(0., 0., 500., 400.));
        s.set_active_tool(Some(AnnotationTool::Polyline));
        s.begin_drag(LogicalPoint::new(50., 50.));
        s.finish_drag();
        let next = LogicalPoint::new(190., 65.);
        s.update_hover_with_modifiers(next, true);
        s.begin_drag_with_modifiers(next, false, true);
        s.commit_polyline_draft();
        let AnnotationGeometry::Polyline { points } = &s.annotations.items[0].geometry else {
            panic!()
        };
        assert_eq!(points[1].y, 50.);
    }
}
