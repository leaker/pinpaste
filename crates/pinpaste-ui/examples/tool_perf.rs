//! Time every annotation tool on a hidden 4K snip overlay, one frame at a time.
//!
//! `cargo run -p pinpaste-ui --example tool_perf [name filter]`
//!
//! `input` is the pointer events of one frame (8 moves, a 1000 Hz mouse at 120 Hz) and `draw`
//! builds the frame, both in milliseconds on the CPU. Each shows the median of the first and of the
//! last quarter of the stroke, so a tool that slows down as the stroke grows stands out. Nothing is
//! presented and the desktop is not captured.

use std::sync::Arc;
use std::time::Instant;

use gpui::{
    AnyWindowHandle, App, AppContext, AsyncApp, Entity, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, point, px,
};
use pinpaste_core::annotation::{
    AnnotationStyle, AnnotationTool, MosaicEffect, MosaicShape, ShapeFillMode, StrokeDash,
    TextEffect,
};
use pinpaste_core::color::{ColorFormat, Rgba8};
use pinpaste_core::config::{AppConfig, AppPaths};
use pinpaste_core::geometry::{DisplayId, LogicalPoint, LogicalRect, MonitorInfo, PhysicalRect};
use pinpaste_core::history::SnipHistoryStore;
use pinpaste_core::pin::{ImageStorage, PinContent, PinGroupId, PinId, PinItem, PinTransform};
use pinpaste_core::snip::{BgraFrame, CapturedDisplay, DetectedElement, DetectedKind, SnipSession};
use pinpaste_platform::PlatformBundle;
use pinpaste_ui::gpui_compat;
use pinpaste_ui::pin::PinWindowView;
use pinpaste_ui::snip::SnipOverlayView;
use pinpaste_ui::state::{AppServices, AppStore, ConfigStore, PinManager, SnipCoordinator};
use pinpaste_ui::toast::ToastManager;

const W: u32 = 3840;
const H: u32 = 2160;
const EVENTS_PER_FRAME: usize = 8;

struct Probe {
    session: Entity<SnipSession>,
    window: AnyWindowHandle,
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn median(values: &[f64]) -> f64 {
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

impl Probe {
    fn session<R>(&self, cx: &mut AsyncApp, f: impl FnOnce(&mut SnipSession) -> R) -> R {
        cx.update(|cx| {
            self.session.update(cx, |s, cx| {
                let out = f(s);
                cx.notify();
                out
            })
        })
    }

    fn draw(&self, cx: &mut AsyncApp) -> f64 {
        let start = Instant::now();
        cx.update_window(self.window, |_, w, cx| w.draw(cx).clear(cx))
            .unwrap();
        ms(start)
    }

    fn send(&self, cx: &mut AsyncApp, inputs: Vec<PlatformInput>) -> f64 {
        let start = Instant::now();
        cx.update_window(self.window, |_, w, cx| {
            for input in inputs {
                w.dispatch_event(input, cx);
            }
        })
        .unwrap();
        ms(start)
    }

    fn reset(&self, cx: &mut AsyncApp) {
        self.session(cx, |s| {
            s.clear_selection();
            s.select_rect(LogicalRect::new(0.0, 0.0, W as f32, H as f32));
        });
        self.draw(cx);
    }

    /// Drag along `path` and print the cost of its frames, of releasing, and of the next frame.
    fn drag(&self, cx: &mut AsyncApp, name: &str, frames: usize, path: impl Fn(f32) -> (f32, f32)) {
        let total = frames * EVENTS_PER_FRAME;
        let at = |i: usize| {
            let (x, y) = path(i as f32 / total as f32);
            point(px(x), px(y))
        };
        self.send(
            cx,
            vec![PlatformInput::MouseDown(MouseDownEvent {
                position: at(0),
                button: MouseButton::Left,
                click_count: 1,
                first_mouse: false,
                modifiers: Default::default(),
            })],
        );
        self.draw(cx);
        let (mut input, mut draw) = (Vec::new(), Vec::new());
        for frame in 0..frames {
            let moves = (1..=EVENTS_PER_FRAME)
                .map(|i| {
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: at(frame * EVENTS_PER_FRAME + i),
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Default::default(),
                    })
                })
                .collect();
            input.push(self.send(cx, moves));
            draw.push(self.draw(cx));
        }
        let release = self.send(
            cx,
            vec![PlatformInput::MouseUp(MouseUpEvent {
                position: at(total),
                button: MouseButton::Left,
                click_count: 1,
                modifiers: Default::default(),
            })],
        ) + self.draw(cx);
        report(name, &input, &draw, Some(release));
    }

