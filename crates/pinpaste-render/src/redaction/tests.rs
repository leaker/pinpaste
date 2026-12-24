use std::time::Instant;

use pinpaste_core::annotation::AnnotationStyle;

use super::*;
use crate::compositor::OffscreenCompositor;

/// The same numbers every time.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z >> 32) as u32
    }

    fn below(&mut self, end: u32) -> u32 {
        self.next() % end
    }

    fn between(&mut self, from: f32, to: f32) -> f32 {
        from + (to - from) * (self.next() as f32 / u32::MAX as f32)
    }

    fn point(&mut self, width: u32, height: u32) -> Vec2 {
        Vec2::new(
            self.between(-20.0, width as f32 + 20.0),
            self.between(-20.0, height as f32 + 20.0),
        )
    }
}

fn frame(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> BgraFrame {
    let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
    BgraFrame {
        width,
        height,
        stride: width * 4,
        pixels: pixels.flat_map(|(x, y)| pixel(x, y)).collect(),
    }
}

/// Panels in different colors with something like lines of text on them.
fn screenshot(width: u32, height: u32) -> BgraFrame {
    frame(width, height, |x, y| {
        let panel = (x / 170 + y / 130 * 3) as usize % 4;
        let paper = [
            [250, 250, 252],
            [46, 32, 30],
            [240, 200, 120],
            [120, 190, 90],
        ][panel];
        let ink = [[40, 30, 30], [220, 230, 235], [90, 40, 10], [255, 255, 255]][panel];
        let letter = (x / 3 * 7 + y / 18 * 13 + (y % 18) / 3 * 5) % 5 < 2;
        let [b, g, r] = if y % 18 < 11 && letter { ink } else { paper };
        [b, g, r.saturating_add_signed((x / 40) as i8), 255]
    })
}

fn whole(frame: &BgraFrame) -> PhysicalRect {
    PhysicalRect::new(0, 0, frame.width, frame.height)
}

fn item(geometry: AnnotationGeometry) -> AnnotationItem {
    AnnotationItem::new(AnnotationStyle::default(), geometry)
}

fn turned(mut item: AnnotationItem, degrees: f32) -> AnnotationItem {
    item.rotation_rad = degrees.to_radians();
    item
}

fn from_original(mut item: AnnotationItem) -> AnnotationItem {
    item.style.mosaic_from_original = true;
    item
}

fn blocks(points: &[(f32, f32)], brush_radius: f32, block_size: u32) -> AnnotationItem {
    item(AnnotationGeometry::Mosaic {
        strokes: points.iter().map(|&(x, y)| Vec2::new(x, y)).collect(),
        brush_radius,
        block_size,
    })
}

fn blur(points: &[(f32, f32)], brush_radius: f32, sigma: f32) -> AnnotationItem {
    item(AnnotationGeometry::GaussianBlur {
        strokes: points.iter().map(|&(x, y)| Vec2::new(x, y)).collect(),
        brush_radius,
        sigma,
    })
}

fn rect([x0, y0, x1, y1]: [f32; 4], effect: MosaicEffect) -> AnnotationItem {
    item(AnnotationGeometry::RedactRect {
        min: Vec2::new(x0, y0),
        max: Vec2::new(x1, y1),
        effect,
        block_size: 7,
        sigma: 4.0,
    })
}

/// Whether nothing of the pixel can be seen under `item`, worked out without the code that draws.
fn hides(item: &AnnotationItem, x: u32, y: u32) -> bool {
    let turn = |p: Vec2, by: f32| match item.pivot() {
        Some(pivot) => rotate_vec2(p, pivot, by),
        None => p,
    };
    let center = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
    let (points, radius, feather) = match &item.geometry {
        AnnotationGeometry::RedactRect { min, max, .. } => {
            let at = turn(center, -item.rotation_rad);
            let inside = |at: f32, a: f32, b: f32| at - 0.5 >= a.min(b) && at + 0.5 <= a.max(b);
            return inside(at.x, min.x, max.x) && inside(at.y, min.y, max.y);
        }
        AnnotationGeometry::Mosaic {
            strokes,
            brush_radius,
            ..
        } => (strokes, *brush_radius, 1.0),
        AnnotationGeometry::GaussianBlur {
            strokes,
            brush_radius,
            ..
        } => (
            strokes,
            *brush_radius,
            (brush_radius * 0.22).clamp(1.2, 2.5),
        ),
        _ => return false,
    };
    let points: Vec<Vec2> = points.iter().map(|&p| turn(p, item.rotation_rad)).collect();
    let distance = |a: Vec2, b: Vec2| {
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let length = (dx * dx + dy * dy).max(1e-6);
        let t = ((center.x - a.x) * dx + (center.y - a.y) * dy) / length;
        let t = t.clamp(0.0, 1.0);
        (center.x - a.x - dx * t).hypot(center.y - a.y - dy * t)
    };
    let nearest = points
        .windows(2)
        .map(|p| distance(p[0], p[1]))
        .fold(distance(points[0], points[0]), f32::min);
    nearest < radius - feather - 0.01
}

/// `source` with something else under the redactions, and how many pixels that is.
fn with_other_content(
    source: &BgraFrame,
    items: &[AnnotationItem],
    random: &mut Random,
) -> (BgraFrame, usize) {
    let mut pixels = source.pixels.to_vec();
    let mut replaced = 0;
    for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i as u32 % source.width, i as u32 / source.width);
        if items.iter().any(|item| hides(item, x, y)) {
            let [b, g, r, _] = random.next().to_le_bytes();
            *pixel = [b, g, r, if r % 5 == 0 { g } else { 255 }];
            replaced += 1;
        }
    }
    let other = BgraFrame {
        pixels: pixels.into(),
        ..source.clone()
    };
    (other, replaced)
}

