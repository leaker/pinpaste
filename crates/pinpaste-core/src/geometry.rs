use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DisplayId(pub u64);

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Physical pixel coordinates matching display framebuffers and exported images.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalPoint {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl PhysicalRect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// Logical desktop coordinates matching OS window placement and GPUI WindowBounds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct LogicalPoint {
    pub x: f32,
    pub y: f32,
}

impl LogicalPoint {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct LogicalRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl LogicalRect {
    pub fn divided_by(self, scale: f32) -> Self {
        Self::new(
            self.x / scale,
            self.y / scale,
            self.width / scale,
            self.height / scale,
        )
    }

    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn from_points(a: LogicalPoint, b: LogicalPoint) -> Self {
        let min_x = a.x.min(b.x);
        let min_y = a.y.min(b.y);
        let max_x = a.x.max(b.x);
        let max_y = a.y.max(b.y);
        Self {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    pub fn contains(&self, p: LogicalPoint) -> bool {
        p.x >= self.x && p.x <= self.right() && p.y >= self.y && p.y <= self.bottom()
    }

    pub fn nudge(&self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..*self
        }
    }

    pub fn clamp_within(&self, bounds: LogicalRect) -> Self {
        let width = self.width.min(bounds.width).max(0.0);
        let height = self.height.min(bounds.height).max(0.0);
        let max_x = (bounds.right() - width).max(bounds.x);
        let max_y = (bounds.bottom() - height).max(bounds.y);
        Self {
            x: self.x.clamp(bounds.x, max_x),
            y: self.y.clamp(bounds.y, max_y),
            width,
            height,
        }
    }

    pub fn intersect(&self, other: LogicalRect) -> Option<LogicalRect> {
        let min_x = self.x.max(other.x);
        let min_y = self.y.max(other.y);
        let max_x = self.right().min(other.right());
        let max_y = self.bottom().min(other.bottom());
        if max_x > min_x && max_y > min_y {
            Some(LogicalRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
        } else {
            None
        }
    }
}

/// 8-point corner & edge resize handle shared by snip selection boxes and annotation transform boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResizeHandle {
    North,
    South,
    East,
    West,
    NorthWest,
    NorthEast,
    SouthWest,
    SouthEast,
}

impl ResizeHandle {
    pub const ALL: [ResizeHandle; 8] = [
        Self::NorthWest,
        Self::North,
        Self::NorthEast,
        Self::East,
        Self::SouthEast,
        Self::South,
        Self::SouthWest,
        Self::West,
    ];

    pub fn anchor_point(self, rect: LogicalRect) -> LogicalPoint {
        let mid_x = rect.x + rect.width * 0.5;
        let mid_y = rect.y + rect.height * 0.5;
        match self {
            Self::NorthWest => LogicalPoint::new(rect.x, rect.y),
            Self::North => LogicalPoint::new(mid_x, rect.y),
            Self::NorthEast => LogicalPoint::new(rect.right(), rect.y),
            Self::East => LogicalPoint::new(rect.right(), mid_y),
            Self::SouthEast => LogicalPoint::new(rect.right(), rect.bottom()),
            Self::South => LogicalPoint::new(mid_x, rect.bottom()),
            Self::SouthWest => LogicalPoint::new(rect.x, rect.bottom()),
            Self::West => LogicalPoint::new(rect.x, mid_y),
        }
    }

    pub fn anchor_vec2(self, min: Vec2, max: Vec2) -> Vec2 {
        let mid_x = (min.x + max.x) * 0.5;
        let mid_y = (min.y + max.y) * 0.5;
        match self {
            Self::NorthWest => Vec2::new(min.x, min.y),
            Self::North => Vec2::new(mid_x, min.y),
            Self::NorthEast => Vec2::new(max.x, min.y),
            Self::East => Vec2::new(max.x, mid_y),
            Self::SouthEast => Vec2::new(max.x, max.y),
            Self::South => Vec2::new(mid_x, max.y),
            Self::SouthWest => Vec2::new(min.x, max.y),
            Self::West => Vec2::new(min.x, mid_y),
        }
    }

