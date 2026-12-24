//! Uses PinPaste from a script, without any window on the screen: the pointer and the keyboard are
//! events, the screen is a picture, and the clipboard is a folder. Tried on macOS.
//!
//! `just play PICTURE SCALE SCRIPT OUT`
//!
//! PICTURE is the screen with SCALE pixels per point. Whatever is copied, saved or shown goes to
//! the folder OUT. Positions are points in the window that the script uses. A script has one
//! command per line, and `#` begins a comment:
//!
//! | Command | What it does |
//! | --- | --- |
//! | `f1` | Starts a snip |
//! | `paste-pin`, `hide-show-pins`, `settings` | The same as in the tray menu |
//! | `on snip`, `on pin`, `on pin 2`, `on settings` | Uses that window from here on |
//! | `drag 40,20 600,420` | Presses at the first point, releases at the last |
//! | `click x,y`, `right-click x,y`, `move x,y`, `scroll x,y 1` | One event of the pointer |
//! | `key 7 cmd-c space`, `type words` | Presses keys |
//! | `hold shift`, `hold` | Holds keys down for the pointer, or lets go of them |
//! | `zoom x,y 1.5` | Zooms a pin like the wheel |
//! | `config locale ja-JP`, `config theme light` | Changes a setting, see `config` below |
//! | `wait 20` | Lets two seconds pass |
//! | `shot name` | Saves a picture of the window |
//! | `state` | Prints the annotations |
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    AnyWindowHandle, AppContext, HeadlessAppContext, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Point, ScrollDelta, ScrollEvent,
    point, px, size,
};
use pinpaste_core::config::{AppConfig, AppPaths, Locale, ThemeMode};
use pinpaste_core::geometry::*;
use pinpaste_core::history::SnipHistoryStore;
use pinpaste_core::i18n::Strings;
use pinpaste_core::pin::PinItem;
use pinpaste_core::snip::*;
use pinpaste_platform::capture::ScreenCapturer;
use pinpaste_platform::clipboard::{ClipboardPayload, ClipboardService};
use pinpaste_platform::inspector::WindowInspector;
use pinpaste_platform::ocr::OcrService;
use pinpaste_platform::permission::{PermissionKind, PermissionManager, PermissionState};
use pinpaste_platform::window_ext::{CursorReticleSpec, WindowExtender};
use pinpaste_platform::{PlatformBundle, PlatformResult};
use pinpaste_ui::state::{AppServices, AppStore, ConfigStore, PinManager, SnipCoordinator};
use pinpaste_ui::toast::ToastManager;
use raw_window_handle::RawWindowHandle;

struct Screen(CapturedDisplay);
#[async_trait::async_trait]
impl ScreenCapturer for Screen {
    async fn warmup(&self) -> PlatformResult<()> {
        Ok(())
    }
    fn list_monitors(&self) -> PlatformResult<Vec<MonitorInfo>> {
        Ok(vec![self.0.monitor.clone()])
    }
    async fn capture_all_displays(&self) -> PlatformResult<Vec<CapturedDisplay>> {
        Ok(vec![self.0.clone()])
    }
}

struct NoWindows;
impl WindowInspector for NoWindows {
    fn list_visible_windows(&self, _: u32, _: bool) -> PlatformResult<Vec<DetectedElement>> {
        Ok(Vec::new())
    }
}

struct Folder {
    dir: PathBuf,
    count: AtomicUsize,
    last: Mutex<Option<BgraFrame>>,
}
impl Folder {
    fn name(&self, kind: &str) -> PathBuf {
        let n = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        self.dir.join(format!("clipboard_{n}.{kind}"))
    }
}
impl ClipboardService for Folder {
    fn read_pinnable_content(&self) -> PlatformResult<Option<ClipboardPayload>> {
        Ok(self
            .last
            .lock()
            .unwrap()
            .clone()
            .map(ClipboardPayload::Image))
    }
    fn write_image_png(&self, png: &[u8]) -> PlatformResult<()> {
        let path = self.name("png");
        std::fs::write(&path, png).unwrap();
        let picture = image::load_from_memory(png).unwrap().to_rgba8();
        println!(
            "  clipboard: {} ({} x {})",
            path.display(),
            picture.width(),
            picture.height()
        );
        *self.last.lock().unwrap() = Some(BgraFrame::from_rgba(
            picture.width(),
            picture.height(),
            picture.as_raw(),
        ));
        Ok(())
    }
    fn write_text(&self, text: &str) -> PlatformResult<()> {
        let path = self.name("txt");
        std::fs::write(&path, text).unwrap();
        println!("  clipboard: {} ({text:?})", path.display());
        Ok(())
    }
}