    /// Move the pointer along `path` with no button held.
    fn hover(
        &self,
        cx: &mut AsyncApp,
        name: &str,
        frames: usize,
        path: impl Fn(f32) -> (f32, f32),
    ) {
        let total = frames * EVENTS_PER_FRAME;
        let (mut input, mut draw) = (Vec::new(), Vec::new());
        for frame in 0..frames {
            let moves = (1..=EVENTS_PER_FRAME)
                .map(|i| {
                    let (x, y) = path((frame * EVENTS_PER_FRAME + i) as f32 / total as f32);
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: point(px(x), px(y)),
                        pressed_button: None,
                        modifiers: Default::default(),
                    })
                })
                .collect();
            input.push(self.send(cx, moves));
            draw.push(self.draw(cx));
        }
        report(name, &input, &draw, None);
    }

    /// Click at `(x, y)` and return the cost of the click and of the frame after it.
    fn click(&self, cx: &mut AsyncApp, (x, y): (f32, f32)) -> (f64, f64) {
        let position = point(px(x), px(y));
        let input = self.send(
            cx,
            vec![
                PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    first_mouse: false,
                    modifiers: Default::default(),
                }),
                PlatformInput::MouseUp(MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: Default::default(),
                }),
            ],
        );
        (input, self.draw(cx))
    }

    /// Change the session once per frame.
    fn series(
        &self,
        cx: &mut AsyncApp,
        name: &str,
        frames: usize,
        change: impl Fn(&mut SnipSession, usize),
    ) {
        let (mut input, mut draw) = (Vec::new(), Vec::new());
        for i in 0..frames {
            let start = Instant::now();
            self.session(cx, |s| change(s, i));
            input.push(ms(start));
            draw.push(self.draw(cx));
        }
        report(name, &input, &draw, None);
    }
}

fn report(name: &str, input: &[f64], draw: &[f64], release: Option<f64>) {
    let q = (draw.len() / 4).max(1);
    let max = draw
        .iter()
        .zip(input)
        .map(|(a, b)| a + b)
        .fold(0.0, f64::max);
    println!(
        "{name:<34} input {:>6.2} → {:>6.2}   draw {:>6.2} → {:>6.2}   worst {max:>6.2}   release {}",
        median(&input[..q]),
        median(&input[input.len() - q..]),
        median(&draw[..q]),
        median(&draw[draw.len() - q..]),
        release.map_or("-".into(), |r| format!("{r:.2}")),
    );
}

fn wave(t: f32) -> (f32, f32) {
    (400.0 + 3000.0 * t, 900.0 + 420.0 * (t * 60.0).sin())
}

fn block(t: f32) -> (f32, f32) {
    (300.0 + 2000.0 * t, 200.0 + 1200.0 * t)
}

fn diagonal(t: f32) -> (f32, f32) {
    (300.0 + 3100.0 * t, 200.0 + 1500.0 * t)
}