    pub const fn is_corner(self) -> bool {
        matches!(
            self,
            Self::NorthWest | Self::NorthEast | Self::SouthWest | Self::SouthEast
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: DisplayId,
    pub name: String,
    pub is_primary: bool,
    pub logical_bounds: LogicalRect,
    pub physical_bounds: PhysicalRect,
    pub scale_factor: f32,
}

impl MonitorInfo {
    /// Convert a global desktop logical rect into this monitor's local physical pixel rect.
    pub fn logical_rect_to_local_physical(&self, global_rect: LogicalRect) -> Option<PhysicalRect> {
        let clipped = global_rect.intersect(self.logical_bounds)?;
        let scale = self.scale_factor.max(0.25);
        let max_w = self.physical_bounds.width as i32;
        let max_h = self.physical_bounds.height as i32;
        let x0 = ((clipped.x - self.logical_bounds.x) * scale)
            .round()
            .clamp(0.0, max_w as f32) as i32;
        let y0 = ((clipped.y - self.logical_bounds.y) * scale)
            .round()
            .clamp(0.0, max_h as f32) as i32;
        let x1 = ((clipped.right() - self.logical_bounds.x) * scale)
            .round()
            .clamp(x0 as f32, max_w as f32) as i32;
        let y1 = ((clipped.bottom() - self.logical_bounds.y) * scale)
            .round()
            .clamp(y0 as f32, max_h as f32) as i32;
        let final_w = (x1 - x0) as u32;
        let final_h = (y1 - y0) as u32;

        if final_w == 0 || final_h == 0 {
            None
        } else {
            Some(PhysicalRect::new(x0, y0, final_w, final_h))
        }
    }

    /// Move each edge of a global logical rect onto this monitor's pixel grid, rounding like
    /// [`Self::logical_rect_to_local_physical`] so the drawn frame covers exactly the exported
    /// pixels. Drawing code that rounds position and size separately can otherwise be off by one.
    pub fn snap_to_pixels(&self, global_rect: LogicalRect) -> LogicalRect {
        let scale = self.scale_factor.max(0.25);
        let origin = self.logical_bounds;
        let snap = |edge: f32, start: f32| start + ((edge - start) * scale).round() / scale;
        let x = snap(global_rect.x, origin.x);
        let y = snap(global_rect.y, origin.y);
        LogicalRect::new(
            x,
            y,
            snap(global_rect.right(), origin.x) - x,
            snap(global_rect.bottom(), origin.y) - y,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_logical_rect_on_hidpi_monitor() {
        let monitor = MonitorInfo {
            id: DisplayId(1),
            name: "Retina".into(),
            is_primary: true,
            logical_bounds: LogicalRect::new(0.0, 0.0, 1512.0, 982.0),
            physical_bounds: PhysicalRect::new(0, 0, 3024, 1964),
            scale_factor: 2.0,
        };
        let sel = LogicalRect::new(100.0, 50.0, 200.0, 120.0);
        let phys = monitor.logical_rect_to_local_physical(sel).unwrap();
        assert_eq!(phys, PhysicalRect::new(200, 100, 400, 240));
    }

    #[test]
    fn snapped_edges_match_the_exported_pixels() {
        for (scale, x, y) in [
            (1.0, 0.0, 0.0),
            (1.25, -1536.0, 0.0),
            (1.5, 0.0, -720.0),
            (2.0, 1920.0, 312.0),
        ] {
            let monitor = MonitorInfo {
                id: DisplayId(1),
                name: "Any".into(),
                is_primary: true,
                logical_bounds: LogicalRect::new(x, y, 1536.0, 864.0),
                physical_bounds: PhysicalRect::new(
                    0,
                    0,
                    (1536.0 * scale) as u32,
                    (864.0 * scale) as u32,
                ),
                scale_factor: scale,
            };
            for i in 0..400 {
                let step = i as f32 * 0.37;
                let raw =
                    LogicalRect::new(x + 10.0 + step, y + 20.5 + step, 90.3 + step, 60.6 + step);
                let exported = monitor.logical_rect_to_local_physical(raw).unwrap();
                let snapped = monitor.snap_to_pixels(raw);
                // Position and size are rounded separately when they are laid out.
                let px = |v: f32| {
                    let value = v * scale;
                    assert!((value - value.round()).abs() < 0.01, "{value} at {scale}x");
                    value.round() as i32
                };
                assert_eq!(px(snapped.x - x), exported.x);
                assert_eq!(px(snapped.y - y), exported.y);
                assert_eq!(px(snapped.width), exported.width as i32);
                assert_eq!(px(snapped.height), exported.height as i32);
                assert_eq!(
                    monitor.logical_rect_to_local_physical(snapped),
                    Some(exported)
                );
            }
        }
    }

    #[test]
    fn clamps_selection_within_bounds() {
        let screen = LogicalRect::new(0.0, 0.0, 1920.0, 1080.0);
        let rect = LogicalRect::new(1850.0, -20.0, 200.0, 100.0);
        assert_eq!(
            rect.clamp_within(screen),
            LogicalRect::new(1720.0, 0.0, 200.0, 100.0)
        );
    }
}