struct Granted;
impl PermissionManager for Granted {
    fn check(&self, _: PermissionKind) -> PermissionState {
        PermissionState::Granted
    }
    fn request_or_open_settings(&self, _: PermissionKind) -> PlatformResult<()> {
        Ok(())
    }
}

/// Keeps the picture it was asked to read.
struct Reader(PathBuf);
impl OcrService for Reader {
    fn recognize_text(&self, png: &[u8]) -> PlatformResult<String> {
        std::fs::write(self.0.join("ocr.png"), png).unwrap();
        Ok("(the text of ocr.png)".into())
    }
}

struct Quiet;
impl WindowExtender for Quiet {
    fn configure_snip_overlay(
        &self,
        _: RawWindowHandle,
        _: &MonitorInfo,
        _: bool,
    ) -> PlatformResult<()> {
        Ok(())
    }
    fn configure_pin_window(&self, _: RawWindowHandle, _: LogicalRect) -> PlatformResult<()> {
        Ok(())
    }
    fn configure_toast_window(&self, _: RawWindowHandle, _: LogicalRect) -> PlatformResult<()> {
        Ok(())
    }
    fn hide_toast_window(&self, _: RawWindowHandle) -> PlatformResult<()> {
        Ok(())
    }
    fn prepare_close(&self, _: RawWindowHandle) -> PlatformResult<()> {
        Ok(())
    }
    fn focus_window(&self, _: RawWindowHandle) -> PlatformResult<()> {
        Ok(())
    }
    fn window_frame_global(&self, _: RawWindowHandle) -> PlatformResult<LogicalRect> {
        unreachable!()
    }
    fn set_window_frame_global(&self, _: RawWindowHandle, _: LogicalRect) -> PlatformResult<()> {
        Ok(())
    }
    fn set_always_on_top(&self, _: RawWindowHandle, _: bool) -> PlatformResult<()> {
        Ok(())
    }
    fn set_click_through(&self, _: RawWindowHandle, _: bool) -> PlatformResult<()> {
        Ok(())
    }
    fn set_window_opacity(&self, _: RawWindowHandle, _: f32) -> PlatformResult<()> {
        Ok(())
    }
    fn set_excluded_from_capture(&self, _: RawWindowHandle, _: bool) -> PlatformResult<()> {
        Ok(())
    }
    fn set_ime_enabled(&self, _: RawWindowHandle, _: bool) -> PlatformResult<()> {
        Ok(())
    }
    fn set_custom_reticle_cursor(
        &self,
        _: RawWindowHandle,
        _: Option<CursorReticleSpec>,
        _: bool,
    ) -> PlatformResult<bool> {
        Ok(false)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum On {
    Snip,
    Pin(usize),
    Settings,
}

struct Play {
    cx: HeadlessAppContext,
    /// Settings and history, deleted at the end.
    home: PathBuf,
    out: PathBuf,
    scale: f32,
    on: On,
    shots: usize,
    /// Selection of the snip, which is where a new pin appears.
    selection: Option<LogicalRect>,
    pins: Vec<AnyWindowHandle>,
    held: Modifiers,
    last_click: Option<(Point<gpui::Pixels>, usize)>,
}

impl Play {
    fn new(picture: &Path, scale: f32, out: &Path) -> Self {
        std::fs::create_dir_all(out.join("saved")).unwrap();
        let text = gpui_platform::current_platform(true).text_system();
        let mut cx = HeadlessAppContext::with_platform(
            text,
            Arc::new(pinpaste_ui::icons::PinPasteAssets),
            gpui_platform::current_headless_renderer,
        );
        // Encoding runs on real threads.
        cx.allow_parking();
        let picture = image::open(picture).unwrap().to_rgba8();
        let (pw, ph) = (picture.width(), picture.height());
        let monitor = MonitorInfo {
            id: DisplayId(1),
            name: "Screen".into(),
            is_primary: true,
            logical_bounds: LogicalRect::new(0.0, 0.0, pw as f32 / scale, ph as f32 / scale),
            physical_bounds: PhysicalRect::new(0, 0, pw, ph),
            scale_factor: scale,
        };
        let frame = BgraFrame::from_rgba(pw, ph, picture.as_raw());
        let display = CapturedDisplay { monitor, frame };
        let root = std::env::temp_dir().join(format!("pinpaste_play_{}", std::process::id()));
        let home = root.clone();
        cx.update(|cx| {
            pinpaste_ui::register_embedded_fonts(cx);
            pinpaste_ui::actions::register_default_keybindings(cx);
            let paths = AppPaths {
                config_dir: root.join("config"),
                config_file: root.join("config/config.toml"),
                cache_dir: root.join("cache"),
                history_dir: root.join("cache/history"),
                pin_backup_file: root.join("cache/pins_backup.toml"),
            };
            let mut config = AppConfig::default();
            config.general.locale = Locale::from_code("en-US");
            config.general.theme = ThemeMode::Dark;
            config.output.quick_save_dir = out.join("saved");
            let platform = PlatformBundle {
                capturer: Arc::new(Screen(display)),
                inspector: Arc::new(NoWindows),
                window_ext: Arc::new(Quiet),
                clipboard: Arc::new(Folder {
                    dir: out.to_path_buf(),
                    count: AtomicUsize::new(0),
                    last: Mutex::new(None),
                }),
                permissions: Arc::new(Granted),
                ocr: Arc::new(Reader(out.to_path_buf())),
            };
            cx.set_global(AppServices {
                platform: Arc::new(platform),
                paths,
                tray_guard: None,
                hotkey_guard: None,
                event_tx: None,
            });
            let mut store = ConfigStore::new(config, root.join("config/config.toml"));
            store.strings = Strings::for_locale(&store.config.general.locale);
            let config = cx.new(|_| store);
            let snip = cx.new(|_| {
                SnipCoordinator::with_history(SnipHistoryStore::load(
                    root.join("cache/history"),
                    10,
                ))
            });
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
        });
        Self {
            cx,
            home,
            out: out.to_path_buf(),
            scale,
            on: On::Snip,
            shots: 0,
            selection: None,
            pins: Vec::new(),
            held: Modifiers::default(),
            last_click: None,
        }
    }

    fn window(&mut self) -> Option<AnyWindowHandle> {
        let on = self.on;
        match on {
            On::Snip => self.cx.update(|cx| {
                let snip = cx.global::<AppStore>().snip.clone();
                snip.read(cx).overlay_windows().first().map(|w| (*w).into())
            }),
            On::Pin(n) => self.pins.get(n).copied(),
            On::Settings => self
                .cx
                .update(|cx| cx.global::<AppStore>().settings_window.map(Into::into)),
        }
    }

    fn resize(&mut self, window: AnyWindowHandle, w: f32, h: f32) {
        self.cx
            .update_window(window, |_, win, _| win.resize(size(px(w), px(h))))
            .unwrap();
        self.cx
            .simulate_window_scale_factor_change(window, self.scale);
    }

    /// Lets everything that was started finish, and draws the windows.
    fn settle(&mut self, frames: usize) {
        for _ in 0..frames {
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(1));
            self.adopt_pins();
            let window = self.window();
            if let Some(window) = window {
                let _ = self.cx.update_window(window, |_, w, cx| {
                    w.refresh();
                    w.draw(cx).clear(cx);
                });
            }
        }
        self.cx.run_until_parked();
    }

    /// New pins get the size that the app gives them through the operating system.
    fn adopt_pins(&mut self) {
        let open: Vec<_> = self.cx.update(|cx| {
            let pins = cx.global::<AppStore>().pins.clone();
            pins.read(cx)
                .open_handles()
                .into_iter()
                .map(|(id, w)| (id, w.into()))
                .collect()
        });
        for (id, window) in open {
            if !self.pins.contains(&window) {
                self.pins.push(window);
                let place = self.selection.take();
                let pin = self.pin_item(window);
                let (w, h) =
                    place.map_or_else(|| pin.target_logical_size(), |s| (s.width, s.height));
                self.resize(window, w, h);
                println!("  pin {} is open, {w} x {h} (id {})", self.pins.len(), id.0);
            }
        }
    }

    fn pin_item(&mut self, window: AnyWindowHandle) -> PinItem {
        self.cx
            .update_window(window, |view, _, cx| {
                let view = view
                    .downcast::<pinpaste_ui::pin::pin_window::PinWindowView>()
                    .ok()
                    .unwrap();
                view.read(cx).pin_entity().read(cx).clone()
            })
            .unwrap()
    }

    fn remember_selection(&mut self) {
        if self.on == On::Snip {
            self.selection = self.cx.update(|cx| {
                let snip = cx.global::<AppStore>().snip.clone();
                snip.read(cx)
                    .active_session()
                    .and_then(|s| s.read(cx).selection)
            });
        }
    }

    fn event(&mut self, event: PlatformInput) {
        let Some(window) = self.window() else {
            println!("  no window for {:?}", self.on);
            return;
        };
        let before = matches!(self.on, On::Pin(_)).then(|| self.pin_item(window));
        self.remember_selection();
        let _ = self.cx.update_window(window, |_, w, cx| {
            w.dispatch_event(event, cx);
        });
        self.settle(2);
        if let Some(before) = before {
            self.follow(window, before);
        }
    }

    fn key(&mut self, name: &str) {
        let Some(window) = self.window() else {
            println!("  no window for {:?}", self.on);
            return;
        };
        let stroke = Keystroke::parse(Box::leak(name.to_string().into_boxed_str())).unwrap();
        let before = matches!(self.on, On::Pin(_)).then(|| self.pin_item(window));
        self.remember_selection();
        let _ = self.cx.update_window(window, |_, w, cx| {
            w.dispatch_keystroke(stroke, cx);
        });
        self.settle(4);
        if let Some(before) = before {
            self.follow(window, before);
        }
    }

    /// What the app does through the operating system.
    fn follow(&mut self, window: AnyWindowHandle, before: PinItem) {
        if self.cx.update_window(window, |_, _, _| ()).is_err() {
            println!("  the pin is closed");
            return;
        }
        let after = self.pin_item(window);
        let turned =
            (after.transform.rotation_deg - before.transform.rotation_deg).rem_euclid(180) == 90;
        if after.thumbnail_mode != before.thumbnail_mode
            || after.transform.scale != before.transform.scale
            || turned
        {
            let (w, h) = after.target_logical_size();
            self.resize(window, w, h);
            println!("  the pin is now {w} x {h}");
        }
        self.settle(2);
    }

    fn at(text: &str) -> Point<gpui::Pixels> {
        let (x, y) = text.split_once(',').expect("a position is x,y");
        point(px(x.parse().unwrap()), px(y.parse().unwrap()))
    }

    fn drag(&mut self, points: &[Point<gpui::Pixels>], button: MouseButton) {
        let modifiers = self.held;
        let first = points[0];
        self.event(PlatformInput::MouseMove(MouseMoveEvent {
            position: first,
            pressed_button: None,
            modifiers,
        }));
        let click_count = match self.last_click {
            Some((at, n)) if at == first && points.len() == 1 => n + 1,
            _ => 1,
        };
        self.last_click = (points.len() == 1).then_some((first, click_count));
        self.event(PlatformInput::MouseDown(MouseDownEvent {
            button,
            position: first,
            modifiers,
            click_count,
            first_mouse: false,
        }));
        for pair in points.windows(2) {
            let steps = 12;
            for i in 1..=steps {
                let t = i as f32 / steps as f32;
                let position = point(
                    pair[0].x + (pair[1].x - pair[0].x) * t,
                    pair[0].y + (pair[1].y - pair[0].y) * t,
                );
                self.event(PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: Some(button),
                    modifiers,
                }));
            }
        }
        let position = *points.last().unwrap();
        self.event(PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers,
            click_count,
        }));
    }

    fn run(&mut self, line: &str) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let rest = &words[1..];
        match words[0] {
            "f1" => {
                self.on = On::Snip;
                self.cx.update(|cx| {
                    let snip = cx.global::<AppStore>().snip.clone();
                    SnipCoordinator::start_snip(snip, cx);
                });
                self.settle(6);
                if let Some(window) = self.window() {
                    self.cx
                        .simulate_window_scale_factor_change(window, self.scale);
                }
                self.settle(4);
            }
            "paste-pin" => {
                self.cx.update(|cx| {
                    let pins = cx.global::<AppStore>().pins.clone();
                    PinManager::paste_from_clipboard(pins, cx);
                });
                self.settle(6);
            }
            "hide-show-pins" => {
                for _ in 0..2 {
                    self.cx.update(|cx| {
                        let pins = cx.global::<AppStore>().pins.clone();
                        PinManager::toggle_all_visibility(pins, cx);
                    });
                    self.settle(8);
                }
            }
            "settings" => {
                self.cx.update(AppStore::open_or_focus_settings);
                self.on = On::Settings;
                self.settle(4);
                if let Some(window) = self.window() {
                    self.cx
                        .simulate_window_scale_factor_change(window, self.scale);
                }
                self.settle(3);
            }
            "on" => {
                self.on = match rest[0] {
                    "snip" => On::Snip,
                    "settings" => On::Settings,
                    "pin" => {
                        On::Pin(rest.get(1).map_or(self.pins.len(), |n| n.parse().unwrap()) - 1)
                    }
                    other => panic!("no window called {other}"),
                };
                self.settle(2);
            }
            "key" => rest.iter().for_each(|name| self.key(name)),
            "type" => line[5..].chars().for_each(|c| {
                self.key(&if c == ' ' {
                    "space".into()
                } else {
                    c.to_string()
                })
            }),
            "hold" => {
                let has = |name| rest.contains(&name);
                self.held = Modifiers {
                    control: has("ctrl"),
                    alt: has("alt"),
                    shift: has("shift"),
                    platform: has("cmd"),
                    function: false,
                };
            }
            "move" => {
                let modifiers = self.held;
                self.event(PlatformInput::MouseMove(MouseMoveEvent {
                    position: Self::at(rest[0]),
                    pressed_button: None,
                    modifiers,
                }));
                self.cx.advance_clock(Duration::from_millis(700));
                self.settle(2);
            }
            "click" => self.drag(&[Self::at(rest[0])], MouseButton::Left),
            "right-click" => self.drag(&[Self::at(rest[0])], MouseButton::Right),
            "drag" => {
                let points: Vec<_> = rest.iter().map(|p| Self::at(p)).collect();
                self.drag(&points, MouseButton::Left);
            }
            "scroll" => {
                let (position, lines) = (Self::at(rest[0]), rest[1].parse::<f32>().unwrap());
                self.event(PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta: ScrollDelta::Lines(point(0.0, lines)),
                    modifiers: self.held,
                    ..Default::default()
                }));
            }
            // As the wheel does, which needs a window of the operating system.
            "zoom" => {
                let window = self.window().unwrap();
                let (at, factor) = (Self::at(rest[0]), rest[1].parse::<f32>().unwrap());
                let bounds = self
                    .cx
                    .update_window(window, |view, w, cx| {
                        let view = view
                            .downcast::<pinpaste_ui::pin::pin_window::PinWindowView>()
                            .ok()
                            .unwrap();
                        let pin = view.read(cx).pin_entity();
                        let size = w.viewport_size();
                        pin.update(cx, |pin, cx| {
                            let origin = pin.transform.origin;
                            let frame = LogicalRect::new(
                                origin.x,
                                origin.y,
                                size.width.into(),
                                size.height.into(),
                            );
                            let cursor = LogicalPoint::new(
                                origin.x + f32::from(at.x),
                                origin.y + f32::from(at.y),
                            );
                            cx.notify();
                            pin.zoom_at(cursor, frame, factor)
                        })
                    })
                    .unwrap();
                self.resize(window, bounds.width, bounds.height);
                println!(
                    "  the pin is now {} x {} at {}, {}",
                    bounds.width, bounds.height, bounds.x, bounds.y
                );
                self.settle(3);
            }
            "resize" => {
                let window = self.window().unwrap();
                self.resize(window, rest[0].parse().unwrap(), rest[1].parse().unwrap());
                self.settle(3);
            }
            "wait" => {
                for _ in 0..rest.first().map_or(10, |n| n.parse().unwrap()) {
                    self.cx.advance_clock(Duration::from_millis(100));
                    self.settle(1);
                }
            }
            "config" => {
                let (name, value) = (rest[0].to_string(), rest[1].to_string());
                self.cx.update(|cx| {
                    let config = cx.global::<AppStore>().config.clone();
                    config.update(cx, |store, cx| {
                        match name.as_str() {
                            "original" => store.config.snip.mosaic_from_original = value == "on",
                            "remember" => store.config.snip.remember_last_tool = value == "on",
                            "magnifier" => store.config.snip.show_magnifier = value == "on",
                            "theme" => {
                                store.config.general.theme = if value == "light" {
                                    ThemeMode::Light
                                } else {
                                    ThemeMode::Dark
                                }
                            }
                            "locale" => {
                                store.config.general.locale = Locale::from_code(&value);
                                store.strings = Strings::for_locale(&store.config.general.locale);
                            }
                            other => panic!("no setting called {other}"),
                        }
                        cx.notify();
                    });
                });
                self.settle(3);
            }
            "shot" => {
                self.settle(30);
                self.shots += 1;
                let name = format!("{:02}_{}.png", self.shots, rest.join("_"));
                let Some(window) = self.window() else {
                    println!("  nothing to show, {:?} is not open", self.on);
                    return;
                };
                let shot = self.cx.capture_screenshot(window).unwrap();
                shot.save(self.out.join(&name)).unwrap();
                println!(
                    "  screen: {} ({} x {} pixels)",
                    self.out.join(name).display(),
                    shot.width(),
                    shot.height()
                );
            }
            "state" => {
                let window = self.window().unwrap();
                if let On::Pin(_) = self.on {
                    let pin = self.pin_item(window);
                    let size = self
                        .cx
                        .update_window(window, |_, w, _| w.viewport_size())
                        .unwrap();
                    println!(
                        "  window {:?} x {:?}, base {:?}, target {:?}, {:?}",
                        size.width,
                        size.height,
                        pin.content.logical_base_size(),
                        pin.target_logical_size(),
                        pin.transform
                    );
                    for item in pin.annotations.items.iter().chain(&pin.annotations.draft) {
                        println!(
                            "  {:?} from_original={} {:?}",
                            item.tool_kind(),
                            item.style.mosaic_from_original,
                            item.geometry
                        );
                    }
                } else {
                    self.cx.update(|cx| {
                        let snip = cx.global::<AppStore>().snip.clone();
                        let Some(session) = snip.read(cx).active_session() else {
                            return;
                        };
                        let session = session.read(cx);
                        println!("  selection {:?}", session.selection);
                        for item in &session.annotations.items {
                            println!(
                                "  {:?} from_original={} {:?}",
                                item.tool_kind(),
                                item.style.mosaic_from_original,
                                item.geometry
                            );
                        }
                    });
                }
            }
            other => panic!("no command called {other}"),
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, picture, scale, script, out] = &args[..] else {
        eprintln!("play PICTURE SCALE SCRIPT OUT");
        std::process::exit(2);
    };
    let script = std::fs::read_to_string(script).unwrap();
    std::fs::create_dir_all(out).unwrap();
    let out = std::fs::canonicalize(out).unwrap();
    let mut play = Play::new(Path::new(picture), scale.parse().unwrap(), &out);
    for line in script
        .lines()
        .map(|l| l.split('#').next().unwrap().trim())
        .filter(|l| !l.is_empty())
    {
        println!("{line}");
        play.run(line);
    }
    play.settle(4);
    let _ = std::fs::remove_dir_all(&play.home);
}
