//! Redactions on the screen. They are the same to the pixel as those of an export.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui::{
    AnyElement, IntoElement, ObjectFit, ParentElement, RenderImage, Styled, StyledImage, Window,
    div, img, px,
};
use image::RgbaImage;
use pinpaste_core::annotation::{AnnotationId, AnnotationItem};
use pinpaste_core::geometry::{LogicalRect, MonitorInfo, PhysicalRect};
use pinpaste_core::snip::{BgraFrame, CapturedDisplay, SnipDragMode, SnipSession};
use pinpaste_render::compositor::{OffscreenCompositor, SelectionPixels};
use pinpaste_render::redaction::{Pace, Progress, RedactionCanvas, RedactionTile, TileCoord};

use crate::gpui_compat;

#[derive(Default)]
pub struct LiveRedactionPreview {
    canvas: RedactionCanvas,
    tiles: TileImages,
    /// What the canvas of a snip lies on.
    ground: Option<Ground>,
    still: Option<Still>,
}

/// The pixels that an export of a selection takes. Redactions look different on others.
struct Ground {
    selection: LogicalRect,
    pixels: SelectionPixels,
}

/// The redactions of a pin that nobody is changing, in one image. Tiles would show their edges on
/// a zoomed pin.
struct Still {
    picture: BgraFrame,
    items: Vec<AnnotationItem>,
    scale: f32,
    image: Option<(PhysicalRect, Arc<RenderImage>)>,
    /// Tiles that are newer look different from the image.
    generation: u64,
}

impl Ground {
    fn new(session: &SnipSession, selection: LogicalRect) -> Option<Self> {
        let displays: Vec<&CapturedDisplay> = session.displays.values().collect();
        let pixels = OffscreenCompositor::selection_pixels(&displays, selection).ok()?;
        Some(Self { selection, pixels })
    }

    /// Whether it has all that shows of `items` within another `selection`, from whose corner they
    /// are measured.
    fn holds<'a>(
        &self,
        selection: LogicalRect,
        items: impl Iterator<Item = &'a AnnotationItem>,
    ) -> bool {
        const SLACK: f32 = 0.5;
        let selected = LogicalRect::new(0.0, 0.0, selection.width, selection.height);
        let own = self.selection.nudge(-selection.x, -selection.y);
        items
            .filter_map(AnnotationItem::bounding_box)
            .filter_map(|(min, max)| {
                LogicalRect::new(min.x, min.y, max.x - min.x, max.y - min.y).intersect(selected)
            })
            .all(|seen| {
                seen.x > own.x - SLACK
                    && seen.y > own.y - SLACK
                    && seen.right() < own.right() + SLACK
                    && seen.bottom() < own.bottom() + SLACK
            })
    }
}

impl LiveRedactionPreview {
    /// Bring the redactions of a snip up to date, unless there are none.
    fn draw_snip(&mut self, session: &SnipSession, selection: LogicalRect) -> Option<Progress> {
        let known = self.ground.take();
        let layer = &session.annotations;
        let items = || {
            let all = layer.items.iter().chain(&layer.draft);
            all.filter(|item| item.is_redaction())
        };
        items().next()?;

        // While the selection is dragged, redactions keep their look and only their clip moves.
        // If that uncovers more of them than there is, they are drawn for the new selection.
        let dragged = matches!(
            session.drag_mode,
            Some(SnipDragMode::MoveSelection | SnipDragMode::ResizeSelection(_))
        );
        let ground = match known {
            Some(old) if old.selection == selection => old,
            Some(old) if dragged && old.holds(selection, items()) => old,
            _ => Ground::new(session, selection)?,
        };
        let shift = (
            selection.x - ground.selection.x,
            selection.y - ground.selection.y,
        );
        let pixels = &ground.pixels;
        let redactions = redactions_in_pixels(items(), shift, pixels.scale);
        let progress = self.canvas.update(
            &pixels.picture,
            pixels.crop,
            pixels.scale,
            &redactions,
            Pace::Live,
        );
        self.ground = Some(ground);
        Some(progress)
    }

