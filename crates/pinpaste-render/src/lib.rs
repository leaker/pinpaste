pub mod codec;
pub mod compositor;
pub mod filters;
pub mod magnifier;
pub mod redaction;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("invalid target dimensions: {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("failed to allocate offscreen pixmap")]
    PixmapAllocationFailed,
    #[error("image codec error: {0}")]
    Image(#[from] image::ImageError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