/// Zoom an annotated pin. The window keeps its size and the picture changes scale instead, because a
/// resized window draws itself before it can be timed.
async fn pin_zoom(probe: &Probe, cx: &mut AsyncApp) {
    let (w, h) = (1200u32, 800u32);
    let rgba: Vec<u8> = (0..w * h)
        .flat_map(|i| [(i % 251) as u8, (i / w % 256) as u8, 90, 255])
        .collect();
    let mut maker = probe.session(cx, |s| {
        s.clear_selection();
        s.clone()
    });
    maker.select_rect(LogicalRect::new(0.0, 0.0, w as f32, h as f32));
    let add = |maker: &mut SnipSession, y: f32, tool: AnnotationTool, effect: TextEffect| {
        // Choosing the active tool again would put it away.
        maker.set_active_tool(None);
        maker.set_active_tool(Some(tool));
        maker.current_style = AnnotationStyle::default_for_tool(tool);
        maker.current_style.text_effect = effect;
        maker.begin_drag(LogicalPoint::new(60.0, y));
        for i in 1..=400 {
            let x = i as f32;
            maker.update_drag(LogicalPoint::new(
                60.0 + x * 2.5,
                y + 30.0 * (x * 0.1).sin(),
            ));
        }
        maker.finish_drag();
        if let Some(draft) = maker.text_draft.as_mut() {
            draft.insert_str("Send it here by Friday 请寄到这里");
            maker.commit_text_draft();
        }
    };
    let effects = [
        TextEffect::None,
        TextEffect::Glow,
        TextEffect::Shadow,
        TextEffect::Outline,
    ];
    // A pin covered in notes: every one of them is drawn again at each zoom step.
    let mut notes = maker.clone();
    for row in 0..20 {
        add(
            &mut notes,
            20.0 + row as f32 * 38.0,
            AnnotationTool::Text,
            effects[row % effects.len()],
        );
    }
    assert_eq!(notes.annotations.items.len(), 20);
    for (row, tool, effect) in [
        (0, AnnotationTool::Text, TextEffect::None),
        (1, AnnotationTool::Text, TextEffect::Glow),
        (2, AnnotationTool::Text, TextEffect::Shadow),
        (3, AnnotationTool::Text, TextEffect::Outline),
        (4, AnnotationTool::Arrow, TextEffect::None),
        (5, AnnotationTool::Brush, TextEffect::None),
        (6, AnnotationTool::Highlighter, TextEffect::None),
        (7, AnnotationTool::Mosaic, TextEffect::None),
        (8, AnnotationTool::StepNumber, TextEffect::None),
    ] {
        add(&mut maker, 40.0 + row as f32 * 80.0, tool, effect);
    }
    assert_eq!(maker.annotations.items.len(), 9);
    for (name, source, keep) in [
        ("pin zoom: no annotations", &maker, 0),
        ("pin zoom: 4 texts", &maker, 4),
        ("pin zoom: 9 annotations", &maker, 9),
        ("pin zoom: 20 texts", &notes, 20),
    ] {
        let mut annotations = source.annotations.clone();
        annotations.items.truncate(keep);
        annotations.selected_id = None;
        let item = PinItem {
            id: PinId(1),
            group_id: PinGroupId(0),
            content: PinContent::Image {
                source: ImageStorage::InMemory(Arc::new(BgraFrame::from_rgba(w, h, &rgba))),
                width: w,
                height: h,
                source_scale: 1.0,
                annotations: Default::default(),
            },
            transform: PinTransform::default(),
            opacity: 1.0,
            click_through: false,
            visible: true,
            thumbnail_mode: false,
            color_picker_active: false,
            color_format: ColorFormat::Hex,
            annotations,
            created_at_ms: 0,
        };
        let options = gpui_compat::pin_window_options(
            LogicalRect::new(100.0, 100.0, w as f32, h as f32),
            None,
        );
        let pin = cx.update(|cx| cx.new(|_| item));
        let view_pin = pin.clone();
        let task = cx.update(|cx| {
            let manager = cx.global::<AppStore>().pins.downgrade();
            cx.open_window(options, move |window, cx| {
                cx.new(|cx| PinWindowView::new(view_pin, manager, window, cx))
            })
        });
        let window: AnyWindowHandle = task.await.unwrap().into();
        let probe = |cx: &mut AsyncApp| {
            let start = Instant::now();
            cx.update_window(window, |_, w, cx| w.draw(cx).clear(cx))
                .unwrap();
            ms(start)
        };
        probe(cx);
        let mut draw = Vec::new();
        for i in 0..40 {
            // The change itself may already draw the window, so time both together.
            let start = Instant::now();
            pin.update(cx, |pin, cx| {
                if let PinContent::Image { source_scale, .. } = &mut pin.content {
                    *source_scale = 1.0 + 0.6 * (i as f32 * 0.16).sin();
                }
                cx.notify();
            });
            probe(cx);
            draw.push(ms(start));
        }
        let still = probe(cx);
        report(name, &vec![0.0; draw.len()], &draw, Some(still));
        let _ = cx.update_window(window, |_, w, _| w.remove_window());
    }
}