    /// The redactions of a snip on one `monitor`, which is in the units of the session.
    pub fn render_for_snip(
        &mut self,
        session: &SnipSession,
        monitor: &MonitorInfo,
        units_per_point: f32,
        window: &mut Window,
    ) -> Option<AnyElement> {
        let selection = session.selection?;
        let visible = selection
            .intersect(monitor.logical_bounds)
            .filter(|rect| !rect.is_empty())?;
        let Some(progress) = self.draw_snip(session, selection) else {
            self.canvas.clear();
            self.tiles.clear(window);
            return None;
        };
        let SelectionPixels {
            origin,
            scale,
            crop,
            ..
        } = self.ground.as_ref()?.pixels;
        if progress.changed {
            let take = |tile: &mut RedactionTile| std::mem::take(&mut tile.pixels);
            self.tiles.show(self.canvas.tiles_mut(), take, crop, window);
        }
        if !progress.settled {
            window.request_animation_frame();
        }

        // Layout rounds every distance to whole pixels. Measured from between two pixels, some tiles
        // would end up one pixel away from their neighbors.
        let edge = monitor.logical_bounds;
        let in_window = |rect: LogicalRect| {
            let rect = monitor.snap_to_pixels(rect).nudge(-edge.x, -edge.y);
            rect.divided_by(units_per_point)
        };
        let clip = in_window(visible);
        let start = in_window(LogicalRect::new(origin.x, origin.y, 0.0, 0.0));
        let start = (start.x, start.y);
        let zoom = 1.0 / (scale * units_per_point);
        let mut tiles = self
            .tiles
            .iter()
            .map(|tile| {
                let rect = on_screen(tile.rect, start, (zoom, zoom), window);
                (rect, &tile.image)
            })
            .filter(|(rect, _)| rect.intersect(clip).is_some())
            .map(|(rect, image)| image_at(image, rect.nudge(-clip.x, -clip.y)))
            .peekable();
        tiles.peek()?;
        let clip = div()
            .absolute()
            .left(px(clip.x))
            .top(px(clip.y))
            .w(px(clip.width))
            .h(px(clip.height))
            .overflow_hidden()
            .children(tiles);
        Some(clip.into_any_element())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_for_pin(
        &mut self,
        source: &BgraFrame,
        base_w: f32,
        picture: LogicalRect,
        items: &[AnnotationItem],
        draft: Option<&AnnotationItem>,
        selected_id: Option<AnnotationId>,
        window: &mut Window,
    ) -> Vec<AnyElement> {
        let (items, active) = split_active_topmost_redaction(items, draft, selected_id);
        let redactions = || items.iter().filter(|item| item.is_redaction());
        if (active.is_none() && redactions().next().is_none())
            || source.width == 0
            || source.height == 0
        {
            self.clear(window);
            return Vec::new();
        }
        let whole = PhysicalRect::new(0, 0, source.width, source.height);
        let scale = (source.width as f32 / base_w.max(1.0)).max(0.25);
        let zoom = (
            picture.width / source.width as f32,
            picture.height / source.height as f32,
        );

        let is_current = |still: &Still| {
            Arc::ptr_eq(&still.picture.pixels, &source.pixels)
                && still.scale == scale
                && still.items.iter().eq(redactions())
        };
        if !self.still.as_ref().is_some_and(is_current) {
            let pixels = redactions_in_pixels(redactions(), (0., 0.), scale);
            self.canvas
                .update(source, whole, scale, &pixels, Pace::Finish);
            let image = self.canvas.region().and_then(|(rect, frame)| {
                Some((rect, gpui_compat::bgra_frame_to_render_image(&frame)?))
            });
            let still = Still {
                picture: source.clone(),
                items: redactions().cloned().collect(),
                scale,
                image,
                generation: self.canvas.generation(),
            };
            if let Some((_, old)) = self.still.replace(still).and_then(|still| still.image) {
                let _ = window.drop_image(old);
            }
        }
        let still = self.still.as_ref();

        if active.is_some() {
            let pixels = redactions_in_pixels(redactions().chain(active), (0., 0.), scale);
            let progress = self
                .canvas
                .update(source, whole, scale, &pixels, Pace::Live);
            let known = still.map_or(0, |still| still.generation);
            let tiles = self.canvas.tiles_mut();
            let newer = tiles.filter(|(_, tile)| tile.generation > known);
            // The next still image needs them, too.
            let copy = |tile: &mut RedactionTile| tile.pixels.clone();
            self.tiles.show(newer, copy, whole, window);
            if !progress.settled {
                window.request_animation_frame();
            }
        } else {
            self.tiles.clear(window);
        }

        let still = still.and_then(|still| still.image.as_ref());
        let still = still.map(|(rect, image)| (*rect, image));
        let tiles = self.tiles.iter().map(|tile| (tile.rect, &tile.image));
        still
            .into_iter()
            .chain(tiles)
            .map(|(rect, image)| {
                let rect = on_screen(rect, (picture.x, picture.y), zoom, window);
                image_at(image, rect)
            })
            .collect()
    }

    fn clear(&mut self, window: &mut Window) {
        let Some(still) = self.still.take() else {
            return;
        };
        self.canvas.clear();
        self.tiles.clear(window);
        if let Some((_, old)) = still.image {
            let _ = window.drop_image(old);
        }
    }
}

/// While a pin is annotated, everything below the redaction that is being drawn or changed, and
/// that redaction. It has to be the topmost one, or it would cover others that lie above it.
fn split_active_topmost_redaction<'a>(
    items: &'a [AnnotationItem],
    draft: Option<&'a AnnotationItem>,
    selected_id: Option<AnnotationId>,
) -> (&'a [AnnotationItem], Option<&'a AnnotationItem>) {
    if let Some(draft) = draft.filter(|draft| draft.is_redaction()) {
        return (items, Some(draft));
    }
    if let Some(top) = items.iter().rposition(AnnotationItem::is_redaction)
        && Some(items[top].id) == selected_id
    {
        return (&items[..top], Some(&items[top]));
    }
    (items, None)
}

