use std::io::Cursor;
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, ImageEncoder, ImageFormat};
use pinpaste_core::config::OutputImageFormat;
use pinpaste_core::snip::BgraFrame;

use crate::RenderError;

pub fn encode_frame(
    frame: &BgraFrame,
    format: OutputImageFormat,
    jpeg_quality: u8,
) -> Result<Vec<u8>, RenderError> {
    if frame.width == 0 || frame.height == 0 {
        return Err(RenderError::InvalidDimensions {
            width: frame.width,
            height: frame.height,
        });
    }
    let rgba = frame.to_rgba_vec();
    let mut out = Vec::new();
    match format {
        OutputImageFormat::Png => {
            // Fast lossless PNG compression (`CompressionType::Fast` + `FilterType::Sub`) encodes
            // 4K UI screenshots ~4x faster so `Enter` -> `Cmd+V` clipboard paste is instantaneous.
            let encoder =
                PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub);
            encoder.write_image(&rgba, frame.width, frame.height, ColorType::Rgba8.into())?;
        }
        OutputImageFormat::Jpeg => {
            let mut rgb = Vec::with_capacity((frame.width * frame.height * 3) as usize);
            for px in rgba.as_chunks::<4>().0 {
                rgb.extend_from_slice(&px[0..3]);
            }
            let encoder = JpegEncoder::new_with_quality(&mut out, jpeg_quality.clamp(1, 100));
            encoder.write_image(&rgb, frame.width, frame.height, ColorType::Rgb8.into())?;
        }
        OutputImageFormat::WebP => {
            let mut cursor = Cursor::new(&mut out);
            let dyn_img = image::RgbaImage::from_raw(frame.width, frame.height, rgba)
                .ok_or(RenderError::PixmapAllocationFailed)?;
            dyn_img.write_to(&mut cursor, ImageFormat::WebP)?;
        }
    }
    Ok(out)
}

pub fn decode_image_bytes(bytes: &[u8]) -> Result<BgraFrame, RenderError> {
    let img = image::load_from_memory(bytes)?.to_rgba8();
    let (w, h) = img.dimensions();
    Ok(BgraFrame::from_rgba(w, h, img.as_raw()))
}

pub fn decode_image_file(path: &Path) -> Result<BgraFrame, RenderError> {
    let bytes = std::fs::read(path)?;
    decode_image_bytes(&bytes)
}