fn redacted(source: &BgraFrame, items: &[AnnotationItem]) -> RedactionCanvas {
    let mut canvas = RedactionCanvas::default();
    let progress = canvas.update(source, whole(source), 1.0, items, Pace::Finish);
    assert!(progress.settled);
    canvas
}

#[track_caller]
fn assert_same(a: &RedactionCanvas, b: &RedactionCanvas, what: &str) {
    let coords = |canvas: &RedactionCanvas| {
        let mut coords: Vec<TileCoord> = canvas.tiles.keys().copied().collect();
        coords.sort_unstable();
        coords
    };
    assert_eq!(coords(a), coords(b), "{what}: other tiles");
    for (coord, tile) in &a.tiles {
        assert!(
            tile.pixels == b.tiles[coord].pixels,
            "{what}: tile {coord:?} differs"
        );
    }
}

#[test]
fn covered_content_does_not_show_in_the_picture() {
    let source = screenshot(700, 420);
    let arrow = item(AnnotationGeometry::Arrow {
        start: Vec2::new(20.0, 20.0),
        end: Vec2::new(600.0, 300.0),
        head_size: 20.0,
    });
    let line = [(60.0, 90.0), (180.0, 97.0), (300.0, 80.0)];
    let cases = [
        ("blocks", vec![blocks(&line, 13.0, 6)]),
        ("fine blocks", vec![blocks(&line, 13.0, 2)]),
        ("coarse blocks", vec![blocks(&line, 40.0, 48)]),
        ("blur", vec![blur(&line, 13.0, 4.0)]),
        ("faint blur", vec![blur(&line, 13.0, 0.5)]),
        ("strong blur", vec![blur(&line, 50.0, 48.0)]),
        ("a dot", vec![blur(&[(350.0, 200.0)], 60.0, 6.0)]),
        (
            "rectangles",
            vec![
                rect([40.0, 30.0, 420.5, 260.25], MosaicEffect::Pixelate),
                rect([460.0, 100.0, 690.0, 410.0], MosaicEffect::Blur),
            ],
        ),
        (
            "turned",
            vec![
                turned(rect([90.0, 80.0, 400.0, 220.0], MosaicEffect::Blur), 20.0),
                turned(blocks(&[(450.0, 300.0), (650.0, 300.0)], 18.0, 6), -35.0),
            ],
        ),
        (
            "over each other and at the edge",
            vec![
                rect([-30.0, -30.0, 200.0, 150.0], MosaicEffect::Pixelate),
                blur(&[(150.0, 100.0), (400.0, 390.0), (720.0, 430.0)], 30.0, 8.0),
                rect([190.0, 140.0, 330.0, 400.0], MosaicEffect::Blur),
                arrow,
            ],
        ),
        (
            "next to one that shows the original colors",
            vec![
                from_original(blocks(&line, 20.0, 10)),
                rect([250.0, 60.0, 500.0, 300.0], MosaicEffect::Blur),
            ],
        ),
    ];
    let mut random = Random(7);
    for (name, items) in cases {
        let (other, replaced) = with_other_content(&source, &items, &mut random);
        assert!(replaced > 5000, "{name}: only {replaced} pixels covered");
        for scale in [1.0, 2.0] {
            let export = |source: &BgraFrame| {
                OffscreenCompositor::composite_with_scale(source, &items, scale).unwrap()
            };
            assert!(
                export(&source).pixels == export(&other).pixels,
                "{name} at {scale}x depends on what it covers"
            );
        }
    }
}