async fn run(cx: &mut AsyncApp, filter: &str) {
    // Text-like detail, so blur and mosaic have something to average.
    let mut rgba = Vec::with_capacity((W * H * 4) as usize);
    for y in 0..H {
        for x in 0..W {
            let v = if (x / 3 + y / 5) % 7 == 0 { 40 } else { 235 };
            rgba.extend_from_slice(&[v, (x % 256) as u8, (y % 256) as u8, 255]);
        }
    }
    let frame = BgraFrame::from_rgba(W, H, &rgba);
    let monitor = MonitorInfo {
        id: DisplayId(1),
        name: "Probe".into(),
        is_primary: true,
        logical_bounds: LogicalRect::new(0.0, 0.0, W as f32, H as f32),
        physical_bounds: PhysicalRect::new(0, 0, W, H),
        scale_factor: 1.0,
    };
    // Overlapping windows to snap to while nothing is selected yet.
    let windows = (0..40u32)
        .map(|i| DetectedElement {
            bounds_logical: LogicalRect::new(
                (i * 83 % 2600) as f32,
                (i * 47 % 1300) as f32,
                900.0 + (i * 31 % 500) as f32,
                600.0 + (i * 17 % 300) as f32,
            ),
            display_id: DisplayId(1),
            z_order: i as i32,
            kind: DetectedKind::Window {
                pid: 1,
                title: format!("Window {i}"),
            },
        })
        .collect();
    let session = SnipSession::new(
        1,
        vec![CapturedDisplay {
            monitor: monitor.clone(),
            frame: frame.clone(),
            mosaic_cache: None,
            blur_cache: None,
        }],
        windows,
    );
    let (open_monitor, open_frame) = (monitor.clone(), frame.clone());
    let mut options = gpui_compat::snip_overlay_window_options(&monitor, false);
    options.display_id = None;
    let session = cx.update(|cx| cx.new(|_| session));
    let view_session = session.clone();
    let task = cx.update(|cx| {
        cx.open_window(options, move |window, cx| {
            cx.new(|cx| SnipOverlayView::new(monitor, frame, view_session, window, cx))
        })
    });
    let window: AnyWindowHandle = task.await.unwrap().into();
    let (scale, size) = cx
        .update_window(window, |_, w, _| (w.scale_factor(), w.viewport_size()))
        .unwrap();
    println!("window {size:?} at {scale}x");
    let probe = Probe { session, window };
    probe.reset(cx);
    let wants = |name: &str| name.contains(filter);

    // Every tool that draws by dragging.
    type Style = fn(&mut AnnotationStyle);
    type Path = fn(f32) -> (f32, f32);
    let drags: [(&str, AnnotationTool, usize, Path, Style); 20] = [
        ("rect", AnnotationTool::Rect, 60, diagonal, |_| {}),
        (
            "rect dashed+outline+fill",
            AnnotationTool::Rect,
            60,
            diagonal,
            |s| {
                s.stroke_dash = StrokeDash::Dashed;
                s.outline_width = 3.0;
                s.fill_mode = ShapeFillMode::StrokeAndFill;
                s.corner_radius = 24.0;
            },
        ),
        ("ellipse", AnnotationTool::Ellipse, 60, diagonal, |_| {}),
        (
            "ellipse dashed+outline",
            AnnotationTool::Ellipse,
            60,
            diagonal,
            |s| {
                s.stroke_dash = StrokeDash::Dashed;
                s.outline_width = 3.0;
            },
        ),
        ("line", AnnotationTool::Polyline, 60, diagonal, |_| {}),
        ("arrow", AnnotationTool::Arrow, 60, diagonal, |_| {}),
        (
            "arrow dashed+outline",
            AnnotationTool::Arrow,
            60,
            diagonal,
            |s| {
                s.stroke_dash = StrokeDash::Dashed;
                s.outline_width = 3.0;
            },
        ),
        ("brush", AnnotationTool::Brush, 400, wave, |_| {}),
        ("brush outline", AnnotationTool::Brush, 400, wave, |s| {
            s.outline_width = 3.0
        }),
        ("brush 50% opacity", AnnotationTool::Brush, 400, wave, |s| {
            s.opacity = 0.5
        }),
        (
            "highlighter",
            AnnotationTool::Highlighter,
            400,
            wave,
            |_| {},
        ),
        ("spotlight", AnnotationTool::Spotlight, 60, diagonal, |_| {}),
        (
            "spotlight rounded",
            AnnotationTool::Spotlight,
            60,
            diagonal,
            |s| {
                s.corner_radius = 24.0;
            },
        ),
        ("mosaic brush", AnnotationTool::Mosaic, 400, wave, |_| {}),
        (
            "mosaic brush 100px",
            AnnotationTool::Mosaic,
            400,
            wave,
            |s| s.stroke_width = 100.0,
        ),
        ("mosaic rect", AnnotationTool::Mosaic, 60, diagonal, |s| {
            s.mosaic_shape = MosaicShape::Rect;
        }),
        ("blur brush", AnnotationTool::Mosaic, 400, wave, |s| {
            s.mosaic_effect = MosaicEffect::Blur;
        }),
        ("blur brush 100px", AnnotationTool::Mosaic, 400, wave, |s| {
            s.mosaic_effect = MosaicEffect::Blur;
            s.stroke_width = 100.0;
        }),
        ("blur rect", AnnotationTool::Mosaic, 60, diagonal, |s| {
            s.mosaic_effect = MosaicEffect::Blur;
            s.mosaic_shape = MosaicShape::Rect;
        }),
        (
            "blur rect strongest",
            AnnotationTool::Mosaic,
            60,
            diagonal,
            |s| {
                s.mosaic_effect = MosaicEffect::Blur;
                s.mosaic_shape = MosaicShape::Rect;
                s.blur_sigma = 24.0;
            },
        ),
    ];
    for (name, tool, frames, path, style) in drags {
        if !wants(name) {
            continue;
        }
        probe.reset(cx);
        probe.session(cx, |s| {
            s.set_active_tool(Some(tool));
            s.current_style = AnnotationStyle::default_for_tool(tool);
            style(&mut s.current_style);
        });
        probe.draw(cx);
        probe.drag(cx, name, frames, path);
    }

    // Typing, one character per frame.
    for (name, effect, font_size) in [
        ("text", TextEffect::None, 36.0),
        ("text outline", TextEffect::Outline, 36.0),
        ("text shadow", TextEffect::Shadow, 36.0),
        ("text glow", TextEffect::Glow, 36.0),
        ("text emboss", TextEffect::Emboss3d, 36.0),
        ("text 120px", TextEffect::None, 120.0),
        ("text shadow 120px", TextEffect::Shadow, 120.0),
        ("text glow 120px", TextEffect::Glow, 120.0),
        ("text emboss 120px", TextEffect::Emboss3d, 120.0),
    ] {
        if !wants(name) {
            continue;
        }
        probe.reset(cx);
        probe.session(cx, |s| {
            s.set_active_tool(Some(AnnotationTool::Text));
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::Text);
            s.current_style.text_effect = effect;
            s.current_style.font_size = font_size;
            s.begin_drag(LogicalPoint::new(500.0, 500.0));
            s.finish_drag();
        });
        probe.draw(cx);
        let (mut input, mut draw) = (Vec::new(), Vec::new());
        for ch in "Send it here 请寄到这里 by Friday 3 pm, thanks 谢谢".chars() {
            let start = Instant::now();
            probe.session(cx, |s| {
                s.text_draft.as_mut().unwrap().insert_str(&ch.to_string());
            });
            input.push(ms(start));
            draw.push(probe.draw(cx));
        }
        report(name, &input, &draw, None);

        let start = Instant::now();
        probe.session(cx, |s| s.commit_text_draft());
        let commit = ms(start) + probe.draw(cx);
        let (mut input, mut draw) = (Vec::new(), Vec::new());
        for i in 0..40u32 {
            let start = Instant::now();
            probe.session(cx, |s| {
                s.restyle_selected_annotation(|st| {
                    st.color = Rgba8::rgb(200, (i * 5) as u8, 60);
                });
            });
            input.push(ms(start));
            draw.push(probe.draw(cx));
        }
        report(&format!("{name}: recolor"), &input, &draw, Some(commit));
        probe.session(cx, |s| s.set_active_tool(Some(AnnotationTool::Select)));
        probe.draw(cx);
        probe.drag(cx, &format!("{name}: move"), 40, |t| {
            (520.0 + 900.0 * t, 520.0 + 700.0 * t)
        });
        probe.series(cx, &format!("{name}: rotate"), 40, |s, i| {
            s.set_selected_rotation_deg(i as f32 * 2.0 + 1.0);
        });
    }

    // Adjust and move one large item that is already on the canvas.
    type Change = fn(&mut SnipSession, usize);
    let existing: [(&str, AnnotationTool, Path, Style, Change); 6] = [
        (
            "mosaic rect",
            AnnotationTool::Mosaic,
            block,
            |s| s.mosaic_shape = MosaicShape::Rect,
            |s, i| {
                s.update_active_style(|st| st.mosaic_block_size = 3 + i as u32 % 22);
            },
        ),
        (
            "blur rect",
            AnnotationTool::Mosaic,
            block,
            |s| {
                s.mosaic_effect = MosaicEffect::Blur;
                s.mosaic_shape = MosaicShape::Rect;
            },
            |s, i| s.update_active_style(|st| st.blur_sigma = 1.0 + i as f32 * 0.55),
        ),
        (
            "mosaic brush",
            AnnotationTool::Mosaic,
            wave,
            |s| s.stroke_width = 60.0,
            |s, i| {
                s.update_active_style(|st| st.mosaic_block_size = 3 + i as u32 % 22);
            },
        ),
        (
            "blur brush",
            AnnotationTool::Mosaic,
            wave,
            |s| {
                s.mosaic_effect = MosaicEffect::Blur;
                s.stroke_width = 60.0;
            },
            |s, i| s.update_active_style(|st| st.blur_sigma = 1.0 + i as f32 * 0.55),
        ),
        (
            "brush",
            AnnotationTool::Brush,
            wave,
            |_| {},
            |s, i| {
                s.update_active_style(|st| st.stroke_width = 1.0 + i as f32);
            },
        ),
        (
            "highlighter",
            AnnotationTool::Highlighter,
            wave,
            |_| {},
            |s, i| {
                s.update_active_style(|st| st.stroke_width = 8.0 + i as f32);
            },
        ),
    ];
    for (name, tool, path, style, change) in existing {
        let title = format!("existing {name}");
        if !wants(&title) {
            continue;
        }
        probe.reset(cx);
        probe.session(cx, |s| {
            s.set_active_tool(Some(tool));
            s.current_style = AnnotationStyle::default_for_tool(tool);
            style(&mut s.current_style);
            let at = |i: usize| {
                let (x, y) = path(i as f32 / 3200.0);
                LogicalPoint::new(x, y)
            };
            s.begin_drag(at(0));
            for i in 1..=3200 {
                s.update_drag(at(i));
            }
            s.finish_drag();
            let id = s.annotations.items.last().unwrap().id;
            s.set_active_tool(Some(AnnotationTool::Select));
            s.annotations.selected_id = Some(id);
            s.current_style = s.annotations.items.last().unwrap().style;
        });
        probe.draw(cx);
        probe.series(cx, &format!("{title}: slider"), 40, change);
        probe.series(cx, &format!("{title}: move"), 40, |s, _| {
            s.nudge_selected_annotation(4.0, 3.0);
        });
    }

    // Keep drawing, then move the whole selection, over a busy layer.
    if wants("busy") {
        probe.reset(cx);
        for i in 0..60u32 {
            let tool = [
                AnnotationTool::Rect,
                AnnotationTool::Arrow,
                AnnotationTool::Brush,
                AnnotationTool::StepNumber,
                AnnotationTool::Highlighter,
                AnnotationTool::Mosaic,
            ][i as usize % 6];
            let (x, y) = (
                200.0 + (i % 10) as f32 * 330.0,
                150.0 + (i / 10) as f32 * 260.0,
            );
            probe.session(cx, |s| {
                s.set_active_tool(Some(tool));
                s.begin_drag(LogicalPoint::new(x, y));
                for k in 1..=60 {
                    s.update_drag(LogicalPoint::new(
                        x + k as f32 * 4.0,
                        y + 60.0 + 50.0 * (k as f32 * 0.4).sin(),
                    ));
                }
                s.finish_drag();
                s.annotations.selected_id = None;
            });
        }
        probe.draw(cx);
        let count = probe.session(cx, |s| {
            s.set_active_tool(Some(AnnotationTool::Brush));
            s.annotations.items.len()
        });
        probe.draw(cx);
        probe.drag(cx, &format!("busy ({count} items): brush"), 200, wave);
        let mut input = Vec::new();
        let mut draw = Vec::new();
        for _ in 0..60 {
            let start = Instant::now();
            probe.session(cx, |s| s.nudge_selection(-3.0, -2.0));
            input.push(ms(start));
            draw.push(probe.draw(cx));
        }
        report("busy: move selection", &input, &draw, None);
        probe.session(cx, |s| s.set_active_tool(Some(AnnotationTool::Eraser)));
        probe.draw(cx);
        probe.drag(cx, "busy: eraser", 120, |t| {
            (200.0 + 3000.0 * t, 200.0 + 900.0 * t)
        });
    }

    // Clicks instead of drags: a polyline follows the pointer between its corners.
    if wants("polyline") {
        probe.reset(cx);
        probe.session(cx, |s| {
            s.set_active_tool(Some(AnnotationTool::Polyline));
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::Polyline);
        });
        probe.draw(cx);
        for i in 0..24 {
            probe.click(cx, wave(i as f32 / 24.0));
        }
        probe.hover(cx, "polyline (24 corners)", 40, diagonal);
        let start = Instant::now();
        probe.session(cx, |s| s.commit_polyline_draft());
        let commit = ms(start) + probe.draw(cx);
        println!("{:<34} {commit:.2}", "polyline: finish");
    }
    if wants("step") {
        probe.reset(cx);
        probe.session(cx, |s| {
            s.set_active_tool(Some(AnnotationTool::StepNumber));
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::StepNumber);
        });
        probe.draw(cx);
        let (input, draw): (Vec<f64>, Vec<f64>) = (0..40)
            .map(|i| {
                probe.click(
                    cx,
                    (300.0 + i as f32 * 80.0, 400.0 + (i % 5) as f32 * 200.0),
                )
            })
            .unzip();
        report("step numbers (40 clicks)", &input, &draw, None);
    }
    if wants("undo") {
        probe.reset(cx);
        for (i, tool) in [
            AnnotationTool::Mosaic,
            AnnotationTool::Brush,
            AnnotationTool::Rect,
            AnnotationTool::Mosaic,
        ]
        .into_iter()
        .cycle()
        .take(20)
        .enumerate()
        {
            probe.session(cx, |s| {
                s.set_active_tool(None);
                s.set_active_tool(Some(tool));
                s.current_style = AnnotationStyle::default_for_tool(tool);
                if i % 4 == 3 {
                    s.current_style.mosaic_effect = MosaicEffect::Blur;
                    s.current_style.mosaic_shape = MosaicShape::Rect;
                }
                let y = 200.0 + i as f32 * 80.0;
                s.begin_drag(LogicalPoint::new(300.0, y));
                for k in 1..=200 {
                    let x = k as f32 * 14.0;
                    s.update_drag(LogicalPoint::new(
                        300.0 + x,
                        y + 60.0 * (x * 0.01).sin() + 70.0,
                    ));
                }
                s.finish_drag();
            });
            probe.draw(cx);
        }
        probe.series(cx, "undo (20 large items)", 20, |s, _| {
            s.undo_committed_annotation();
        });
        probe.series(cx, "redo", 20, |s, _| {
            s.redo_committed_annotation();
        });
    }

    if wants("pin") {
        pin_zoom(&probe, cx).await;
    }

    // Before an area is chosen: windows light up under the pointer and the magnifier follows it.
    if wants("hover") {
        probe.session(cx, |s| s.clear_selection());
        probe.draw(cx);
        probe.hover(cx, "hover with magnifier", 60, diagonal);
    }

    // What a new snip does on the main thread once the screen is captured.
    if wants("open") {
        let start = Instant::now();
        let image = gpui_compat::bgra_frame_to_render_image(&open_frame);
        let copy = ms(start);
        let session = cx.update(|cx| {
            cx.new(|_| {
                SnipSession::new(
                    2,
                    vec![CapturedDisplay {
                        monitor: open_monitor.clone(),
                        frame: open_frame.clone(),
                        mosaic_cache: None,
                        blur_cache: None,
                    }],
                    vec![],
                )
            })
        });
        let mut options = gpui_compat::snip_overlay_window_options(&open_monitor, false);
        options.display_id = None;
        let start = Instant::now();
        let task = cx.update(|cx| {
            cx.open_window(options, move |window, cx| {
                cx.new(|cx| {
                    SnipOverlayView::new_with_image(
                        open_monitor,
                        open_frame,
                        image,
                        session,
                        window,
                        cx,
                    )
                })
            })
        });
        let window: AnyWindowHandle = task.await.unwrap().into();
        let open = ms(start);
        let start = Instant::now();
        cx.update_window(window, |_, w, cx| w.draw(cx).clear(cx))
            .unwrap();
        let first = ms(start);
        println!(
            "{:<34} image {copy:.2}   window {open:.2}   first frame {first:.2}",
            "open overlay"
        );
        let _ = cx.update_window(window, |_, w, _| w.remove_window());
    }

    // Choosing the area itself.
    if wants("selection") {
        probe.session(cx, |s| s.clear_selection());
        probe.draw(cx);
        probe.drag(cx, "selection", 60, diagonal);
    }
}