fn redactions_in_pixels<'a>(
    items: impl Iterator<Item = &'a AnnotationItem>,
    (shift_x, shift_y): (f32, f32),
    scale: f32,
) -> Vec<AnnotationItem> {
    items
        .filter(|item| item.is_redaction())
        .map(|item| {
            if shift_x.abs() > 1e-4 || shift_y.abs() > 1e-4 {
                let mut item = item.clone();
                item.translate(shift_x, shift_y);
                item.scaled(scale)
            } else {
                item.scaled(scale)
            }
        })
        .collect()
}

/// Where a part of the picture is in the window if the picture begins at `start`, in whole pixels
/// so that neighbors share an edge.
fn on_screen(
    rect: PhysicalRect,
    start: (f32, f32),
    zoom: (f32, f32),
    window: &Window,
) -> LogicalRect {
    let snap = |at: f32| f32::from(window.pixel_snap(px(at)));
    let across = |x: i32| snap(start.0 + x as f32 * zoom.0);
    let down = |y: i32| snap(start.1 + y as f32 * zoom.1);
    let (left, top) = (across(rect.x), down(rect.y));
    let right = across(rect.x + rect.width as i32);
    let bottom = down(rect.y + rect.height as i32);
    LogicalRect::new(left, top, right - left, bottom - top)
}

fn image_at(image: &Arc<RenderImage>, rect: LogicalRect) -> AnyElement {
    img(Arc::clone(image))
        .object_fit(ObjectFit::Fill)
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.width))
        .h(px(rect.height))
        .into_any_element()
}

/// Tiles of a canvas on the GPU.
#[derive(Default)]
struct TileImages(BTreeMap<TileCoord, TileImage>);

struct TileImage {
    generation: u64,
    /// Where it is in the picture.
    rect: PhysicalRect,
    image: Arc<RenderImage>,
}

impl TileImages {
    /// Show `tiles` and nothing else, uploading the `pixels` of those that changed.
    fn show<'a>(
        &mut self,
        tiles: impl Iterator<Item = (TileCoord, &'a mut RedactionTile)>,
        pixels: impl Fn(&mut RedactionTile) -> Vec<u8>,
        crop: PhysicalRect,
        window: &mut Window,
    ) {
        let mut old = std::mem::take(&mut self.0);
        for (coord, tile) in tiles {
            let known = old.remove(&coord);
            let image = match known {
                Some(known) if known.generation == tile.generation => Some(known.image),
                known => {
                    if let Some(known) = known {
                        let _ = window.drop_image(known.image);
                    }
                    RgbaImage::from_raw(tile.rect.width, tile.rect.height, pixels(tile))
                        .map(gpui_compat::bgra_image_to_render_image)
                }
            };
            if let Some(image) = image {
                let shown = TileImage {
                    generation: tile.generation,
                    rect: PhysicalRect {
                        x: crop.x + tile.rect.x,
                        y: crop.y + tile.rect.y,
                        ..tile.rect
                    },
                    image,
                };
                self.0.insert(coord, shown);
            }
        }
        for (_, tile) in old {
            let _ = window.drop_image(tile.image);
        }
    }

    fn clear(&mut self, window: &mut Window) {
        for (_, tile) in std::mem::take(&mut self.0) {
            let _ = window.drop_image(tile.image);
        }
    }