#[test]
fn original_colors_only_show_when_every_redaction_wants_them() {
    let source = screenshot(400, 300);
    let line = [(60.0, 90.0), (300.0, 80.0)];
    let marks = [
        from_original(blocks(&line, 20.0, 10)),
        from_original(rect([50.0, 150.0, 350.0, 280.0], MosaicEffect::Blur)),
    ];
    let canvas = redacted(&source, &marks);
    let crop = whole(&source);
    // The middle of the rectangle is covered by nothing but the filter.
    let tile = &canvas.tiles[&(1, 1)];
    let filtered = generate_gaussian_blur_subregion(&source, crop, tile.rect, 4.0);
    let at = (60 * 128 + 60) * 4;
    assert_eq!(tile.pixels[at..at + 4], filtered[at..at + 4]);

    let hiding = |i: usize| {
        let mut marks = marks.clone();
        marks[i].style.mosaic_from_original = false;
        redacted(&source, &marks)
    };
    let all_hiding = redacted(
        &source,
        &marks.clone().map(|mut mark| {
            mark.style.mosaic_from_original = false;
            mark
        }),
    );
    assert_same(&hiding(0), &all_hiding, "blocks hide");
    assert_same(&hiding(1), &all_hiding, "the rectangle hides");
    assert!(canvas.tiles[&(1, 1)].pixels != all_hiding.tiles[&(1, 1)].pixels);
}

#[test]
fn redactions_look_like_what_is_around_them() {
    let average = |canvas: &RedactionCanvas, [x0, y0, x1, y1]: [u32; 4]| {
        let (rect, region) = canvas.region().unwrap();
        let mut sum = [0u32; 3];
        for y in y0..y1 {
            for x in x0..x1 {
                let at = ((y - rect.y as u32) * rect.width + x - rect.x as u32) as usize * 4;
                for (sum, c) in sum.iter_mut().zip(&region.pixels[at..at + 3]) {
                    *sum += *c as u32;
                }
            }
        }
        sum.map(|c| (c / ((x1 - x0) * (y1 - y0))) as i32)
    };
    for effect in [MosaicEffect::Pixelate, MosaicEffect::Blur] {
        for paper in [
            [250, 250, 250],
            [30, 30, 34],
            [200, 120, 60],
            [128, 128, 128],
        ] {
            let source = frame(300, 200, |_, _| [paper[0], paper[1], paper[2], 255]);
            let canvas = redacted(&source, &[rect([40.0, 40.0, 260.0, 160.0], effect)]);
            let mean = average(&canvas, [60, 60, 240, 140]);
            for (mean, paper) in mean.iter().zip(paper) {
                let off = (mean - paper as i32).abs();
                assert!(off < 80, "{effect:?} on {paper}: {mean}");
            }
            // But never the same all over, or it would look like nothing was redacted.
            let (_, region) = canvas.region().unwrap();
            let greens = region.pixels.iter().skip(1).step_by(4);
            let (low, high) = (greens.clone().min().unwrap(), greens.max().unwrap());
            assert!(high - low > 40, "{effect:?} on {paper:?}: {low}..{high}");
        }

        // Left half blue, right half red.
        let source = frame(400, 200, |x, _| {
            if x < 200 {
                [230, 40, 40, 255]
            } else {
                [40, 40, 230, 255]
            }
        });
        let canvas = redacted(&source, &[rect([40.0, 60.0, 360.0, 100.0], effect)]);
        let left = average(&canvas, [60, 64, 150, 96]);
        let right = average(&canvas, [250, 64, 340, 96]);
        assert!(left[0] > left[2] + 60, "{left:?}");
        assert!(right[2] > right[0] + 60, "{right:?}");
    }
}

