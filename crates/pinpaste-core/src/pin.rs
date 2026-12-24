use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::annotation::{AnnotationItem, AnnotationLayer};
use crate::color::{ColorFormat, Rgba8};
use crate::geometry::{LogicalPoint, LogicalRect};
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
    /// A picture has at least one point in each direction, and the proportions of its pixels.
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
                let points = |pixels: u32| pixels.max(1) as f32 / source_scale.max(0.5);
                let (width, height) = (points(*width), points(*height));
                let larger = width.min(height).recip().max(1.0);
                (width * larger, height * larger)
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

    /// Size of the content as it is turned, before zoom. Annotations are placed in this space.
    pub fn turned_base_size(&self) -> (f32, f32) {
        let (width, height) = self.content.logical_base_size();
        if self.transform.rotation_deg.rem_euclid(180) == 90 {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// Expected logical window size taking rotation, scale, and thumbnail mode into account.
    pub fn target_logical_size(&self) -> (f32, f32) {
        if self.thumbnail_mode {
            return (Self::THUMBNAIL_SIZE, Self::THUMBNAIL_SIZE);
        }
        let (width, height) = self.turned_base_size();
        (width * self.transform.scale, height * self.transform.scale)
    }

    /// Turn the picture by a quarter with everything that is drawn on it.
    pub fn turn(&mut self, clockwise: bool) {
        let (width, height) = self.turned_base_size();
        if clockwise {
            self.transform.rotate_cw_90();
            self.annotations.rotate_90_cw_all(width, height);
        } else {
            self.transform.rotate_ccw_90();
            self.annotations.rotate_90_ccw_all(width, height);
        }
    }

    pub fn flip_horizontal(&mut self) {
        self.transform.toggle_flip_x();
        self.annotations
            .flip_horizontal_all(self.turned_base_size().0);
    }

    pub fn flip_vertical(&mut self) {
        self.transform.toggle_flip_y();
        self.annotations
            .flip_vertical_all(self.turned_base_size().1);
    }

    /// Zoom a pin whose window is at `frame`, and return where the window goes. What is under the
    /// cursor stays there. The short side gets no smaller than 48 points, or than the content
    /// itself if that is smaller still.
    pub fn zoom_at(
        &mut self,
        cursor: LogicalPoint,
        frame: LogicalRect,
        factor: f32,
    ) -> LogicalRect {
        let (width, height) = self.content.logical_base_size();
        let old = self.transform.scale;
        let least = 48.0 / width.min(height);
        let least = least.clamp(PinTransform::MIN_SCALE, 1.0).min(old);
        self.transform.scale = (old * factor).clamp(least, PinTransform::MAX_SCALE.max(old));

        let (width, height) = self.target_logical_size();
        let x = cursor.x - (cursor.x - frame.x) * width / frame.width.max(1.0);
        let y = cursor.y - (cursor.y - frame.y) * height / frame.height.max(1.0);
        self.transform.origin = LogicalPoint::new(x, y);
        LogicalRect::new(x, y, width, height)
    }

    /// Up to version 1.0.5, an image less than 32 points wide counted as 32 points wide. Express
    /// what was saved then in its real width, so that it looks the same on the screen.
    pub fn upgrade_from_backup_v1(&mut self) {
        let (width, _) = self.content.logical_base_size();
        self.transform.scale *= width.max(32.0) / width;
        let (width, _) = self.turned_base_size();
        let factor = width / width.max(32.0);
        self.annotations
            .map_all_items(|item| *item = item.scaled(factor));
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
            schema_version: 2,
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

    fn picture(width: u32, height: u32) -> PinItem {
        PinItem {
            id: PinId(1),
            group_id: PinGroupId(0),
            content: PinContent::Image {
                source: ImageStorage::DiskBacked {
                    cache_path: PathBuf::new(),
                },
                width,
                height,
                source_scale: 1.0,
                annotations: AnnotationLayer::default(),
            },
            transform: PinTransform::default(),
            opacity: 1.0,
            click_through: false,
            visible: true,
            thumbnail_mode: false,
            color_picker_active: false,
            color_format: ColorFormat::Hex,
            annotations: AnnotationLayer::default(),
            created_at_ms: 0,
        }
    }

    #[test]
    fn a_picture_of_any_size_keeps_its_proportions() {
        // One pixel wide, from a screen with two pixels per point.
        let mut line = picture(1, 200);
        let PinContent::Image { source_scale, .. } = &mut line.content else {
            unreachable!()
        };
        *source_scale = 2.0;
        assert_eq!(line.turned_base_size(), (1.0, 200.0));

        // As of a line of text.
        let mut pin = picture(230, 21);
        assert_eq!(pin.target_logical_size(), (230.0, 21.0));
        pin.transform.scale = 2.0;
        assert_eq!(pin.target_logical_size(), (460.0, 42.0));
        pin.transform.rotate_cw_90();
        assert_eq!(pin.turned_base_size(), (21.0, 230.0));
        assert_eq!(pin.target_logical_size(), (42.0, 460.0));
        pin.thumbnail_mode = true;
        let side = PinItem::THUMBNAIL_SIZE;
        assert_eq!(pin.target_logical_size(), (side, side));
    }

    #[test]
    fn zooming_keeps_what_is_under_the_cursor() {
        for (width, height) in [(400, 300), (230, 21)] {
            let mut pin = picture(width, height);
            let mut frame = LogicalRect::new(100.0, 200.0, width as f32, height as f32);
            let cursor = LogicalPoint::new(150.0, 210.0);
            for factor in [1.1, 1.25, 3.0, 0.5] {
                let under = |frame: LogicalRect, scale: f32| {
                    let x = (cursor.x - frame.x) / scale;
                    (x, (cursor.y - frame.y) / scale)
                };
                let before = under(frame, pin.transform.scale);
                let scale = pin.transform.scale * factor;
                frame = pin.zoom_at(cursor, frame, factor);
                assert!((pin.transform.scale - scale).abs() < 1e-4);
                assert_eq!((frame.width, frame.height), pin.target_logical_size());
                assert_eq!(pin.transform.origin, LogicalPoint::new(frame.x, frame.y));
                let after = under(frame, pin.transform.scale);
                assert!((before.0 - after.0).abs() < 1e-3 && (before.1 - after.1).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn pins_stay_large_enough_to_grab_without_ever_jumping() {
        let smallest = |width, height, scale| {
            let mut pin = picture(width, height);
            pin.transform.scale = scale;
            let (w, h) = pin.target_logical_size();
            let cursor = LogicalPoint::default();
            let frame = LogicalRect::new(0.0, 0.0, w, h);
            pin.zoom_at(cursor, frame, 0.01);
            pin.transform.scale
        };
        assert_eq!(smallest(400, 300, 1.0), 48.0 / 300.0);
        assert_eq!(smallest(4000, 3000, 1.0), PinTransform::MIN_SCALE);
        assert_eq!(smallest(230, 21, 3.0), 1.0);
        // One that already is smaller, such as a long picture made to fit the screen.
        assert_eq!(smallest(20_000, 300, 0.06), 0.06);

        let mut pin = picture(8, 8);
        let frame = LogicalRect::new(0.0, 0.0, 8.0, 8.0);
        pin.zoom_at(LogicalPoint::default(), frame, 100.0);
        assert_eq!(pin.transform.scale, PinTransform::MAX_SCALE);
    }

    #[test]
    fn narrow_pins_of_older_versions_look_the_same() {
        use crate::annotation::{
            AnnotationGeometry, AnnotationId, AnnotationStyle, AnnotationTool, MosaicEffect,
        };
        use crate::geometry::Vec2;

        let cover = |max: Vec2| AnnotationItem {
            id: AnnotationId(0),
            style: AnnotationStyle::default_for_tool(AnnotationTool::Mosaic),
            geometry: AnnotationGeometry::RedactRect {
                min: Vec2::new(0.0, 0.0),
                max,
                effect: MosaicEffect::Pixelate,
                block_size: 6,
                sigma: 4.0,
            },
            z_index: 0,
            rotation_rad: 0.0,
        };
        let corner = |pin: &PinItem| match pin.annotations.items[0].geometry {
            AnnotationGeometry::RedactRect { max, .. } => max,
            _ => unreachable!(),
        };

        // Its window was 16 points wide, but the picture counted as 32.
        let mut narrow = picture(16, 300);
        narrow.transform.scale = 0.5;
        narrow.annotations.push_item(cover(Vec2::new(32.0, 100.0)));
        narrow.upgrade_from_backup_v1();
        assert_eq!(narrow.target_logical_size(), (16.0, 300.0));
        assert_eq!(corner(&narrow), Vec2::new(16.0, 50.0));

        let mut turned = picture(300, 16);
        turned.transform.rotate_cw_90();
        turned.annotations.push_item(cover(Vec2::new(32.0, 100.0)));
        turned.upgrade_from_backup_v1();
        assert_eq!(turned.target_logical_size(), (16.0, 300.0));
        assert_eq!(corner(&turned), Vec2::new(16.0, 50.0));

        let mut usual = picture(400, 300);
        usual.transform.scale = 1.5;
        usual.annotations.push_item(cover(Vec2::new(32.0, 100.0)));
        usual.upgrade_from_backup_v1();
        assert_eq!(usual.target_logical_size(), (600.0, 450.0));
        assert_eq!(corner(&usual), Vec2::new(32.0, 100.0));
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
