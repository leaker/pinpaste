use crate::PlatformResult;

/// Offline OS-native text recognition service (e.g., macOS Apple Vision `VNRecognizeTextRequest`).
pub trait OcrService: Send + Sync {
    /// Extract multi-line recognized text (Chinese + English) from an encoded PNG image.
    fn recognize_text(&self, png_bytes: &[u8]) -> PlatformResult<String>;
}

pub struct NativeOcrService;

impl NativeOcrService {
    pub fn new() -> Self {
        Self
    }
}

impl Default for NativeOcrService {
    fn default() -> Self {
        Self::new()
    }
}

impl OcrService for NativeOcrService {
    fn recognize_text(&self, png_bytes: &[u8]) -> PlatformResult<String> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::recognize_text_png(png_bytes)
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = png_bytes;
            Err(crate::PlatformError::Unsupported(
                "offline OCR is currently implemented on macOS Vision",
            ))
        }
    }
}