fn main() {
    let filter = std::env::args().nth(1).unwrap_or_default();
    gpui_compat::run_application(move |cx: &mut App| {
        pinpaste_platform::configure_background_agent_policy();
        pinpaste_ui::register_embedded_fonts(cx);
        pinpaste_render::compositor::OffscreenCompositor::warmup();
        let root = std::env::temp_dir().join(format!("pinpaste_perf_{}", std::process::id()));
        cx.set_global(AppServices {
            platform: Arc::new(PlatformBundle::default_native()),
            paths: AppPaths {
                config_dir: root.join("config"),
                config_file: root.join("config/config.toml"),
                cache_dir: root.join("cache"),
                history_dir: root.join("cache/history"),
                pin_backup_file: root.join("cache/pins_backup.toml"),
            },
            tray_guard: None,
            hotkey_guard: None,
            event_tx: None,
        });
        // Hovering would otherwise ask the apps on the real desktop what is under the pointer.
        let mut config = AppConfig::default();
        config.snip.auto_detect_ui_elements = false;
        let config = cx.new(|_| ConfigStore::new(config, root.join("config/config.toml")));
        let history = root.join("history");
        let snip = cx.new(|_| SnipCoordinator::with_history(SnipHistoryStore::load(history, 10)));
        let pins = cx.new(|_| PinManager::default());
        let toast = cx.new(|_| ToastManager::default());
        cx.set_global(AppStore {
            config,
            snip,
            pins,
            toast,
            settings_window: None,
            permission_window: None,
        });
        cx.spawn(async move |cx: &mut AsyncApp| {
            run(cx, &filter).await;
            let _ = std::fs::remove_dir_all(&root);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
