use std::path::{Path, PathBuf};

use clipboard_rs::common::RustImage;
use clipboard_rs::{Clipboard, ClipboardContext, ContentFormat, RustImageData};
use pinpaste_core::color::Rgba8;
use pinpaste_core::snip::BgraFrame;

use crate::{PlatformError, PlatformResult};

#[derive(Debug, Clone)]
pub enum ClipboardPayload {
    Image(BgraFrame),
    ImageFiles(Vec<PathBuf>),
    Color {
        color: Rgba8,
        source_text: String,
    },
    Html {
        html: String,
        plain_fallback: Option<String>,
    },
    PlainText(String),
}

pub trait ClipboardService: Send + Sync {
    fn read_pinnable_content(&self) -> PlatformResult<Option<ClipboardPayload>>;
    /// Read raw plain text directly from the OS clipboard for standard text-input paste (`Cmd/Ctrl+V`).
    fn read_text(&self) -> PlatformResult<Option<String>> {
        match self.read_pinnable_content()? {
            Some(ClipboardPayload::PlainText(t)) => Ok(Some(t)),
            Some(ClipboardPayload::Color { source_text, .. }) => Ok(Some(source_text)),
            Some(ClipboardPayload::Html {
                plain_fallback: Some(t),
                ..
            }) => Ok(Some(t)),
            _ => Ok(None),
        }
    }
    fn write_image_png(&self, png_bytes: &[u8]) -> PlatformResult<()>;
    fn write_text(&self, text: &str) -> PlatformResult<()>;
}

pub struct ClipboardRsService;

impl ClipboardRsService {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ClipboardRsService {
    fn default() -> Self {
        Self::new()
    }
}

/// Decode a clipboard file path or `file://` URI (including UTF-8 percent-encoded Chinese/spaces)
/// into a native filesystem `PathBuf`.
pub fn parse_clipboard_file_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("file://") {
        let without_host = rest.strip_prefix("localhost").unwrap_or(rest);
        let decoded = percent_decode_utf8(without_host);
        // On Windows, `file:///C:/foo.png` yields `/C:/foo.png`; strip the leading slash.
        #[cfg(target_os = "windows")]
        let decoded =
            if decoded.len() >= 3 && decoded.starts_with('/') && decoded.as_bytes()[2] == b':' {
                decoded[1..].to_string()
            } else {
                decoded
            };
        PathBuf::from(decoded)
    } else {
        PathBuf::from(trimmed)
    }
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_supported_image_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif"
    )
}

impl ClipboardService for ClipboardRsService {
    fn read_pinnable_content(&self) -> PlatformResult<Option<ClipboardPayload>> {
        let ctx = ClipboardContext::new().map_err(|e| PlatformError::Clipboard(e.to_string()))?;

        // Priority 1: Direct raster image on clipboard.
        if ctx.has(ContentFormat::Image)
            && let Ok(img) = ctx.get_image()
            && let Ok(rgba) = img.to_rgba8()
        {
            let (w, h) = rgba.dimensions();
            if w > 0 && h > 0 {
                return Ok(Some(ClipboardPayload::Image(BgraFrame::from_rgba(
                    w,
                    h,
                    rgba.as_raw(),
                ))));
            }
        }

        // Priority 2: Copied file paths pointing to image files (with UTF-8 URL decoding).
        if ctx.has(ContentFormat::Files)
            && let Ok(files) = ctx.get_files()
        {
            let image_paths: Vec<PathBuf> = files
                .into_iter()
                .map(|raw| parse_clipboard_file_path(&raw))
                .filter(|p| p.exists() && is_supported_image_file(p))
                .collect();
            if !image_paths.is_empty() {
                return Ok(Some(ClipboardPayload::ImageFiles(image_paths)));
            }
        }

        // Priority 3: Color literal in plain text (`#FF6B00`, `rgb(...)`, `rgba(...)`).
        let plain_text = if ctx.has(ContentFormat::Text) {
            ctx.get_text().ok().filter(|s| !s.trim().is_empty())
        } else {
            None
        };

        if let Some(ref text) = plain_text
            && let Some(color) = Rgba8::parse_str(text)
        {
            return Ok(Some(ClipboardPayload::Color {
                color,
                source_text: text.trim().to_string(),
            }));
        }

        // Priority 4: HTML snippet.
        if ctx.has(ContentFormat::Html)
            && let Ok(html) = ctx.get_html()
            && !html.trim().is_empty()
        {
            return Ok(Some(ClipboardPayload::Html {
                html,
                plain_fallback: plain_text,
            }));
        }

        // Priority 5: Plain text.
        if let Some(text) = plain_text {
            return Ok(Some(ClipboardPayload::PlainText(text)));
        }

        Ok(None)
    }

    fn read_text(&self) -> PlatformResult<Option<String>> {
        let ctx = ClipboardContext::new().map_err(|e| PlatformError::Clipboard(e.to_string()))?;
        if !ctx.has(ContentFormat::Text) {
            return Ok(None);
        }
        match ctx.get_text() {
            Ok(t) if !t.is_empty() => Ok(Some(t)),
            _ => Ok(None),
        }
    }

    fn write_image_png(&self, png_bytes: &[u8]) -> PlatformResult<()> {
        let ctx = ClipboardContext::new().map_err(|e| PlatformError::Clipboard(e.to_string()))?;
        let img = RustImageData::from_bytes(png_bytes)
            .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
        ctx.set_image(img)
            .map_err(|e| PlatformError::Clipboard(e.to_string()))
    }

    fn write_text(&self, text: &str) -> PlatformResult<()> {
        let ctx = ClipboardContext::new().map_err(|e| PlatformError::Clipboard(e.to_string()))?;
        ctx.set_text(text.to_string())
            .map_err(|e| PlatformError::Clipboard(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_percent_encoded_chinese_and_spaces_in_file_urls() {
        let path =
            parse_clipboard_file_path("file:///Users/demo/Desktop/%E6%88%AA%E5%9B%BE%202026.png");
        assert_eq!(path, PathBuf::from("/Users/demo/Desktop/截图 2026.png"));

        let localhost = parse_clipboard_file_path("file://localhost/tmp/a%20b%2Bc.webp");
        assert_eq!(localhost, PathBuf::from("/tmp/a b+c.webp"));

        let plain = parse_clipboard_file_path("/tmp/普通路径 1.jpg");
        assert_eq!(plain, PathBuf::from("/tmp/普通路径 1.jpg"));
    }
}