#[test]
fn strange_pictures_and_shapes_can_be_redacted() {
    let everywhere = [-50.0, -50.0, 5000.0, 5000.0];
    let line = [(3.0, 3.0), (30.0, 30.0)];
    let items = [
        rect(everywhere, MosaicEffect::Pixelate),
        rect(everywhere, MosaicEffect::Blur),
        turned(rect(everywhere, MosaicEffect::Blur), 45.0),
        blocks(&line, 0.0, 0),
        blocks(&line, 3000.0, 4000),
        blur(&line, 3000.0, 4000.0),
        blur(&line, 0.0, 0.0),
        blur(&[], 10.0, 4.0),
        rect([5.0, 5.0, 5.0, 40.0], MosaicEffect::Blur),
        rect([700.0, 5.0, 800.0, 40.0], MosaicEffect::Blur),
        blocks(&[(-500.0, -500.0), (-400.0, -500.0)], 20.0, 6),
        rect([f32::NAN, 5.0, 80.0, 40.0], MosaicEffect::Blur),
        blur(&[(f32::NAN, 10.0), (20.0, f32::INFINITY)], 10.0, 4.0),
    ];
    for (width, height) in [(1, 1), (7, 300), (129, 9), (256, 128)] {
        for alpha in [0, 100, 255] {
            let source = frame(width, height, |x, y| [x as u8, y as u8, 90, alpha]);
            for item in &items {
                for item in [item.clone(), from_original(item.clone())] {
                    let all = std::slice::from_ref(&item);
                    let out = OffscreenCompositor::composite(&source, all).unwrap();
                    assert_eq!((out.width, out.height), (width, height));
                    redacted(&source, all).region();
                }
            }
            // Nothing is left to take a color from.
            let canvas = redacted(&source, &items[..1]);
            for pixel in canvas.region().unwrap().1.pixels.as_chunks::<4>().0 {
                let [b, g, r, a] = *pixel;
                assert!(b == g && g == r && a == 255, "{pixel:?}");
            }
        }
    }
    let empty = PhysicalRect::new(0, 0, 0, 0);
    let source = screenshot(20, 20);
    let mut canvas = RedactionCanvas::default();
    let progress = canvas.update(&source, empty, 1.0, &items, Pace::Live);
    assert!(progress.settled && canvas.tiles.is_empty() && canvas.region().is_none());
}

#[test]
fn coordinates_out_of_a_damaged_file_cover_what_they_should() {
    let source = screenshot(300, 200);
    for far in [3e6, 3e9, f32::MAX] {
        let box_at = |x0, y0, x1, y1| rect([x0, y0, x1, y1], MosaicEffect::Pixelate);
        let items = [
            box_at(-far, 90.0, far, 110.0),
            box_at(140.0, -far, 160.0, far),
            turned(box_at(-far, 90.0, far, 110.0), 180.0),
            blocks(&[(-far, 100.0), (far, 100.0)], 12.0, 6),
            blur(&[(150.0, far), (150.0, -far)], 12.0, 4.0),
        ];
        for item in items {
            let canvas = redacted(&source, std::slice::from_ref(&item));
            let (rect, picture) = canvas.region().unwrap();
            let at = |frame: &BgraFrame, x: i32, y: i32| {
                let start = y as usize * frame.stride as usize + x as usize * 4;
                <[u8; 4]>::try_from(&frame.pixels[start..start + 4]).unwrap()
            };
            let same = (145..155).flat_map(|x| (95..105).map(move |y| (x, y)));
            let same =
                same.filter(|&(x, y)| at(&source, x, y) == at(&picture, x - rect.x, y - rect.y));
            assert!(same.count() < 5, "{far}: {:?}", item.geometry);
        }
    }
}

