use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::annotation::{AnnotationItem, AnnotationLayer};
use crate::color::{ColorFormat, Rgba8};
use crate::geometry::LogicalPoint;
use crate::rich_text::RichDocument;
use crate::snip::BgraFrame;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PinId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct PinGroupId(pub u32);

#[derive(Debug, Clone)]
pub enum ImageStorage {
    InMemory(Arc<BgraFrame>),
    DiskBacked { cache_path: PathBuf },
}

#[derive(Debug, Clone)]
pub enum PinContent {
    Image {
        source: ImageStorage,
        width: u32,
        height: u32,
        source_scale: f32,
        annotations: AnnotationLayer,
    },
    PlainText {
        text: String,
        font_size: f32,
    },
    RichHtml {
        raw_html: String,
        document: RichDocument,
    },
    ColorSwatch {
        color: Rgba8,
        source_text: String,
    },
    ImageFile {
        path: PathBuf,
        source: ImageStorage,
        width: u32,
        height: u32,
        source_scale: f32,
    },
}

impl PinContent {
    /// Base logical size (before user zoom and rotation) taking Retina/HiDPI scale into account.
    pub fn logical_base_size(&self) -> (f32, f32) {
        match self {
            Self::Image {
                width,
                height,
                source_scale,
                ..
            }
            | Self::ImageFile {
                width,
                height,
                source_scale,
                ..
            } => {
                let scale = source_scale.max(0.5);
                let lw = (*width as f32 / scale).max(32.0);
                let lh = (*height as f32 / scale).max(32.0);
                (lw, lh)
            }
            Self::ColorSwatch { .. } => (220.0, 120.0),
            Self::PlainText { .. } | Self::RichHtml { .. } => (360.0, 220.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PinTransform {
    pub origin: LogicalPoint,
    pub scale: f32,
    pub rotation_deg: i16,
    pub flip_x: bool,
    pub flip_y: bool,
}

impl Default for PinTransform {
    fn default() -> Self {
        Self {
            origin: LogicalPoint::default(),
            scale: 1.0,
            rotation_deg: 0,
            flip_x: false,
            flip_y: false,
        }
    }
}

impl PinTransform {
    pub const MIN_SCALE: f32 = 0.1;
    pub const MAX_SCALE: f32 = 10.0;

    /// Zoom while keeping the content pixel directly under `cursor_global` fixed on screen.
    pub fn zoom_around_cursor(&mut self, cursor_global: LogicalPoint, factor: f32) {
        let old_scale = self.scale;
        let new_scale = (old_scale * factor).clamp(Self::MIN_SCALE, Self::MAX_SCALE);
        let ratio = new_scale / old_scale;
        self.origin.x = cursor_global.x - (cursor_global.x - self.origin.x) * ratio;
        self.origin.y = cursor_global.y - (cursor_global.y - self.origin.y) * ratio;
        self.scale = new_scale;
    }

    pub fn rotate_cw_90(&mut self) {
        self.rotation_deg = (self.rotation_deg + 90).rem_euclid(360);
    }

    pub fn rotate_ccw_90(&mut self) {
        self.rotation_deg = (self.rotation_deg - 90).rem_euclid(360);
    }

    /// Flip horizontally in current screen coordinates (accounts for 90°/270° rotation).
    pub fn toggle_flip_x(&mut self) {
        if self.rotation_deg.rem_euclid(180) == 90 {
            self.flip_y = !self.flip_y;
        } else {
            self.flip_x = !self.flip_x;
        }
    }

    /// Flip vertically in current screen coordinates (accounts for 90°/270° rotation).
    pub fn toggle_flip_y(&mut self) {
        if self.rotation_deg.rem_euclid(180) == 90 {
            self.flip_x = !self.flip_x;
        } else {
            self.flip_y = !self.flip_y;
        }
    }
}

#[derive(Debug, Clone)]
pub struct PinItem {
    pub id: PinId,
    pub group_id: PinGroupId,
    pub content: PinContent,
    pub transform: PinTransform,
    pub opacity: f32,
    pub click_through: bool,
    pub visible: bool,
    pub thumbnail_mode: bool,
    pub color_picker_active: bool,
    pub color_format: ColorFormat,
    /// Non-destructive annotations authored directly on this floating pin (`Space` mode),
    /// stored in logical base-image coordinates and composited on export.
    pub annotations: AnnotationLayer,
    pub created_at_ms: i64,
}

impl PinItem {
    pub const THUMBNAIL_SIZE: f32 = 84.0;

    pub fn set_opacity(&mut self, opacity: f32) {
        self.opacity = opacity.clamp(0.1, 1.0);
    }

    /// Expected logical window size taking rotation, scale, and thumbnail mode into account.
    pub fn target_logical_size(&self) -> (f32, f32) {
        if self.thumbnail_mode {
            return (Self::THUMBNAIL_SIZE, Self::THUMBNAIL_SIZE);
        }
        let (base_w, base_h) = self.content.logical_base_size();
        let swapped = self.transform.rotation_deg.rem_euclid(180) == 90;
        let (w, h) = if swapped {
            (base_h * self.transform.scale, base_w * self.transform.scale)
        } else {
            (base_w * self.transform.scale, base_h * self.transform.scale)
        };
        (w.max(48.0), h.max(48.0))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinGroupMeta {
    pub id: PinGroupId,
    pub name: String,
}

fn default_source_scale() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PersistedPinPayload {
    CachedImage {
        path: PathBuf,
        width: u32,
        height: u32,
        #[serde(default = "default_source_scale")]
        source_scale: f32,
    },
    PlainText {
        text: String,
        font_size: f32,
    },
    RichHtml {
        raw_html: String,
    },
    ColorSwatch {
        color: Rgba8,
        source_text: String,
    },
    ImageFile {
        path: PathBuf,
        #[serde(default = "default_source_scale")]
        source_scale: f32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedPinRecord {
    pub id: PinId,
    pub group_id: PinGroupId,
    pub transform: PinTransform,
    pub opacity: f32,
    pub visible: bool,
    pub thumbnail_mode: bool,
    pub created_at_ms: i64,
    pub payload: PersistedPinPayload,
    #[serde(default)]
    pub annotations: Vec<AnnotationItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinBackupManifest {
    pub schema_version: u32,
    pub active_group: PinGroupId,
    pub groups: Vec<PinGroupMeta>,
    pub pins: Vec<PersistedPinRecord>,
}

impl Default for PinBackupManifest {
    fn default() -> Self {
        Self {
            schema_version: 1,
            active_group: PinGroupId(0),
            groups: vec![
                PinGroupMeta {
                    id: PinGroupId(0),
                    name: "Default".into(),
                },
                PinGroupMeta {
                    id: PinGroupId(1),
                    name: "Work".into(),
                },
                PinGroupMeta {
                    id: PinGroupId(2),
                    name: "Reference".into(),
                },
            ],
            pins: Vec::new(),
        }
    }
}

impl PinBackupManifest {
    pub fn load_or_default(path: &std::path::Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| toml::from_str::<Self>(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_atomic(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body =
            toml::to_string_pretty(self).map_err(|e| std::io::Error::other(e.to_string()))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_around_cursor_keeps_anchor_fixed() {
        let mut transform = PinTransform {
            origin: LogicalPoint::new(100.0, 200.0),
            scale: 1.0,
            ..Default::default()
        };
        let cursor = LogicalPoint::new(150.0, 250.0);
        // Local content offset under cursor before zoom is (50, 50) at scale 1.0.
        transform.zoom_around_cursor(cursor, 2.0);
        assert!((transform.scale - 2.0).abs() < 1e-5);
        // After 2x zoom, local point (50, 50) sits at origin + (100, 100) == cursor (150, 250).
        assert!((transform.origin.x - 50.0).abs() < 1e-4);
        assert!((transform.origin.y - 150.0).abs() < 1e-4);
    }

    #[test]
    fn screen_space_flips_respect_90_degree_rotations() {
        let mut t = PinTransform::default();
        // At 0°, screen horizontal flip toggles source flip_x
        t.toggle_flip_x();
        assert!(t.flip_x && !t.flip_y);
        t.toggle_flip_x();
        assert!(!t.flip_x && !t.flip_y);

        // At 90° CW, screen horizontal axis comes from source Y, so screen-horizontal flip toggles flip_y!
        t.rotate_cw_90();
        assert_eq!(t.rotation_deg, 90);
        t.toggle_flip_x();
        assert!(!t.flip_x && t.flip_y);
        t.toggle_flip_y();
        assert!(t.flip_x && t.flip_y);
    }
}