    fn iter(&self) -> impl Iterator<Item = &TileImage> {
        self.0.values()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use pinpaste_core::annotation::{
        AnnotationGeometry, AnnotationStyle, AnnotationTool, MosaicEffect,
    };
    use pinpaste_core::geometry::{DisplayId, Vec2};

    use super::*;

    fn annotation(id: u64, geometry: AnnotationGeometry) -> AnnotationItem {
        AnnotationItem {
            id: AnnotationId(id),
            style: AnnotationStyle::default_for_tool(AnnotationTool::Mosaic),
            geometry,
            z_index: 0,
            rotation_rad: 0.0,
        }
    }

    #[test]
    fn only_the_topmost_redaction_can_be_split_off() {
        let redaction = |id| {
            let geometry = AnnotationGeometry::RedactRect {
                min: Vec2::new(10.0 * id as f32, 10.0),
                max: Vec2::new(80.0 * id as f32, 80.0),
                effect: MosaicEffect::Pixelate,
                block_size: 6,
                sigma: 6.0,
            };
            annotation(id, geometry)
        };
        let outline = AnnotationGeometry::Rect {
            min: Vec2::new(0.0, 0.0),
            max: Vec2::new(50.0, 50.0),
            corner_radius: 0.0,
        };
        let items = [redaction(1), redaction(2), annotation(3, outline)];
        let split = |draft, selected: Option<u64>| {
            let (below, active) =
                split_active_topmost_redaction(&items, draft, selected.map(AnnotationId));
            (below.len(), active.map(|item| item.id.0))
        };

        // Annotations of other kinds lie above all redactions, wherever they are in the list.
        assert_eq!(split(None, Some(2)), (1, Some(2)));
        assert_eq!(split(None, Some(1)), (3, None));
        assert_eq!(split(None, Some(3)), (3, None));
        assert_eq!(split(None, None), (3, None));
        let draft = redaction(0);
        assert_eq!(split(Some(&draft), Some(2)), (3, Some(0)));
        assert_eq!(split(Some(&items[2]), Some(2)), (1, Some(2)));
    }

    /// A screen whose pixels are all different from their neighbors.
    fn screen(id: u64, pixels: [i32; 4], scale: f32, points: (f32, f32)) -> CapturedDisplay {
        let [x, y, width, height] = pixels;
        let colors = (0..width * height).flat_map(|i| {
            let (x, y) = (i % width, i / width);
            [x * 3 + y, y * 5 + id as i32 * 60, x ^ y, 255].map(|c| c as u8)
        });
        CapturedDisplay {
            monitor: MonitorInfo {
                id: DisplayId(id),
                name: String::new(),
                is_primary: id == 1,
                logical_bounds: LogicalRect::new(
                    points.0,
                    points.1,
                    width as f32 / scale,
                    height as f32 / scale,
                ),
                physical_bounds: PhysicalRect::new(x, y, width as u32, height as u32),
                scale_factor: scale,
            },
            frame: BgraFrame {
                width: width as u32,
                height: height as u32,
                stride: width as u32 * 4,
                pixels: colors.collect(),
            },
            mosaic_cache: None,
            blur_cache: None,
        }
    }

    fn redactions() -> [AnnotationItem; 3] {
        let line = |points: [f32; 4]| {
            let [x0, y0, x1, y1] = points;
            vec![Vec2::new(x0, y0), Vec2::new(x1, y1)]
        };
        [
            annotation(
                1,
                AnnotationGeometry::Mosaic {
                    strokes: line([-20.0, 40.0, 300.0, 55.5]),
                    brush_radius: 13.0,
                    block_size: 7,
                },
            ),
            annotation(
                2,
                AnnotationGeometry::GaussianBlur {
                    strokes: line([60.25, 20.0, 180.0, 190.0]),
                    brush_radius: 9.0,
                    sigma: 4.0,
                },
            ),
            annotation(
                3,
                AnnotationGeometry::RedactRect {
                    min: Vec2::new(90.5, 90.0),
                    max: Vec2::new(240.0, 130.5),
                    effect: MosaicEffect::Pixelate,
                    block_size: 5,
                    sigma: 4.0,
                },
            ),
        ]
    }

    fn settle(preview: &mut LiveRedactionPreview, session: &SnipSession) {
        for _ in 0..100 {
            if preview
                .draw_snip(session, session.selection.unwrap())
                .unwrap()
                .settled
            {
                return;
            }
        }
        panic!("the preview does not settle");
    }

    #[test]
    fn a_snip_shows_what_its_export_will_look_like_on_any_screens() {
        let setups = [
            // Two points of a Mac laptop next to one of a desktop screen.
            [
                screen(1, [0, 0, 800, 600], 2.0, (0.0, 0.0)),
                screen(2, [800, 0, 500, 300], 1.0, (400.0, 0.0)),
            ],
            // Windows with 100% and 150%, where a snip counts in pixels.
            [
                screen(1, [0, 0, 400, 300], 1.0, (0.0, 0.0)),
                screen(2, [400, 0, 600, 450], 1.0, (400.0, 0.0)),
            ],
            // Windows with 150% on both.
            [
                screen(1, [0, 0, 600, 450], 1.5, (0.0, 0.0)),
                screen(2, [600, 0, 600, 450], 1.5, (400.0, 0.0)),
            ],
        ];
        let selections = [
            LogicalRect::new(30.0, 20.0, 260.0, 200.0),
            LogicalRect::new(31.3, 20.7, 250.4, 180.9),
            // On both, partly on none, and over the edge.
            LogicalRect::new(280.0, 30.0, 260.0, 200.0),
            LogicalRect::new(270.25, 10.6, 250.0, 240.5),
            LogicalRect::new(-40.0, -30.0, 280.0, 210.0),
        ];
        for (setup, displays) in setups.iter().enumerate() {
            for selection in selections {
                let mut session = SnipSession::new(1, displays.to_vec(), Vec::new());
                session.selection = Some(selection);
                for item in redactions() {
                    session.annotations.push_item(item);
                }
                let mut preview = LiveRedactionPreview::default();
                settle(&mut preview, &session);

                let displays: Vec<_> = displays.iter().collect();
                let (picture, scale) =
                    OffscreenCompositor::crop_displays(&displays, selection).unwrap();
                let items = redactions().map(|item| item.scaled(scale));
                let export =
                    OffscreenCompositor::composite_with_scale(&picture, &items, scale).unwrap();
                let pixel = |frame: &BgraFrame, x: i32, y: i32| -> [u8; 4] {
                    let start = (y as u32 * frame.stride + x as u32 * 4) as usize;
                    frame.pixels[start..start + 4].try_into().unwrap()
                };
                let mut redacted = HashSet::new();
                for tile in preview.canvas.tiles().values() {
                    let shown = tile.pixels.as_chunks::<4>().0;
                    for (i, shown) in (0..).zip(shown) {
                        let x = tile.rect.x + i % tile.rect.width as i32;
                        let y = tile.rect.y + i / tile.rect.width as i32;
                        // The export drops the colors of what is not on any screen.
                        if pixel(&picture, x, y)[3] != 0 {
                            let export = pixel(&export, x, y);
                            assert_eq!(*shown, export, "{setup}, {selection:?}: {x}, {y}");
                        }
                        redacted.insert((x, y));
                    }
                }
                for y in 0..picture.height as i32 {
                    for x in (0..picture.width as i32).filter(|&x| !redacted.contains(&(x, y))) {
                        assert_eq!(pixel(&export, x, y), pixel(&picture, x, y));
                    }
                }
            }
        }
    }

    #[test]
    fn dragging_a_selection_only_changes_redactions_it_uncovers() {
        let displays = vec![screen(1, [0, 0, 1200, 900], 2.0, (0.0, 0.0))];
        let mut session = SnipSession::new(1, displays, Vec::new());
        let selection = LogicalRect::new(100.0, 80.0, 250.0, 200.0);
        session.selection = Some(selection);
        session.annotations.push_item(redactions()[0].clone());
        let mut preview = LiveRedactionPreview::default();
        settle(&mut preview, &session);
        let drawn = preview.canvas.generation();

        let mut drag = |to: LogicalRect| {
            let from = session.selection.replace(to).unwrap();
            let layer = &mut session.annotations;
            layer.translate_all(from.x - to.x, from.y - to.y);
            session.drag_mode = Some(SnipDragMode::MoveSelection);
            preview.draw_snip(&session, to).unwrap();
            let left = preview.ground.as_ref().unwrap().selection.x;
            let ends = preview
                .canvas
                .tiles()
                .values()
                .map(|tile| left + (tile.rect.x + tile.rect.width as i32) as f32 / 2.0);
            assert!(ends.fold(0.0, f32::max) >= to.right());
            preview.canvas.generation()
        };
        let mut smaller = selection;
        smaller.width -= 40.0;
        assert_eq!(drag(smaller), drawn);
        assert_eq!(drag(selection.nudge(0.0, 12.5)), drawn);
        assert_eq!(drag(selection), drawn);
        // The stroke goes on for 63 points to the right of the selection.
        assert!(drag(selection.nudge(40.0, 0.0)) > drawn);
    }
}