/// Do to `items` what a user could do in one frame.
fn change(items: &mut Vec<AnnotationItem>, random: &mut Random, width: u32, height: u32) {
    let effect = |random: &mut Random| match random.below(2) {
        0 => MosaicEffect::Blur,
        _ => MosaicEffect::Pixelate,
    };
    let point = |random: &mut Random| {
        let p = random.point(width, height);
        (p.x, p.y)
    };
    let pick = |items: &[AnnotationItem], random: &mut Random| {
        (random.below(items.len().max(1) as u32) as usize).min(items.len().saturating_sub(1))
    };
    let index = pick(items, random);
    match random.below(12) {
        0 => {
            let (a, b) = (point(random), point(random));
            items.push(rect([a.0, a.1, b.0, b.1], effect(random)));
        }
        1 => items.push(blocks(&[point(random)], random.between(3.0, 40.0), 9)),
        2 => items.push(blur(&[point(random)], random.between(3.0, 40.0), 5.0)),
        3 if items.len() > 2 => {
            items.remove(index);
        }
        4 if items.len() > 1 => {
            let other = pick(items, random);
            items.swap(index, other);
        }
        5 if !items.is_empty() => items[index].rotation_rad = random.between(-3.0, 3.0),
        6 if !items.is_empty() => {
            let (dx, dy) = (random.between(-30.0, 30.0), random.between(-30.0, 30.0));
            items[index].translate(dx, dy);
        }
        // Mostly what the last one is about: draw it further, or pull at its corner.
        _ => {
            let mut to = point(random);
            let mut block = random.below(20) + 1;
            if random.below(3) > 0 {
                block = 0;
            }
            match items.last_mut().map(|item| &mut item.geometry) {
                Some(AnnotationGeometry::RedactRect {
                    max,
                    block_size,
                    sigma,
                    ..
                }) => {
                    if block > 0 {
                        (*block_size, *sigma) = (block, block as f32);
                    } else {
                        *max = Vec2::new(to.0, to.1);
                    }
                }
                Some(
                    AnnotationGeometry::Mosaic { strokes, .. }
                    | AnnotationGeometry::GaussianBlur { strokes, .. },
                ) => {
                    for _ in 0..random.below(3) + 1 {
                        let last = strokes[strokes.len() - 1];
                        to = ((last.x * 3.0 + to.0) / 4.0, (last.y * 3.0 + to.1) / 4.0);
                        strokes.push(Vec2::new(to.0, to.1));
                    }
                }
                _ => {}
            }
        }
    }
}

#[test]
fn a_canvas_with_a_long_history_matches_a_new_one() {
    let source = screenshot(620, 470);
    let crop = PhysicalRect::new(11, 23, 600, 430);
    for original in [false, true] {
        let mut random = Random(if original { 5 } else { 11 });
        let mut canvas = RedactionCanvas::default();
        let mut items: Vec<AnnotationItem> = Vec::new();
        for step in 0..260 {
            change(&mut items, &mut random, crop.width, crop.height);
            for item in &mut items {
                item.style.mosaic_from_original = original;
            }
            // Sometimes the next change comes before the colors have settled.
            let mut progress = canvas.update(&source, crop, 1.5, &items, Pace::Live);
            if random.below(3) == 0 {
                continue;
            }
            let mut updates = 0;
            while !progress.settled {
                progress = canvas.update(&source, crop, 1.5, &items, Pace::Live);
                updates += 1;
                assert!(updates < 30, "step {step} does not settle");
            }
            let mut new = RedactionCanvas::default();
            new.update(&source, crop, 1.5, &items, Pace::Finish);
            assert_same(&canvas, &new, &format!("step {step}"));
            let region = |canvas: &RedactionCanvas| canvas.region().map(|(r, f)| (r, f.pixels));
            assert!(region(&canvas) == region(&new), "step {step}: other region");
        }
        assert!(items.len() > 3, "{} redactions at the end", items.len());
    }
}

#[test]
fn a_new_redaction_covers_its_place_at_once() {
    // The colors may follow later, but nothing may be seen under a redaction in the meantime.
    let source = screenshot(1600, 1000);
    let crop = whole(&source);
    let mut canvas = RedactionCanvas::default();
    for step in 0..12 {
        let side = 200.0 + step as f32 * 70.0;
        let items = [rect([20.0, 20.0, side * 1.6, side], MosaicEffect::Blur)];
        canvas.update(&source, crop, 1.0, &items, Pace::Live);
        let new = redacted(&source, &items);
        let (rect, live) = canvas.region().unwrap();
        let (_, expected) = new.region().unwrap();
        let mut worst = 0;
        for (i, (a, b)) in live.pixels.iter().zip(expected.pixels.iter()).enumerate() {
            worst = worst.max(a.abs_diff(*b));
            assert!(
                worst < 100,
                "step {step}: {worst} off at {} of {rect:?}",
                i / 4
            );
        }
    }
}

#[test]
fn only_tiles_that_look_different_are_drawn() {
    let source = frame(1024, 768, |_, _| [240, 240, 240, 255]);
    let crop = whole(&source);
    let mut canvas = RedactionCanvas::default();
    let generations = |canvas: &RedactionCanvas| -> HashMap<TileCoord, u64> {
        let tiles = canvas.tiles.iter();
        tiles
            .map(|(&coord, tile)| (coord, tile.generation))
            .collect()
    };
    let mut items = vec![
        blur(&[(100.0, 700.0), (300.0, 700.0)], 20.0, 4.0),
        rect([40.0, 30.0, 700.0, 500.0], MosaicEffect::Blur),
    ];
    let mut update = |items: &[AnnotationItem]| {
        let progress = canvas.update(&source, crop, 1.0, items, Pace::Finish);
        (progress.changed, generations(&canvas))
    };
    let (changed, before) = update(&items);
    assert!(changed);
    let (changed, after) = update(&items);
    assert!(!changed && before == after);

    // The button is released a little further than the last drawn frame, and the draft becomes an
    // annotation with a number.
    let AnnotationGeometry::RedactRect { max, .. } = &mut items[1].geometry else {
        unreachable!()
    };
    *max = Vec2::new(733.5, 541.25);
    items[1].id = pinpaste_core::annotation::AnnotationId(4);
    let (changed, after) = update(&items);
    assert!(changed);
    assert_eq!(before[&(2, 2)], after[&(2, 2)], "a tile inside");
    assert_eq!(before[&(1, 5)], after[&(1, 5)], "another redaction");
    assert_ne!(before[&(5, 3)], after[&(5, 3)], "the corner");

    // Dragging the selection moves the annotations against it. Only rounding differs then.
    let before = after;
    for item in &mut items {
        item.translate(0.001, -0.002);
    }
    let (changed, after) = update(&items);
    assert!(!changed && before == after);

    // The brush goes on.
    items.push(blocks(&[(800.0, 100.0), (820.0, 100.0)], 13.0, 6));
    let (_, before) = update(&items);
    let AnnotationGeometry::Mosaic { strokes, .. } = &mut items[2].geometry else {
        unreachable!()
    };
    strokes.push(Vec2::new(950.0, 100.0));
    let (_, after) = update(&items);
    let new: Vec<_> = after
        .iter()
        .filter(|(c, g)| before.get(c) != Some(g))
        .collect();
    assert!((1..=2).contains(&new.len()), "{new:?}");

    items.clear();
    let (changed, after) = update(&items);
    assert!(changed && after.is_empty());
    assert!(!update(&items).0);
}

#[test]
fn a_diagonal_stroke_only_has_tiles_along_it() {
    let source = frame(3840, 2160, |_, _| [255; 4]);
    let points: Vec<(f32, f32)> = (0..=900)
        .map(|i| (100.0 + 4.0 * i as f32, 100.0 + 2.0 * i as f32))
        .collect();
    let canvas = redacted(&source, &[blur(&points, 12.0, 6.0)]);
    assert!((30..70).contains(&canvas.tiles.len()));
}

#[test]
fn tiles_filtered_together_match_tiles_filtered_alone() {
    let source = screenshot(900, 420);
    let crop = PhysicalRect::new(13, 9, 860, 400);
    // Tiles that are next to each other in both directions, gaps, a short last column and row.
    let mut items = [
        rect([10.0, 10.0, 600.0, 200.0], MosaicEffect::Blur),
        rect([800.0, 20.0, 860.0, 400.0], MosaicEffect::Blur),
        rect([100.0, 260.0, 500.0, 400.0], MosaicEffect::Blur),
    ]
    .map(from_original);
    for (new_effect, new_sigma) in [
        (MosaicEffect::Blur, 4.0),
        (MosaicEffect::Blur, 20.0),
        (MosaicEffect::Pixelate, 0.0),
    ] {
        for item in &mut items {
            let AnnotationGeometry::RedactRect { effect, sigma, .. } = &mut item.geometry else {
                unreachable!()
            };
            (*effect, *sigma) = (new_effect, new_sigma);
        }
        let mut canvas = RedactionCanvas::default();
        // Some tiles are already there, as while dragging.
        canvas.update(&source, crop, 1.0, &items[2..], Pace::Live);
        canvas.update(&source, crop, 1.0, &items, Pace::Live);
        assert!(canvas.filtered.len() > 15);
        for ((_, coord), together) in &canvas.filtered {
            let rect = tile_bounds(crop, *coord);
            let alone = match new_effect {
                MosaicEffect::Blur => {
                    generate_gaussian_blur_subregion(&source, crop, rect, new_sigma)
                }
                MosaicEffect::Pixelate => generate_mosaic_subregion(&source, crop, rect, 7),
            };
            assert!(
                together[..] == alone[..],
                "{new_sigma} differs at {coord:?}"
            );
        }
    }
}

/// The best of a few runs in milliseconds. The tests run side by side, and a single slow run says
/// more about how busy the machine is than about the code.
fn best<T>(runs: usize, mut start: impl FnMut() -> T, mut run: impl FnMut(&mut T)) -> f64 {
    let once = |_| {
        let mut state = start();
        let from = Instant::now();
        run(&mut state);
        from.elapsed().as_secs_f64() * 1000.0
    };
    (0..runs).map(once).fold(f64::MAX, f64::min)
}

#[test]
fn drawing_on_a_4k_screen_keeps_up_with_the_pointer() {
    let source = frame(3840, 2160, |x, y| [x as u8, (x >> 4) as u8, y as u8, 255]);
    let crop = whole(&source);
    let path = |to: usize| -> Vec<(f32, f32)> {
        let at = |i: usize| {
            let t = i as f32;
            (400.0 + t * 9.0, 720.0 + (t * 0.25).sin() * 420.0)
        };
        (0..=to).map(at).collect()
    };
    type Brush = fn(&[(f32, f32)]) -> AnnotationItem;
    let brushes: [(&str, Brush); 2] = [
        ("blur", |points| blur(points, 26.0, 6.0)),
        ("blocks", |points| blocks(points, 26.0, 10)),
    ];
    for (name, brush) in brushes {
        let first = best(5, RedactionCanvas::default, |canvas| {
            canvas.update(&source, crop, 1.0, &[brush(&path(1))], Pace::Live);
        });
        let long = || {
            let mut canvas = RedactionCanvas::default();
            canvas.update(&source, crop, 1.0, &[brush(&path(149))], Pace::Finish);
            canvas
        };
        let next = best(5, long, |canvas| {
            canvas.update(&source, crop, 1.0, &[brush(&path(150))], Pace::Live);
        });
        println!("{name}: first {first:.3} ms, 150th {next:.3} ms");
        assert!(first < 5.0 && next < 2.0, "{name}: {first} ms, {next} ms");
    }

    // With thirty strokes on the screen already.
    let mut items: Vec<AnnotationItem> = (0..30)
        .map(|i| {
            let y = 30.0 + i as f32 * 60.0;
            blocks(&[(40.0, y), (800.0, y)], 13.0, 6)
        })
        .collect();
    items.push(blocks(&path(20), 13.0, 6));
    let crowded = || {
        let mut canvas = RedactionCanvas::default();
        canvas.update(&source, crop, 1.0, &items, Pace::Finish);
        canvas
    };
    let mut further = items.clone();
    further[30] = blocks(&path(21), 13.0, 6);
    let next = best(5, crowded, |canvas| {
        canvas.update(&source, crop, 1.0, &further, Pace::Live);
    });
    println!("with thirty others: {next:.3} ms");
    assert!(next < 3.0, "{next} ms");
}
