//! Headed dual-screen end-to-end verification harness.
//! Exercises the REAL GPUI Application, macOS WindowServer (`CGWindowListCopyWindowInfo`),
//! multi-monitor capture, overlay focus/dismissal, resize handles, live vector/mosaic/blur/text
//! annotations + undo/redo/eraser, color picker (`C` / `Shift`), screenshot history replay (`,`/`.`),
//! cross-display crop, pin transforms (`R`/`1`/`2`/`0`/`Cmd+S`/`Del`), rich HTML pins,
//! debounced pin backup & restore, Preferences window singleton lifecycle, and rapid F1->Esc races
//! across 2 full back-to-back passes.

use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext, AsyncApp};
use pinpaste_core::annotation::{
    AnnotationGeometry, AnnotationId, AnnotationItem, AnnotationLayer, AnnotationStyle,
    AnnotationTool,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::config::{AppConfig, AppPaths, Locale, ThemeMode};
use pinpaste_core::geometry::{LogicalPoint, LogicalRect, Vec2};
use pinpaste_core::history::SnipHistoryStore;
use pinpaste_core::i18n::Strings;
use pinpaste_core::pin::{ImageStorage, PinBackupManifest, PinContent, PinGroupId};
use pinpaste_core::snip::BgraFrame;
use pinpaste_platform::PlatformBundle;
use pinpaste_platform::clipboard::ClipboardPayload;
use pinpaste_render::compositor::OffscreenCompositor;
use pinpaste_ui::actions::{
    CancelSnip, ClosePin, CommitCopy, CommitPin, CommitSave, CopyColor, CopyPin, CopyPinColor,
    DeleteSelectedAnnotation, FlipPinHorizontal, FlipPinVertical, HidePin, HistoryPrev, NudgeDown,
    NudgeRight, NudgeRightFast, OcrPin, PinNudgeDown, PinNudgeRightFast, RedoAnnotation,
    RedoPinAnnotation, ResetPinScale, RotatePinCcw, RotatePinCw, SavePin, SelectFullscreen,
    SelectToolArrow, SelectToolBlur, SelectToolBrush, SelectToolEllipse, SelectToolEraser,
    SelectToolHighlighter, SelectToolLine, SelectToolMosaic, SelectToolRect, SelectToolSelect,
    SelectToolStepNumber, SelectToolText, ToggleColorFormat, TogglePinAnnotate,
    TogglePinColorFormat, TogglePinColorPicker, TogglePinThumbnail, UndoAnnotation,
    UndoPinAnnotation, register_default_keybindings,
};
use pinpaste_ui::gpui_compat;
use pinpaste_ui::state::{AppServices, AppStore, ConfigStore, PinManager, SnipCoordinator};
use pinpaste_ui::toast::{ToastKind, ToastManager, ToastMessage};

fn approx_rect(actual: LogicalRect, expected: LogicalRect, tol: f32) -> bool {
    (actual.x - expected.x).abs() <= tol
        && (actual.y - expected.y).abs() <= tol
        && (actual.width - expected.width).abs() <= tol
        && (actual.height - expected.height).abs() <= tol
}

#[cfg(target_os = "macos")]
fn own_windows() -> Vec<LogicalRect> {
    pinpaste_platform::macos::list_onscreen_windows_for_pid(std::process::id())
}

#[cfg(target_os = "macos")]
fn own_toast_windows() -> Vec<LogicalRect> {
    pinpaste_platform::macos::list_onscreen_windows_with_layer_for_pid(std::process::id())
        .into_iter()
        .filter(|(_, layer)| *layer == pinpaste_platform::macos::NS_TOAST_WINDOW_LEVEL as i32)
        .map(|(rect, _)| rect)
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn own_windows() -> Vec<LogicalRect> {
    Vec::new()
}

#[cfg(not(target_os = "macos"))]
fn own_toast_windows() -> Vec<LogicalRect> {
    Vec::new()
}

async fn sleep_ms(cx: &AsyncApp, ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

async fn wait_for_window_count(
    cx: &AsyncApp,
    expected: usize,
    timeout_ms: u64,
) -> Vec<LogicalRect> {
    let steps = (timeout_ms / 25).max(1);
    for _ in 0..steps {
        let wins = own_windows();
        if wins.len() == expected {
            return wins;
        }
        sleep_ms(cx, 25).await;
    }
    own_windows()
}

// Opt into a private clipboard when testing on an interactive workstation.
#[derive(Default)]
struct TestClipboard(std::sync::Mutex<Option<ClipboardPayload>>);

impl pinpaste_platform::clipboard::ClipboardService for TestClipboard {
    fn read_pinnable_content(&self) -> pinpaste_platform::PlatformResult<Option<ClipboardPayload>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn write_image_png(&self, bytes: &[u8]) -> pinpaste_platform::PlatformResult<()> {
        let frame = pinpaste_render::codec::decode_image_bytes(bytes)
            .map_err(|e| pinpaste_platform::PlatformError::Clipboard(e.to_string()))?;
        *self.0.lock().unwrap() = Some(ClipboardPayload::Image(frame));
        Ok(())
    }
    fn write_text(&self, text: &str) -> pinpaste_platform::PlatformResult<()> {
        *self.0.lock().unwrap() = Some(match Rgba8::parse_str(text) {
            Some(color) => ClipboardPayload::Color {
                color,
                source_text: text.into(),
            },
            None => ClipboardPayload::PlainText(text.into()),
        });
        Ok(())
    }
}

use pinpaste_platform::permission::{
    PermissionKind, PermissionManager, PermissionState, SettingsWindow,
};
use std::sync::atomic::{AtomicBool, Ordering};

struct GuidePermissions {
    screen: AtomicBool,
    accessibility: AtomicBool,
    settings: std::sync::Mutex<SettingsWindow>,
}

impl Default for GuidePermissions {
    fn default() -> Self {
        Self {
            screen: AtomicBool::new(false),
            accessibility: AtomicBool::new(false),
            settings: std::sync::Mutex::new(SettingsWindow::Closed),
        }
    }
}

impl GuidePermissions {
    fn set_settings(&self, state: SettingsWindow) {
        *self.settings.lock().unwrap() = state;
    }
}

impl PermissionManager for GuidePermissions {
    fn check(&self, kind: PermissionKind) -> PermissionState {
        let flag = match kind {
            PermissionKind::ScreenRecording => &self.screen,
            PermissionKind::Accessibility => &self.accessibility,
        };
        if flag.load(Ordering::Relaxed) {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        }
    }
    fn request_or_open_settings(&self, _: PermissionKind) -> pinpaste_platform::PlatformResult<()> {
        Ok(())
    }
    fn settings_window(&self) -> SettingsWindow {
        self.settings.lock().unwrap().clone()
    }
}

fn fake_settings(x: f32, above: Vec<LogicalRect>) -> SettingsWindow {
    SettingsWindow::Visible {
        frame: LogicalRect::new(x, 120., 740., 420.),
        screen: LogicalRect::new(0., 30., 1920., 1000.),
        above,
    }
}

fn near(windows: &[LogicalRect], expected: LogicalRect) -> bool {
    matches!(windows, [w] if (w.x - expected.x).abs() < 1.
        && (w.y - expected.y).abs() < 1.
        && (w.width - expected.width).abs() < 1.
        && (w.height - expected.height).abs() < 1.)
}

/// The guide follows System Settings, hides beneath other apps and returns to
/// the dialog when System Settings closes.
async fn check_docked_guide(
    cx: &mut AsyncApp,
    permissions: &GuidePermissions,
) -> Result<(), String> {
    let docked = |x: f32| fake_settings(x, vec![]).guide_frame(132.).unwrap();
    // The recording prompt opened System Settings instead of the dialog's button.
    permissions.set_settings(fake_settings(200., vec![]));
    sleep_ms(cx, 1300).await;
    if !near(&own_windows(), docked(200.)) {
        return Err(format!("guide did not dock: {:?}", own_windows()));
    }
    permissions.set_settings(fake_settings(600., vec![]));
    sleep_ms(cx, 300).await;
    if !near(&own_windows(), docked(600.)) {
        return Err(format!("guide did not follow: {:?}", own_windows()));
    }
    permissions.set_settings(fake_settings(
        600.,
        vec![LogicalRect::new(0., 0., 1900., 900.)],
    ));
    sleep_ms(cx, 300).await;
    if !own_windows().is_empty() {
        return Err("guide covers another app".into());
    }
    permissions.set_settings(SettingsWindow::Closed);
    sleep_ms(cx, 1800).await;
    let dialog = own_windows();
    if dialog.len() != 1 || near(&dialog, docked(600.)) {
        return Err(format!("dialog did not return: {dialog:?}"));
    }
    Ok(())
}

async fn check_guides(cx: &mut AsyncApp, permissions: &GuidePermissions) -> Result<(), String> {
    let dismissed = |cx: &mut AsyncApp| {
        cx.update(|cx| {
            let config = &cx.global::<AppStore>().config.read(cx).config;
            config.general.accessibility_guide_dismissed
        })
    };
    // An old "Later" must not end a new setup after the first permission.
    cx.update(|cx| {
        let config = cx.global::<AppStore>().config.clone();
        config.update(cx, |store, _| {
            store.config.general.accessibility_guide_dismissed = true;
        });
    });
    cx.update(|cx| {
        AppStore::open_or_focus_permission_dialog(cx);
        AppStore::open_or_focus_permission_dialog(cx);
    });
    sleep_ms(cx, 500).await;
    let previous = cx.update(|cx| {
        let handle = cx.global::<AppStore>().permission_window;
        gpui_compat::close_windows_deferred(handle.into_iter().map(Into::into).collect(), cx);
        AppStore::open_or_focus_permission_dialog(cx);
        handle
    });
    sleep_ms(cx, 1100).await;
    let reopened = cx.update(|cx| cx.global::<AppStore>().permission_window);
    if previous.is_none() || reopened.is_none() || reopened == previous || own_windows().len() != 1
    {
        return Err(format!("dialog is not a singleton: {:?}", own_windows()));
    }
    check_docked_guide(cx, permissions).await?;
    if dismissed(cx) {
        return Err("setup would stop after the recording permission".into());
    }
    let first = cx
        .update(|cx| cx.global::<AppStore>().permission_window)
        .ok_or("missing recording guide")?;
    permissions.screen.store(true, Ordering::Relaxed);
    sleep_ms(cx, 1300).await;
    let next = cx
        .update(|cx| cx.global::<AppStore>().permission_window)
        .ok_or("missing accessibility guide")?;
    if first == next || own_windows().len() != 1 {
        return Err("guide transition failed".into());
    }
    sleep_ms(cx, 16000).await;
    if own_windows().len() != 1 {
        return Err("denied guide closed early".into());
    }
    permissions.set_settings(fake_settings(300., vec![]));
    cx.update(|cx| AppStore::authorize(PermissionKind::Accessibility, cx));
    sleep_ms(cx, 900).await;
    if !near(
        &own_windows(),
        fake_settings(300., vec![]).guide_frame(132.).unwrap(),
    ) {
        return Err(format!(
            "accessibility guide not docked: {:?}",
            own_windows()
        ));
    }
    permissions.accessibility.store(true, Ordering::Relaxed);
    sleep_ms(cx, 1400).await;
    if !own_windows().is_empty()
        || cx.update(|cx| cx.global::<AppStore>().permission_window.is_some())
        || dismissed(cx)
    {
        return Err("grant did not finish onboarding".into());
    }
    Ok(())
}

fn main() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("info,gpui=warn,pinpaste=debug")
        .with_target(false)
        .try_init();

    gpui_compat::run_application(|cx: &mut App| {
        pinpaste_platform::configure_background_agent_policy();
        pinpaste_ui::register_embedded_fonts(cx);
        register_default_keybindings(cx);

        let temp_root = std::env::temp_dir().join(format!("pinpaste_e2e_{}", std::process::id()));
        let temp_save_dir = temp_root.join("saves");
        let temp_config_dir = temp_root.join("config");
        let temp_cache_dir = temp_root.join("cache");
        let temp_history_dir = temp_cache_dir.join("history");
        let temp_backup_file = temp_cache_dir.join("pins_backup.toml");
        let temp_config_file = temp_config_dir.join("config.toml");
        let _ = std::fs::create_dir_all(&temp_save_dir);
        let _ = std::fs::create_dir_all(&temp_config_dir);
        let _ = std::fs::create_dir_all(&temp_history_dir);

        let paths = AppPaths {
            config_dir: temp_config_dir,
            config_file: temp_config_file.clone(),
            cache_dir: temp_cache_dir,
            history_dir: temp_history_dir.clone(),
            pin_backup_file: temp_backup_file.clone(),
        };

        let mut config = AppConfig::default();
        config.output.quick_save_dir = temp_save_dir.clone();

        let mut platform = PlatformBundle::default_native();
        if std::env::var("PINPASTE_E2E_ISOLATED_CLIPBOARD").as_deref() == Ok("1") {
            println!("Using isolated E2E clipboard");
            platform.clipboard = Arc::new(TestClipboard::default());
        }
        let guides = std::env::var("PINPASTE_E2E_GUIDES").as_deref() == Ok("1");
        let permissions = Arc::new(GuidePermissions::default());
        if guides {
            platform.permissions = permissions.clone();
            platform.clipboard = Arc::new(TestClipboard::default());
        } else {
            // The singleton test below should not open the optional onboarding step.
            config.general.accessibility_guide_dismissed = true;
        }
        let platform = Arc::new(platform);
        let saved_clipboard_text = match platform.clipboard.read_pinnable_content() {
            Ok(Some(ClipboardPayload::PlainText(t))) => Some(t),
            _ => None,
        };

        cx.set_global(AppServices {
            platform: Arc::clone(&platform),
            paths,
            tray_guard: None,
            hotkey_guard: None,
            event_tx: None,
        });

        let config_entity = cx.new(|_| ConfigStore::new(config, temp_config_file.clone()));
        let history_store = SnipHistoryStore::load(temp_history_dir, 20);
        let snip_entity = cx.new(|_| SnipCoordinator::with_history(history_store));
        let pins_entity = cx.new(|_| PinManager::default());
        let toast_entity = cx.new(|_| ToastManager::default());
        cx.set_global(AppStore {
            config: config_entity.clone(),
            snip: snip_entity.clone(),
            pins: pins_entity.clone(),
            toast: toast_entity,
            settings_window: None,
            permission_window: None,
        });

        let warm_start = std::time::Instant::now();
        let warmup = pinpaste_ui::prepare_snip_runtime(cx);
        cx.spawn(async move |cx: &mut AsyncApp| {
            warmup.await;
            println!("Startup preparation: {:?}", warm_start.elapsed());
            let result = if guides {
                check_guides(cx, &permissions).await
            } else {
                run_all_passes(
                    cx,
                    &platform,
                    &config_entity,
                    &snip_entity,
                    &pins_entity,
                    &temp_save_dir,
                    &temp_backup_file,
                    &temp_config_file,
                )
                .await
            };

            let _ = std::fs::remove_dir_all(&temp_root);
            if let Some(orig) = saved_clipboard_text {
                let _ = platform.clipboard.write_text(&orig);
            }

            match result {
                Ok(()) => {
                    println!("E2E_ALL_PASSES_SUCCEEDED");
                    cx.update(|cx| cx.quit());
                }
                Err(err) => {
                    eprintln!("E2E_FAILURE: {err}");
                    cx.update(|cx| cx.quit());
                    std::process::exit(1);
                }
            }
        })
        .detach();
    });
}

/// Measure GPUI callback cadence under a repeatable input load, including the release frame.
/// This includes scheduling jitter and is not a hardware mouse-to-photon measurement.
async fn measure_brush_frames(
    cx: &mut AsyncApp,
    snip: &gpui::Entity<SnipCoordinator>,
) -> Result<(), String> {
    use gpui::{
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point, px,
    };
    use std::time::Instant;
    let (session, handle, rect) = cx.update(|cx| {
        let coordinator = snip.read(cx);
        let session = coordinator.active_session().unwrap();
        let rect = session
            .read(cx)
            .displays
            .values()
            .find(|d| d.monitor.is_primary)
            .unwrap()
            .monitor
            .logical_bounds;
        let handle = coordinator
            .overlay_windows()
            .into_iter()
            .find(|h| h.read(cx).is_ok_and(|v| v.is_primary_monitor()))
            .unwrap();
        (session, handle, rect)
    });
    let position = |i: usize| {
        let f = i as f32 / 1601.;
        point(
            px(rect.width * (0.1 + 0.8 * f)),
            px(rect.height * (0.4 + 0.14 * (f * 32.).sin())),
        )
    };
    for tool in [
        AnnotationTool::Brush,
        AnnotationTool::Highlighter,
        AnnotationTool::GaussianBlur,
    ] {
        cx.update(|cx| {
            session.update(cx, |s, cx| {
                s.clear_selection();
                s.select_rect(rect);
                s.set_active_tool(Some(tool));
                cx.notify();
            })
        });
        sleep_ms(cx, 100).await;
        let mut times = Vec::new();
        let mut last = Instant::now();
        for batch in 0..=101 {
            let (tx, rx) = async_channel::bounded(1);
            cx.update_window(handle.into(), |_, w, cx| {
                match batch {
                    0 => {
                        w.dispatch_event(
                            PlatformInput::MouseDown(MouseDownEvent {
                                position: position(0),
                                button: MouseButton::Left,
                                click_count: 1,
                                first_mouse: false,
                                modifiers: Default::default(),
                            }),
                            cx,
                        );
                    }
                    101 => {
                        w.dispatch_event(
                            PlatformInput::MouseUp(MouseUpEvent {
                                position: position(1601),
                                button: MouseButton::Left,
                                click_count: 1,
                                modifiers: Default::default(),
                            }),
                            cx,
                        );
                    }
                    _ => {
                        // A passive hover event must not become a point in the active stroke.
                        w.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position: point(px(50.), px(60.)),
                                pressed_button: None,
                                modifiers: Default::default(),
                            }),
                            cx,
                        );
                        for i in (batch - 1) * 16 + 1..=batch * 16 {
                            w.dispatch_event(
                                PlatformInput::MouseMove(MouseMoveEvent {
                                    position: position(i),
                                    pressed_button: Some(MouseButton::Left),
                                    modifiers: Default::default(),
                                }),
                                cx,
                            );
                        }
                    }
                }
                w.on_next_frame(move |_, _| {
                    let _ = tx.try_send(Instant::now());
                });
            })
            .map_err(|err| err.to_string())?;
            let now = rx.recv().await.map_err(|err| err.to_string())?;
            if batch > 0 {
                times.push(now.duration_since(last).as_secs_f64() * 1000.);
            }
            last = now;
        }
        let release = times.pop().unwrap();
        times.sort_by(f64::total_cmp);
        let samples = cx.update(|cx| {
            let s = session.read(cx);
            match s.annotations.items.last().map(|item| &item.geometry) {
                Some(AnnotationGeometry::Freehand { points, .. }) => {
                    points.iter().map(|p| p.pos).collect::<Vec<_>>()
                }
                Some(
                    AnnotationGeometry::GaussianBlur { strokes, .. }
                    | AnnotationGeometry::Mosaic { strokes, .. },
                ) => strokes.clone(),
                _ => Vec::new(),
            }
        });
        let count = samples.len();
        if rect.width >= 3100.
            && samples.iter().enumerate().any(|(i, p)| {
                let expected = position(i);
                (p.x - f32::from(expected.x)).abs() > 0.01
                    || (p.y - f32::from(expected.y)).abs() > 0.01
            })
        {
            return Err(format!("{tool:?} changed the injected path"));
        }
        println!(
            "FRAME {tool:?} {count} points, 100 intervals: median={:.2}ms p95={:.2}ms max={:.2}ms release={release:.2}ms",
            times[49], times[94], times[99]
        );
        if !(100..=1602).contains(&count) || (rect.width >= 3100. && count != 1602) {
            return Err(format!("{tool:?} unexpected sample count: {count}"));
        }
    }
    cx.update(|cx| {
        session.update(cx, |s, cx| {
            s.clear_selection();
            cx.notify();
        })
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_all_passes(
    cx: &mut AsyncApp,
    platform: &Arc<PlatformBundle>,
    config_store: &gpui::Entity<ConfigStore>,
    snip: &gpui::Entity<SnipCoordinator>,
    pins: &gpui::Entity<PinManager>,
    temp_save_dir: &std::path::Path,
    temp_backup_file: &std::path::Path,
    temp_config_file: &std::path::Path,
) -> Result<(), String> {
    let monitors = platform
        .capturer
        .list_monitors()
        .map_err(|e| format!("list_monitors failed: {e}"))?;
    if monitors.is_empty() {
        return Err("no monitors found".into());
    }
    println!("E2E detected {} monitors: {monitors:?}", monitors.len());
    let expected_overlays = monitors.len();

    for pass in 1..=2 {
        println!("\n========== E2E PASS {pass}/2 ==========");

        // S1: Open snip across all monitors, verify WindowServer frames, CommitCopy from Monitor 1
        println!("[Pass {pass}] S1: Dual-screen Snip -> CommitCopy (Enter) from Monitor 1");
        // WindowServer visibility and the next GPUI foreground turn are distinct.
        let started = std::time::Instant::now();
        let observer = cx.background_executor().spawn(async move {
            loop {
                let wins = own_windows();
                if wins.len() == expected_overlays
                    || started.elapsed() >= std::time::Duration::from_millis(2500)
                {
                    break (wins, started.elapsed());
                }
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
        });
        cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
        let (wins, visible) = observer.await;
        println!(
            "S1: all overlay windows observed after {visible:?}, foreground resumed after {:?}",
            started.elapsed()
        );
        if wins.len() != expected_overlays {
            return Err(format!(
                "S1: expected {expected_overlays} overlays on WindowServer, found {}: {wins:?}",
                wins.len()
            ));
        }
        for mon in &monitors {
            if !wins
                .iter()
                .any(|w| approx_rect(*w, mon.logical_bounds, 2.0))
            {
                return Err(format!(
                    "S1: missing exact overlay for monitor {:?}; WindowServer had {wins:?}",
                    mon.logical_bounds
                ));
            }
        }

        if std::env::var("PINPASTE_E2E_STARTUP_ONLY").as_deref() == Ok("1") {
            cx.update(|cx| SnipCoordinator::cancel_snip(snip.clone(), cx));
            if !wait_for_window_count(cx, 0, 1500).await.is_empty() {
                return Err("S1: overlay leaked after cancellation".into());
            }
            continue;
        }
        if pass == 1 && std::env::var("PINPASTE_E2E_FRAME_TIMINGS").as_deref() == Ok("1") {
            measure_brush_frames(cx, snip).await?;
        }
        let mon0 = &monitors[0];
        let sel0 = LogicalRect::new(
            mon0.logical_bounds.x + 120.0,
            mon0.logical_bounds.y + 140.0,
            240.0,
            160.0,
        );
        let overlay0 = cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("active session");
            sess.update(cx, |s, cx| {
                s.begin_drag(LogicalPoint::new(sel0.x, sel0.y));
                s.update_drag(LogicalPoint::new(sel0.right(), sel0.bottom()));
                s.finish_drag();
                cx.notify();
            });
            snip.read(cx).overlay_windows()[0]
        });
        let _ = cx.update_window(overlay0.into(), |_, window, cx| {
            window.dispatch_action(Box::new(CommitCopy), cx);
        });
        let remaining = wait_for_window_count(cx, 0, 1500).await;
        if !remaining.is_empty() {
            return Err(format!(
                "S1: overlay leaked after CommitCopy from Monitor 1! remaining={remaining:?}"
            ));
        }
        sleep_ms(cx, 250).await;
        match platform.clipboard.read_pinnable_content() {
            Ok(Some(ClipboardPayload::Image(frame))) => {
                let exp_w = (sel0.width * mon0.scale_factor).round() as u32;
                let exp_h = (sel0.height * mon0.scale_factor).round() as u32;
                if (frame.width as i32 - exp_w as i32).abs() > 2
                    || (frame.height as i32 - exp_h as i32).abs() > 2
                {
                    return Err(format!(
                        "S1: clipboard image {}x{} != expected {}x{}",
                        frame.width, frame.height, exp_w, exp_h
                    ));
                }
            }
            other => {
                return Err(format!(
                    "S1: expected clipboard image after CommitCopy, got {other:?}"
                ));
            }
        }

        // S2: Dual-screen Snip -> CommitCopy from Monitor 2 (if present)
        if monitors.len() >= 2 {
            println!("[Pass {pass}] S2: Dual-screen Snip -> CommitCopy (Enter) from Monitor 2");
            cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
            let wins = wait_for_window_count(cx, expected_overlays, 2500).await;
            if wins.len() != expected_overlays {
                return Err(format!(
                    "S2: expected {expected_overlays} overlays, got {}",
                    wins.len()
                ));
            }
            let mon1 = &monitors[1];
            let sel1 = LogicalRect::new(
                mon1.logical_bounds.x + 80.0,
                mon1.logical_bounds.y + 90.0,
                300.0,
                180.0,
            );
            let overlay_last = cx.update(|cx| {
                let sess = snip.read(cx).active_session().expect("active session");
                sess.update(cx, |s, cx| {
                    s.begin_drag(LogicalPoint::new(sel1.x, sel1.y));
                    s.update_drag(LogicalPoint::new(sel1.right(), sel1.bottom()));
                    s.finish_drag();
                    cx.notify();
                });
                let list = snip.read(cx).overlay_windows();
                *list.last().expect("second overlay")
            });
            let _ = cx.update_window(overlay_last.into(), |_, window, cx| {
                window.dispatch_action(Box::new(CommitCopy), cx);
            });
            let remaining = wait_for_window_count(cx, 0, 1500).await;
            if !remaining.is_empty() {
                return Err(format!(
                    "S2: overlay leaked after CommitCopy from Monitor 2! remaining={remaining:?}"
                ));
            }
            sleep_ms(cx, 250).await;
            match platform.clipboard.read_pinnable_content() {
                Ok(Some(ClipboardPayload::Image(frame))) => {
                    let exp_w = (sel1.width * mon1.scale_factor).round() as u32;
                    let exp_h = (sel1.height * mon1.scale_factor).round() as u32;
                    if (frame.width as i32 - exp_w as i32).abs() > 2
                        || (frame.height as i32 - exp_h as i32).abs() > 2
                    {
                        return Err(format!(
                            "S2: Monitor 2 clipboard image {}x{} != expected {}x{}",
                            frame.width, frame.height, exp_w, exp_h
                        ));
                    }
                }
                other => return Err(format!("S2: expected Monitor 2 image, got {other:?}")),
            }
        }

        // S3: CancelSnip (Escape) dispatched from BOTH Monitor 1 and Monitor 2 overlays
        for target_idx in 0..monitors.len() {
            println!(
                "[Pass {pass}] S3.{target_idx}: CancelSnip (Escape) from overlay #{target_idx}"
            );
            cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
            let wins = wait_for_window_count(cx, expected_overlays, 2500).await;
            if wins.len() != expected_overlays {
                return Err(format!(
                    "S3.{target_idx}: failed to open {expected_overlays} overlays"
                ));
            }
            let target_handle = cx.update(|cx| snip.read(cx).overlay_windows()[target_idx]);
            let _ = cx.update_window(target_handle.into(), |_, window, cx| {
                window.dispatch_action(Box::new(CancelSnip), cx);
            });
            let remaining = wait_for_window_count(cx, 0, 1500).await;
            if !remaining.is_empty() {
                return Err(format!(
                    "S3.{target_idx}: overlay leaked after Escape! remaining={remaining:?}"
                ));
            }
        }

        // S4: Hover detection, drag-move selection, WASD nudge, QuickSave PNG on Monitor 2
        println!("[Pass {pass}] S4: Hover, drag-move, WASD nudge & QuickSave PNG");
        cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
        let wins = wait_for_window_count(cx, expected_overlays, 2500).await;
        if wins.len() != expected_overlays {
            return Err("S4: failed to open overlays".into());
        }
        let target_mon = monitors.last().unwrap();
        let save_handle = cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                s.update_hover(LogicalPoint::new(
                    target_mon.logical_bounds.x + 200.0,
                    target_mon.logical_bounds.y + 200.0,
                ));
                s.begin_drag(LogicalPoint::new(
                    target_mon.logical_bounds.x + 100.0,
                    target_mon.logical_bounds.y + 100.0,
                ));
                s.update_drag(LogicalPoint::new(
                    target_mon.logical_bounds.x + 220.0,
                    target_mon.logical_bounds.y + 180.0,
                ));
                s.finish_drag();
                s.begin_drag(LogicalPoint::new(
                    target_mon.logical_bounds.x + 150.0,
                    target_mon.logical_bounds.y + 140.0,
                ));
                s.update_drag(LogicalPoint::new(
                    target_mon.logical_bounds.x + 160.0,
                    target_mon.logical_bounds.y + 155.0,
                ));
                s.finish_drag();
                cx.notify();
            });
            snip.read(cx).overlay_windows()[0]
        });
        let _ = cx.update_window(save_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(NudgeRight), cx);
            window.dispatch_action(Box::new(NudgeDown), cx);
            window.dispatch_action(Box::new(NudgeRightFast), cx);
        });
        let nudged_sel = cx.update(|cx| {
            snip.read(cx)
                .active_session()
                .and_then(|s| s.read(cx).selection)
        });
        let expected_after_move_nudge = LogicalRect::new(
            target_mon.logical_bounds.x + 110.0 + 11.0 / target_mon.scale_factor,
            target_mon.logical_bounds.y + 115.0 + 1.0 / target_mon.scale_factor,
            120.0,
            80.0,
        );
        if nudged_sel.is_none_or(|r| !approx_rect(r, expected_after_move_nudge, 0.01)) {
            return Err(format!(
                "S4: move+nudge mismatch: got {nudged_sel:?}, expected {expected_after_move_nudge:?}"
            ));
        }
        let _ = cx.update_window(save_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(CommitSave), cx);
        });
        let remaining = wait_for_window_count(cx, 0, 1500).await;
        if !remaining.is_empty() {
            return Err(format!(
                "S4: overlays leaked after QuickSave: {remaining:?}"
            ));
        }
        sleep_ms(cx, 250).await;
        let saved_files: Vec<_> = std::fs::read_dir(temp_save_dir)
            .map_err(|e| format!("S4: quick_save_dir missing: {e}"))?
            .filter_map(|e| e.ok())
            .collect();
        if saved_files.is_empty() {
            return Err("S4: no PNG saved to quick_save_dir".into());
        }

        // S4b: Resize handles + ALL 10 Annotation tools (Rect/Ellipse/Arrow/Line/Brush/Highlighter/Mosaic/Blur/Text/Eraser) + Undo/Redo + HiDPI Export
        println!(
            "[Pass {pass}] S4b: Resize handle + 10 Annotation tools + Undo/Redo/Eraser + Composite Copy"
        );
        cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
        let wins = wait_for_window_count(cx, expected_overlays, 2500).await;
        if wins.len() != expected_overlays {
            return Err("S4b: failed to open overlays".into());
        }
        let bx = mon0.logical_bounds.x + 100.0;
        let by = mon0.logical_bounds.y + 100.0;
        let annot_overlay = cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                // Draw initial 300x200 selection
                s.begin_drag(LogicalPoint::new(bx, by));
                s.update_drag(LogicalPoint::new(bx + 300.0, by + 200.0));
                s.finish_drag();
                // Grab SouthEast corner resize handle at (bx+300, by+200) and drag to (bx+420, by+280)
                s.begin_drag(LogicalPoint::new(bx + 300.0, by + 200.0));
                s.update_drag(LogicalPoint::new(bx + 420.0, by + 280.0));
                s.finish_drag();
                cx.notify();
            });
            snip.read(cx).overlay_windows()[0]
        });
        let resized = cx.update(|cx| {
            snip.read(cx)
                .active_session()
                .and_then(|s| s.read(cx).selection)
        });
        let expected_resized = LogicalRect::new(bx, by, 420.0, 280.0);
        if resized.is_none_or(|r| !approx_rect(r, expected_resized, 1.5)) {
            return Err(format!(
                "S4b: SE resize handle failed: got {resized:?}, expected {expected_resized:?}"
            ));
        }

        // Helper macro-like closure to select each tool via real GPUI Action and drag inside selection
        let stroke_drag = |cx: &mut AsyncApp, x0: f32, y0: f32, x1: f32, y1: f32| {
            cx.update(|cx| {
                let sess = snip.read(cx).active_session().expect("session");
                sess.update(cx, |s, cx| {
                    s.begin_drag(LogicalPoint::new(bx + x0, by + y0));
                    s.update_drag(LogicalPoint::new(
                        bx + (x0 + x1) * 0.5,
                        by + (y0 + y1) * 0.5,
                    ));
                    s.update_drag(LogicalPoint::new(bx + x1, by + y1));
                    s.finish_drag();
                    cx.notify();
                });
            });
        };

        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolRect), cx);
        });
        stroke_drag(cx, 15.0, 15.0, 95.0, 75.0);

        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolEllipse), cx);
        });
        stroke_drag(cx, 110.0, 15.0, 190.0, 75.0);

        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolArrow), cx);
        });
        stroke_drag(cx, 200.0, 20.0, 290.0, 75.0);

        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolLine), cx);
        });
        // Multi-vertex Polyline: 4 short clicks, UndoAnnotation (`Cmd+Z`) pops vertex #4 without
        // undoing Arrow #3, then CommitCopy (`Enter`) finishes the polyline WITHOUT exiting Snip!
        cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                s.begin_drag(LogicalPoint::new(bx + 305.0, by + 20.0));
                s.finish_drag();
                s.update_hover(LogicalPoint::new(bx + 350.0, by + 45.0));
                s.begin_drag(LogicalPoint::new(bx + 350.0, by + 45.0));
                s.finish_drag();
                s.update_hover(LogicalPoint::new(bx + 395.0, by + 75.0));
                s.begin_drag(LogicalPoint::new(bx + 395.0, by + 75.0));
                s.finish_drag();
                // Add an extra 4th vertex that we immediately undo via UndoAnnotation (`Cmd+Z`)
                s.update_hover(LogicalPoint::new(bx + 410.0, by + 30.0));
                s.begin_drag(LogicalPoint::new(bx + 410.0, by + 30.0));
                s.finish_drag();
                cx.notify();
            });
        });
        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(UndoAnnotation), cx);
            w.dispatch_action(Box::new(CommitCopy), cx);
        });
        let (still_active_after_poly_enter, committed_after_poly) = cx.update(|cx| {
            let s = snip
                .read(cx)
                .active_session()
                .expect("snip must stay open on Polyline Enter");
            let g = s.read(cx);
            (!g.polyline_building, g.annotations.items.len())
        });
        if !still_active_after_poly_enter || committed_after_poly != 4 {
            return Err(format!(
                "S4b: Polyline Undo+Enter failed: finished={still_active_after_poly_enter}, items={committed_after_poly}"
            ));
        }

        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolBrush), cx);
        });
        stroke_drag(cx, 20.0, 100.0, 100.0, 150.0);

        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolHighlighter), cx);
        });
        stroke_drag(cx, 120.0, 100.0, 210.0, 140.0);

        // StepNumber tool: drop auto-incrementing ① and ② badges!
        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolStepNumber), cx);
        });
        cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                s.begin_drag(LogicalPoint::new(bx + 200.0, by + 220.0));
                s.finish_drag();
                s.begin_drag(LogicalPoint::new(bx + 250.0, by + 220.0));
                s.finish_drag();
                cx.notify();
            });
        });

        // Select tool: pick StepNumber ②, drag-move (+12, +8), restyle color, delete via action, then Undo!
        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolSelect), cx);
        });
        cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                s.begin_drag(LogicalPoint::new(bx + 250.0, by + 220.0));
                s.update_drag(LogicalPoint::new(bx + 262.0, by + 228.0));
                s.finish_drag();
                s.restyle_selected_annotation(|st| st.color = Rgba8::rgb(34, 197, 94));
                cx.notify();
            });
        });
        sleep_ms(cx, 40).await;
        let selected_ok = cx.update(|cx| {
            snip.read(cx)
                .active_session()
                .is_some_and(|s| s.read(cx).annotations.selected_id.is_some())
        });
        if !selected_ok {
            return Err("S4b: Select tool failed to select StepNumber ②".into());
        }
        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(DeleteSelectedAnnotation), cx);
            w.dispatch_action(Box::new(UndoAnnotation), cx);
        });

        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolMosaic), cx);
        });
        stroke_drag(cx, 225.0, 100.0, 305.0, 155.0);

        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolBlur), cx);
        });
        stroke_drag(cx, 320.0, 100.0, 395.0, 155.0);

        // Text annotation draft (multiline + bold + opacity) + live IME preedit paint + commit
        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolText), cx);
        });
        cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                s.current_style.opacity = 0.85;
                s.text_bold = true;
                s.begin_drag(LogicalPoint::new(bx + 24.0, by + 185.0));
                if let Some(ref mut td) = s.text_draft {
                    td.set_content("PinPaste 标注测试\n第二行 ".to_string());
                    td.marked_text = Some("123".to_string());
                }
                cx.notify();
            });
        });
        // Allow GPUI to paint a frame with EntityInputHandler + IME preedit active!
        sleep_ms(cx, 50).await;
        cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                s.commit_text_draft();
                cx.notify();
            });
        });

        // Allow GPUI to paint a live frame with ALL 11 annotation items visible on screen!
        sleep_ms(cx, 80).await;

        let count_before_undo = cx.update(|cx| {
            snip.read(cx)
                .active_session()
                .map(|s| s.read(cx).annotations.items.len())
                .unwrap_or(0)
        });
        if count_before_undo != 11 {
            return Err(format!(
                "S4b: expected 11 committed annotations, got {count_before_undo}"
            ));
        }

        // Undo -> Redo check
        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(UndoAnnotation), cx);
        });
        let after_undo = cx.update(|cx| {
            snip.read(cx)
                .active_session()
                .map(|s| s.read(cx).annotations.items.len())
                .unwrap_or(0)
        });
        if after_undo != 10 {
            return Err(format!(
                "S4b: expected 10 items after Undo, got {after_undo}"
            ));
        }
        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(RedoAnnotation), cx);
        });
        let after_redo = cx.update(|cx| {
            snip.read(cx)
                .active_session()
                .map(|s| s.read(cx).annotations.items.len())
                .unwrap_or(0)
        });
        if after_redo != 11 {
            return Err(format!(
                "S4b: expected 11 items after Redo, got {after_redo}"
            ));
        }

        // Eraser over the Rect edge at (bx+15, by+15), then Undo to restore it
        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectToolEraser), cx);
        });
        cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                s.begin_drag(LogicalPoint::new(bx + 15.0, by + 15.0));
                s.finish_drag();
                cx.notify();
            });
        });
        let after_erase = cx.update(|cx| {
            snip.read(cx)
                .active_session()
                .map(|s| s.read(cx).annotations.items.len())
                .unwrap_or(0)
        });
        if after_erase != 10 {
            return Err(format!(
                "S4b: expected 10 items after Eraser hit, got {after_erase}"
            ));
        }
        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(UndoAnnotation), cx);
        });

        // A shortcut can arrive between the last pointer sample and mouse-up.
        // This opaque stroke must survive the actual action -> PNG -> clipboard path.
        let ink = Rgba8::rgb(23, 157, 213);
        cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                s.set_active_tool(Some(AnnotationTool::Brush));
                s.current_style.color = ink;
                s.current_style.opacity = 1.;
                s.current_style.stroke_width = 10.;
                let rect = s.selection.unwrap();
                s.begin_drag(LogicalPoint::new(rect.x + 80., rect.y + 250.));
                s.update_drag(LogicalPoint::new(rect.x + 150., rect.y + 250.));
                cx.notify();
            });
        });
        // Commit annotated snip to clipboard (exercises full compositor: vector + mosaic + blur + CJK text!)
        let _ = cx.update_window(annot_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(CommitCopy), cx);
        });
        let remaining = wait_for_window_count(cx, 0, 1500).await;
        if !remaining.is_empty() {
            return Err(format!(
                "S4b: overlay leaked after annotated CommitCopy: {remaining:?}"
            ));
        }
        // Give background compositor (including fontdb system font load on first pass) up to 2.5s
        let mut exported_ok = false;
        let exp_w = (420.0 * mon0.scale_factor).round() as u32;
        let exp_h = (280.0 * mon0.scale_factor).round() as u32;
        for _ in 0..40 {
            sleep_ms(cx, 100).await;
            if let Ok(Some(ClipboardPayload::Image(frame))) =
                platform.clipboard.read_pinnable_content()
                && (frame.width as i32 - exp_w as i32).abs() <= 2
                && (frame.height as i32 - exp_h as i32).abs() <= 2
            {
                if frame.pixel_at(
                    (110. * mon0.scale_factor) as u32,
                    (250. * mon0.scale_factor) as u32,
                ) != Some(ink)
                {
                    return Err("S4b: missing active stroke in exported PNG".into());
                }
                exported_ok = true;
                break;
            }
        }
        if !exported_ok {
            return Err(format!(
                "S4b: annotated composite image {exp_w}x{exp_h} not found on clipboard"
            ));
        }

        // S4c: Magnifier + Color Picker (`Shift` toggle format + `C` copy color)
        println!("[Pass {pass}] S4c: Color Picker (Shift format toggle + C copy color)");
        cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
        let wins = wait_for_window_count(cx, expected_overlays, 2500).await;
        if wins.len() != expected_overlays {
            return Err("S4c: failed to open overlays".into());
        }
        let color_overlay = cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                s.update_hover(LogicalPoint::new(
                    mon0.logical_bounds.x + 250.0,
                    mon0.logical_bounds.y + 250.0,
                ));
                cx.notify();
            });
            snip.read(cx).overlay_windows()[0]
        });
        let _ = cx.update_window(color_overlay.into(), |_, w, cx| {
            // Default is Hex -> ToggleColorFormat switches to Rgb -> CopyColor copies `rgb(...)` & closes!
            w.dispatch_action(Box::new(ToggleColorFormat), cx);
            w.dispatch_action(Box::new(CopyColor), cx);
        });
        let remaining = wait_for_window_count(cx, 0, 1500).await;
        if !remaining.is_empty() {
            return Err(format!(
                "S4c: overlay leaked after CopyColor: {remaining:?}"
            ));
        }
        sleep_ms(cx, 100).await;
        match platform.clipboard.read_pinnable_content() {
            Ok(Some(ClipboardPayload::Color { source_text, .. }))
                if source_text.starts_with("rgb(") => {}
            other => {
                return Err(format!(
                    "S4c: expected rgb(...) color payload after Shift+C, got {other:?}"
                ));
            }
        }

        // S4d: Screenshot History Replay (`,` HistoryPrev restores S4b selection and all annotations)
        println!("[Pass {pass}] S4d: Screenshot History Replay (HistoryPrev `,`)");
        let hist_count = cx.update(|cx| snip.read(cx).history_len());
        if hist_count == 0 {
            return Err("S4d: expected non-empty history after S4b commit".into());
        }
        cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
        let wins = wait_for_window_count(cx, expected_overlays, 2500).await;
        if wins.len() != expected_overlays {
            return Err("S4d: failed to open overlays".into());
        }
        let hist_overlay = cx.update(|cx| snip.read(cx).overlay_windows()[0]);
        let _ = cx.update_window(hist_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(HistoryPrev), cx);
        });
        let (replayed_sel, replayed_annots, remembered_bold) = cx.update(|cx| {
            let s = snip.read(cx).active_session().expect("session");
            let g = s.read(cx);
            (g.selection, g.annotations.items.len(), g.text_bold)
        });
        if replayed_sel.is_none_or(|r| !approx_rect(r, expected_resized, 1.5))
            || replayed_annots != 12
            || !remembered_bold
        {
            return Err(format!(
                "S4d: history replay / remembered style mismatch: sel={replayed_sel:?}, annots={replayed_annots}, bold={remembered_bold}"
            ));
        }
        // Also test Cmd/Ctrl+A SelectFullscreen on the active overlay!
        let _ = cx.update_window(hist_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(SelectFullscreen), cx);
        });
        let full_sel = cx.update(|cx| {
            snip.read(cx)
                .active_session()
                .and_then(|s| s.read(cx).selection)
        });
        if full_sel.is_none_or(|r| r.width < 1000.0 || r.height < 600.0) {
            return Err(format!("S4d: SelectFullscreen failed: {full_sel:?}"));
        }
        let _ = cx.update_window(hist_overlay.into(), |_, w, cx| {
            w.dispatch_action(Box::new(CancelSnip), cx);
        });
        let remaining = wait_for_window_count(cx, 0, 1500).await;
        if !remaining.is_empty() {
            return Err(format!(
                "S4d: overlay leaked after HistoryPrev cancel: {remaining:?}"
            ));
        }

        // S5 & S6: Cross-screen selection -> CommitPin -> Rotate -> Flip -> SavePin -> ResetPinScale -> Copy -> Hide -> Shift+F3 Restore & Hide
        println!(
            "[Pass {pass}] S5+S6: Cross-screen Snip -> CommitPin -> Rotate/Flip/SavePin/ResetScale/Copy/Hide/ToggleAll"
        );
        cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
        let wins = wait_for_window_count(cx, expected_overlays, 2500).await;
        if wins.len() != expected_overlays {
            return Err("S5: failed to open overlays".into());
        }
        let cross_sel = if monitors.len() >= 2 {
            let seam_y = monitors[1].logical_bounds.y;
            LogicalRect::new(
                monitors[1].logical_bounds.x + 100.0,
                seam_y - 100.0,
                400.0,
                200.0,
            )
        } else {
            LogicalRect::new(150.0, 150.0, 400.0, 200.0)
        };
        let pin_trigger_overlay = cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                s.begin_drag(LogicalPoint::new(cross_sel.x, cross_sel.y));
                s.update_drag(LogicalPoint::new(cross_sel.right(), cross_sel.bottom()));
                s.finish_drag();
                cx.notify();
            });
            snip.read(cx).overlay_windows()[0]
        });
        let _ = cx.update_window(pin_trigger_overlay.into(), |_, window, cx| {
            window.dispatch_action(Box::new(CommitPin), cx);
        });
        sleep_ms(cx, 350).await;
        let pin_wins = wait_for_window_count(cx, 1, 2000).await;
        if pin_wins.len() != 1 || !approx_rect(pin_wins[0], cross_sel, 3.0) {
            return Err(format!(
                "S5: expected 1 pin window at {cross_sel:?}, WindowServer has {pin_wins:?}"
            ));
        }

        // Rotate 90 degrees clockwise -> 400x200 becomes 200x400 + Flip + Copy + SavePin + ResetPinScale
        let pin_handle = cx.update(|cx| pins.read(cx).open_handles()[0].1);
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(RotatePinCw), cx);
            window.dispatch_action(Box::new(FlipPinHorizontal), cx);
            window.dispatch_action(Box::new(FlipPinVertical), cx);
            window.dispatch_action(Box::new(CopyPin), cx);
            window.dispatch_action(Box::new(SavePin), cx);
        });
        sleep_ms(cx, 300).await;
        let rotated_wins = own_windows();
        if rotated_wins.len() != 1
            || (rotated_wins[0].width - 200.0).abs() > 3.0
            || (rotated_wins[0].height - 400.0).abs() > 3.0
        {
            return Err(format!(
                "S6: rotated pin expected ~200x400 on WindowServer, got {rotated_wins:?}"
            ));
        }
        match platform.clipboard.read_pinnable_content() {
            Ok(Some(ClipboardPayload::Image(frame))) => {
                if frame.width != 200 || frame.height != 400 {
                    return Err(format!(
                        "S6: copied rotated pin image {}x{} != 200x400",
                        frame.width, frame.height
                    ));
                }
            }
            other => return Err(format!("S6: expected copied pin image, got {other:?}")),
        }
        let pin_saved = std::fs::read_dir(temp_save_dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .any(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.starts_with("Pin_PinPaste_") && name.ends_with(".png")
            });
        if !pin_saved {
            return Err("S6: SavePin (Cmd+S) did not write Pin_PinPaste_*.png".into());
        }

        // Exercise Pin Color Picker (TogglePinColorPicker + Shift format + C copy color + Esc `HidePin` exits picker WITHOUT hiding pin!)
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(TogglePinColorPicker), cx);
            window.dispatch_action(Box::new(TogglePinColorFormat), cx);
            window.dispatch_action(Box::new(CopyPinColor), cx);
            window.dispatch_action(Box::new(HidePin), cx);
        });
        sleep_ms(cx, 120).await;
        if cx.update(|cx| pins.read(cx).open_window_count()) != 1 {
            return Err(
                "S6: Esc (`HidePin`) hid the entire Pin instead of exiting Color Picker!".into(),
            );
        }
        match platform.clipboard.read_pinnable_content() {
            Ok(Some(ClipboardPayload::Color { source_text, .. }))
                if source_text.starts_with("rgb(") => {}
            other => {
                return Err(format!(
                    "S6: expected rgb(...) from Pin Color Picker, got {other:?}"
                ));
            }
        }

        // Exercise Pin Thumbnail Mode (`T` -> collapses to 84x84, `T` again -> restores 200x400!)
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(TogglePinThumbnail), cx);
        });
        sleep_ms(cx, 180).await;
        let thumb_wins = own_windows();
        if thumb_wins.len() != 1
            || (thumb_wins[0].width - 84.0).abs() > 3.0
            || (thumb_wins[0].height - 84.0).abs() > 3.0
        {
            return Err(format!(
                "S6: Thumbnail mode expected 84x84 on WindowServer, got {thumb_wins:?}"
            ));
        }
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(TogglePinThumbnail), cx);
        });
        sleep_ms(cx, 180).await;
        let unthumb_wins = own_windows();
        if unthumb_wins.len() != 1
            || (unthumb_wins[0].width - 200.0).abs() > 3.0
            || (unthumb_wins[0].height - 400.0).abs() > 3.0
        {
            return Err(format!(
                "S6: Exit thumbnail expected 200x400 on WindowServer, got {unthumb_wins:?}"
            ));
        }

        // Exercise Pin Nudge (+10px right, +1px down) & CCW Rotate (200x400 -> 400x200) -> CW Rotate back
        let before_nudge = unthumb_wins[0];
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(PinNudgeRightFast), cx);
            window.dispatch_action(Box::new(PinNudgeDown), cx);
        });
        sleep_ms(cx, 180).await;
        let after_nudge = own_windows();
        if after_nudge.len() != 1
            || (after_nudge[0].x - (before_nudge.x + 10.0)).abs() > 3.0
            || (after_nudge[0].y - (before_nudge.y + 1.0)).abs() > 3.0
        {
            return Err(format!(
                "S6: Pin arrow nudge (+10,+1) mismatch: before={before_nudge:?}, after={after_nudge:?}"
            ));
        }
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(RotatePinCcw), cx);
        });
        sleep_ms(cx, 180).await;
        let ccw_wins = own_windows();
        if ccw_wins.len() != 1
            || (ccw_wins[0].width - 400.0).abs() > 3.0
            || (ccw_wins[0].height - 200.0).abs() > 3.0
        {
            return Err(format!(
                "S6: RotatePinCcw expected 400x200 on WindowServer, got {ccw_wins:?}"
            ));
        }
        // ResetPinScale (`0`) keeps 400x200 cleanly without error
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(ResetPinScale), cx);
        });
        sleep_ms(cx, 150).await;

        // Exercise Pin Re-Annotation Mode (`Space` TogglePinAnnotate -> draw filled red Rect & StepNumber ① -> Undo/Redo -> Exit Space -> CopyPin verifies composited pixels!)
        println!(
            "[Pass {pass}] S6b: Pin Re-Annotation Mode (Space + Undo/Redo + Composited CopyPin)"
        );
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(TogglePinAnnotate), cx);
        });
        let (is_annot_on, pin_ent) = cx
            .update_window(pin_handle.into(), |view, _, cx| {
                let v = view.downcast::<pinpaste_ui::pin::PinWindowView>().unwrap();
                let g = v.read(cx);
                (g.is_annotating(), g.pin_entity())
            })
            .map_err(|e| format!("S6b read pin view: {e}"))?;
        if !is_annot_on {
            return Err("S6b: TogglePinAnnotate (Space) failed to enter annotation mode".into());
        }
        // Release outside the window with no intervening move. This must finish
        // the arrow at the release coordinate and leave no active draft.
        sleep_ms(cx, 80).await;
        cx.update_window(pin_handle.into(), |_, window, cx| {
            use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point, px};
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position: point(px(100.), px(100.)),
                    button: MouseButton::Left,
                    click_count: 1,
                    first_mouse: false,
                    modifiers: Default::default(),
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position: point(px(-20.), px(105.)),
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: Default::default(),
                }),
                cx,
            );
        })
        .map_err(|err| err.to_string())?;
        let release_ok = cx.update(|cx| {
            let layer = &pin_ent.read(cx).annotations;
            layer.draft.is_none() && matches!(layer.items.last().map(|item|&item.geometry),Some(AnnotationGeometry::Arrow {end,..}) if end.x < 0.)
        });
        if !release_ok {
            return Err("S6b: missing arrow endpoint on outside release".into());
        }
        cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(UndoPinAnnotation), cx)
        })
        .map_err(|err| err.to_string())?;
        cx.update(|cx| {
            pin_ent.update(cx, |p, cx| {
                p.annotations.push_item(AnnotationItem {
                    id: AnnotationId(0),
                    style: AnnotationStyle {
                        color: Rgba8::rgb(239, 68, 68),
                        filled: true,
                        ..Default::default()
                    },
                    geometry: AnnotationGeometry::Rect {
                        min: Vec2::new(40.0, 40.0),
                        max: Vec2::new(160.0, 120.0),
                        corner_radius: 0.0,
                    },
                    z_index: 0,
                    rotation_rad: 0.0,
                });
                p.annotations.push_item(AnnotationItem {
                    id: AnnotationId(0),
                    style: AnnotationStyle {
                        color: Rgba8::rgb(34, 197, 94),
                        ..Default::default()
                    },
                    geometry: AnnotationGeometry::StepNumber {
                        center: Vec2::new(220.0, 80.0),
                        number: 1,
                        radius: 16.0,
                    },
                    z_index: 0,
                    rotation_rad: 0.0,
                });
                cx.notify();
            });
        });
        sleep_ms(cx, 80).await;
        // Undo & Redo directly via GPUI actions on the floating pin!
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(UndoPinAnnotation), cx);
        });
        let count_after_pin_undo = cx.update(|cx| pin_ent.read(cx).annotations.items.len());
        if count_after_pin_undo != 1 {
            return Err(format!(
                "S6b: expected 1 pin annotation after UndoPinAnnotation, got {count_after_pin_undo}"
            ));
        }
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(RedoPinAnnotation), cx);
        });
        let count_after_pin_redo = cx.update(|cx| pin_ent.read(cx).annotations.items.len());
        if count_after_pin_redo != 2 {
            return Err(format!(
                "S6b: expected 2 pin annotations after RedoPinAnnotation, got {count_after_pin_redo}"
            ));
        }
        // Exit Pin annotation mode (`Space`) and CopyPin -> verify red rect is composited onto exported image!
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(TogglePinAnnotate), cx);
            window.dispatch_action(Box::new(CopyPin), cx);
        });
        sleep_ms(cx, 350).await;
        match platform.clipboard.read_pinnable_content() {
            Ok(Some(ClipboardPayload::Image(frame))) => {
                let sample = frame
                    .pixel_at(80.min(frame.width - 1), 80.min(frame.height - 1))
                    .ok_or("S6b: missing pixel in copied annotated pin")?;
                if sample.r < 200 || sample.g > 100 || sample.b > 100 {
                    return Err(format!(
                        "S6b: CopyPin did not composite red pin annotation at (80,80); pixel={sample:?}"
                    ));
                }
            }
            other => {
                return Err(format!(
                    "S6b: expected composited pin image on clipboard, got {other:?}"
                ));
            }
        }

        // Exercise Pin Group management: move pin to Group 1 (Work) -> hides from Group 0 -> switch to Group 1 -> reappears!
        let moved_pin_id = cx.update(|cx| pins.read(cx).open_handles()[0].0);
        cx.update(|cx| PinManager::set_pin_group(pins.clone(), moved_pin_id, PinGroupId(1), cx));
        let after_move_group = wait_for_window_count(cx, 0, 1500).await;
        if !after_move_group.is_empty() {
            return Err(format!(
                "S6: moving pin to inactive Group 1 should hide it, got {after_move_group:?}"
            ));
        }
        cx.update(|cx| PinManager::switch_active_group(pins.clone(), PinGroupId(1), cx));
        let in_group1 = wait_for_window_count(cx, 1, 1500).await;
        if in_group1.len() != 1 {
            return Err(format!(
                "S6: switching to Group 1 should reveal moved pin, got {in_group1:?}"
            ));
        }
        // Move pin back to Group 0 and switch active group back to Group 0 for clean subsequent tests.
        cx.update(|cx| PinManager::set_pin_group(pins.clone(), moved_pin_id, PinGroupId(0), cx));
        let _ = wait_for_window_count(cx, 0, 1500).await;
        cx.update(|cx| PinManager::switch_active_group(pins.clone(), PinGroupId(0), cx));
        let back_in_group0 = wait_for_window_count(cx, 1, 1500).await;
        if back_in_group0.len() != 1 {
            return Err(format!(
                "S6: switching back to Group 0 failed: {back_in_group0:?}"
            ));
        }
        let pin_handle = cx.update(|cx| pins.read(cx).open_handles()[0].1);

        // HidePin (Esc) -> 0 windows on WindowServer
        let _ = cx.update_window(pin_handle.into(), |_, window, cx| {
            window.dispatch_action(Box::new(HidePin), cx);
        });
        let after_hide = wait_for_window_count(cx, 0, 1500).await;
        if !after_hide.is_empty() {
            return Err(format!(
                "S6: pin remained open after HidePin: {after_hide:?}"
            ));
        }

        // ToggleAllPins (Shift+F3) -> restores hidden pin(s)!
        let expected_restored = cx.update(|cx| pins.read(cx).total_pin_count());
        cx.update(|cx| PinManager::toggle_all_visibility(pins.clone(), cx));
        let restored = wait_for_window_count(cx, expected_restored, 2000).await;
        if restored.len() != expected_restored {
            return Err(format!(
                "S6: Shift+F3 restore expected {expected_restored} pins, got {}",
                restored.len()
            ));
        }

        cx.update(|cx| PinManager::disable_all_click_through(pins.clone(), cx));
        sleep_ms(cx, 100).await;

        // ToggleAllPins again -> hides all back to 0!
        cx.update(|cx| PinManager::toggle_all_visibility(pins.clone(), cx));
        let hidden_again = wait_for_window_count(cx, 0, 1500).await;
        if !hidden_again.is_empty() {
            return Err(format!(
                "S6: Shift+F3 hide failed, remaining: {hidden_again:?}"
            ));
        }
        // Remove the S6 pin so Pass 2 starts with clean pin group counts.
        cx.update(|cx| PinManager::close_pin(pins.clone(), moved_pin_id, cx));

        // S7: F3 PastePin multi-source (Color + PlainText + RichHTML on Monitor 2) + ClosePin + Backup & Restore
        println!(
            "[Pass {pass}] S7: F3 PastePin multi-source + ClosePin (Del) + Backup Manifest & Restore"
        );
        platform
            .clipboard
            .write_text("#FF6B00")
            .map_err(|e| format!("S7 write color: {e}"))?;
        cx.update(|cx| PinManager::paste_from_clipboard(pins.clone(), cx));
        let w1 = wait_for_window_count(cx, 1, 1500).await;
        if w1.len() != 1 {
            return Err(format!("S7: color pin failed to open, windows={w1:?}"));
        }

        // Open unclipped floating right-click context menu on the tiny 220x120 color pin,
        // verify it opens as a full-height popup window on WindowServer, adjust opacity, and dismiss!
        let (color_pin_id, color_handle) = cx.update(|cx| pins.read(cx).open_handles()[0]);
        cx.update(|cx| {
            PinManager::open_context_menu(
                pins.clone(),
                color_pin_id,
                LogicalPoint::new(mon0.logical_bounds.x + 260.0, mon0.logical_bounds.y + 260.0),
                cx,
            );
        });
        let with_menu = wait_for_window_count(cx, 2, 1500).await;
        if with_menu.len() != 2 {
            return Err(format!(
                "S7: unclipped floating pin context menu failed to open, windows={with_menu:?}"
            ));
        }
        let pid = std::process::id();
        let targets = platform
            .inspector
            .list_visible_windows(pid, true)
            .map_err(|err| err.to_string())?;
        let own_targets = targets.iter().filter(|el| matches!(
            el.kind, pinpaste_core::snip::DetectedKind::Window { pid: owner, .. } if owner == pid
        )).collect::<Vec<_>>();
        if own_targets.len() != 1 || own_targets[0].bounds_logical != w1[0] {
            return Err(format!(
                "S7: only the pin should be selectable with menu open: {own_targets:?}, pin={w1:?}"
            ));
        }
        cx.update(|cx| {
            PinManager::adjust_pin_opacity(pins.clone(), color_pin_id, -0.2, cx);
            PinManager::close_context_menu(pins.clone(), cx);
        });
        let after_menu_close = wait_for_window_count(cx, 1, 1500).await;
        if after_menu_close.len() != 1 {
            return Err(format!(
                "S7: floating pin context menu leaked after close: {after_menu_close:?}"
            ));
        }

        // Destroy that color pin permanently using ClosePin (Del) and verify count decrements!
        let count_before_close = cx.update(|cx| pins.read(cx).total_pin_count());
        let _ = cx.update_window(color_handle.into(), |_, w, cx| {
            w.dispatch_action(Box::new(ClosePin), cx);
        });
        let after_close_wins = wait_for_window_count(cx, 0, 1500).await;
        let count_after_close = cx.update(|cx| pins.read(cx).total_pin_count());
        if !after_close_wins.is_empty() || count_after_close + 1 != count_before_close {
            return Err(format!(
                "S7: ClosePin failed: wins={after_close_wins:?}, count {count_before_close} -> {count_after_close}"
            ));
        }

        platform
            .clipboard
            .write_text("PinPaste dual-screen E2E verification text")
            .map_err(|e| format!("S7 write text: {e}"))?;
        cx.update(|cx| PinManager::paste_from_clipboard(pins.clone(), cx));
        let w2 = wait_for_window_count(cx, 1, 1500).await;
        if w2.len() != 1 {
            return Err(format!("S7: text pin failed to open, windows={w2:?}"));
        }

        if monitors.len() >= 2 {
            let mon2 = &monitors[1];
            let mon2_rect = LogicalRect::new(
                mon2.logical_bounds.x + 200.0,
                mon2.logical_bounds.y + 180.0,
                320.0,
                180.0,
            );
            cx.update(|cx| {
                let doc = pinpaste_core::rich_text::RichDocument::from_html(
                    "<h2>Monitor 2 HTML Pin</h2><p>Testing <b>rich text</b> & <code>code</code></p><ul><li>Item A</li></ul>",
                );
                PinManager::spawn_pin(
                    pins.clone(),
                    pinpaste_core::pin::PinContent::RichHtml {
                        raw_html: "<h2>Monitor 2 HTML Pin</h2><p>Testing <b>rich text</b></p>"
                            .into(),
                        document: doc,
                    },
                    mon2_rect,
                    Some(mon2),
                    cx,
                );
            });
            let w3 = wait_for_window_count(cx, 2, 1500).await;
            if w3.len() != 2 || !w3.iter().any(|r| approx_rect(*r, mon2_rect, 3.0)) {
                return Err(format!(
                    "S7: Monitor 2 HTML pin expected at {mon2_rect:?}, WindowServer had {w3:?}"
                ));
            }

            let latest_pin = cx.update(|cx| {
                pins.read(cx)
                    .open_handles()
                    .into_iter()
                    .max_by_key(|(id, _)| id.0)
                    .expect("latest pin")
                    .1
            });
            let zoomed_rect = LogicalRect::new(
                mon2.logical_bounds.x + 180.0,
                mon2.logical_bounds.y + 160.0,
                360.0,
                202.0,
            );
            let ext = Arc::clone(&platform.window_ext);
            gpui_compat::apply_native_window_op_async(latest_pin.into(), cx, move |raw| {
                let _ = ext.set_window_frame_global(raw, zoomed_rect);
                let _ = ext.set_window_opacity(raw, 0.75);
                let _ = ext.set_click_through(raw, true);
            });
            sleep_ms(cx, 120).await;
            let after_zoom = own_windows();
            if !after_zoom.iter().any(|r| approx_rect(*r, zoomed_rect, 3.0)) {
                return Err(format!(
                    "S7: Monitor 2 zoomed frame expected {zoomed_rect:?}, got {after_zoom:?}"
                ));
            }
            cx.update(|cx| PinManager::disable_all_click_through(pins.clone(), cx));
            sleep_ms(cx, 80).await;
        }

        // Wait for 500ms debounced PinBackupManifest write & verify manifest contents
        sleep_ms(cx, 700).await;
        let manifest = PinBackupManifest::load_or_default(temp_backup_file);
        if manifest.pins.is_empty() {
            return Err("S7: PinBackupManifest was not written or has 0 pins".into());
        }
        let visible_backed_up = manifest.pins.iter().filter(|p| p.visible).count();
        if visible_backed_up == 0 {
            return Err("S7: PinBackupManifest has 0 visible pins".into());
        }

        // S8: F1 Snip WHILE floating pins are open -> overlays appear on top & close cleanly WITHOUT closing existing pins!
        let existing_pins_before_snip = own_windows().len();
        println!(
            "[Pass {pass}] S8: F1 Snip with {existing_pins_before_snip} existing floating pins -> CancelSnip preserves all pins"
        );
        cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
        let during_snip =
            wait_for_window_count(cx, existing_pins_before_snip + expected_overlays, 2500).await;
        if during_snip.len() != existing_pins_before_snip + expected_overlays {
            return Err(format!(
                "S8: expected {} windows (pins+overlays), got {}",
                existing_pins_before_snip + expected_overlays,
                during_snip.len()
            ));
        }

        if monitors.len() >= 2 {
            let ov0 = cx.update(|cx| snip.read(cx).overlay_windows()[0]);
            let ov1 = cx.update(|cx| snip.read(cx).overlay_windows()[1]);
            let ext0 = Arc::clone(&platform.window_ext);
            gpui_compat::apply_native_window_op_async(ov0.into(), cx, move |raw| {
                let _ = ext0.focus_window(raw);
            });
            sleep_ms(cx, 60).await;
            let ext1 = Arc::clone(&platform.window_ext);
            gpui_compat::apply_native_window_op_async(ov1.into(), cx, move |raw| {
                let _ = ext1.focus_window(raw);
            });
            sleep_ms(cx, 60).await;
        }

        let ov_cancel = cx.update(|cx| snip.read(cx).overlay_windows()[0]);
        let _ = cx.update_window(ov_cancel.into(), |_, window, cx| {
            window.dispatch_action(Box::new(CancelSnip), cx);
        });
        let after_snip_with_pins = wait_for_window_count(cx, existing_pins_before_snip, 1500).await;
        if after_snip_with_pins.len() != existing_pins_before_snip {
            return Err(format!(
                "S8: expected exactly {existing_pins_before_snip} pins preserved after snip cancel, got {}",
                after_snip_with_pins.len()
            ));
        }

        // Destroy all open pins via ClosePin, then verify PinManager::restore_from_backup reopens them!
        let open_ids: Vec<_> = cx.update(|cx| {
            pins.read(cx)
                .open_handles()
                .into_iter()
                .map(|(id, _)| id)
                .collect()
        });
        cx.update(|cx| {
            for id in open_ids {
                PinManager::close_pin(pins.clone(), id, cx);
            }
        });
        let after_destroy_all = wait_for_window_count(cx, 0, 1500).await;
        if !after_destroy_all.is_empty() {
            return Err(format!(
                "S8: failed to destroy open pins: {after_destroy_all:?}"
            ));
        }

        // Re-write the snapshot manifest saved earlier and exercise PinManager::restore_from_backup!
        manifest
            .save_atomic(temp_backup_file)
            .map_err(|e| format!("S8 save manifest for restore: {e}"))?;
        cx.update(|cx| PinManager::restore_from_backup(pins.clone(), cx));
        let restored_from_disk = wait_for_window_count(cx, visible_backed_up, 2500).await;
        if restored_from_disk.len() != visible_backed_up {
            return Err(format!(
                "S8: restore_from_backup expected {visible_backed_up} windows, got {}",
                restored_from_disk.len()
            ));
        }
        // Clean up restored pins so S9 starts from 0 windows
        let restored_ids: Vec<_> = cx.update(|cx| {
            pins.read(cx)
                .open_handles()
                .into_iter()
                .map(|(id, _)| id)
                .collect()
        });
        cx.update(|cx| {
            for id in restored_ids {
                PinManager::close_pin(pins.clone(), id, cx);
            }
        });
        let after_restore_cleanup = wait_for_window_count(cx, 0, 1500).await;
        if !after_restore_cleanup.is_empty() {
            return Err(format!(
                "S8: failed to clean up restored pins: {after_restore_cleanup:?}"
            ));
        }

        // S9: Rapid F1 -> immediate cancel race conditions (5ms, 30ms, 70ms)
        println!(
            "[Pass {pass}] S9: Rapid F1 -> immediate cancel race conditions (5ms, 30ms, 70ms)"
        );
        for delay in [5_u64, 30, 70] {
            cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
            sleep_ms(cx, delay).await;
            cx.update(|cx| SnipCoordinator::cancel_snip(snip.clone(), cx));
            sleep_ms(cx, 350).await;
            let race = own_windows();
            if !race.is_empty() {
                return Err(format!(
                    "S9: leaked windows after {delay}ms cancel race: {race:?}"
                ));
            }
        }

        // S10: Native GPUI Preferences Window singleton lifecycle + atomic config persistence
        println!("[Pass {pass}] S10: Preferences Window singleton open -> focus -> save -> close");
        cx.update(|cx| {
            gpui_compat::reopen(cx);
            gpui_compat::reopen(cx);
        });
        let settings_wins = wait_for_window_count(cx, 1, 2000).await;
        if settings_wins.len() != 1 {
            return Err(format!(
                "S10: expected 1 Settings window, got {settings_wins:?}"
            ));
        }
        #[cfg(target_os = "macos")]
        {
            let handle = cx
                .update(|cx| cx.global::<AppStore>().settings_window)
                .ok_or("S10: missing settings handle")?;
            cx.update_window(handle.into(), |_, window, cx| {
                let display = window.display(cx).ok_or("S10: missing settings display")?;
                let expected = display.visible_bounds().center();
                let actual = window.bounds().center();
                if (actual.x - expected.x).abs() > gpui::px(2.)
                    || (actual.y - expected.y).abs() > gpui::px(2.)
                {
                    return Err(format!(
                        "S10: settings center {actual:?}, expected {expected:?}"
                    ));
                }
                Ok::<_, String>(())
            })
            .map_err(|e| e.to_string())??;
        }
        // Second call must focus existing window without creating a duplicate
        cx.update(AppStore::open_or_focus_settings);
        sleep_ms(cx, 150).await;
        let still_one = own_windows();
        if still_one.len() != 1 {
            return Err(format!(
                "S10: second open_or_focus_settings duplicated window: {still_one:?}"
            ));
        }
        // Verify live extensible i18n switch (EnUs -> JaJp -> ZhCn) + live ThemeMode switch (Light -> Dark -> System) + atomic config persistence roundtrip
        cx.update(|cx| {
            config_store.update(cx, |store, cx| {
                store.config.general.locale = Locale::en_us();
                store.config.general.theme = ThemeMode::Light;
                store.strings = Strings::for_locale(&Locale::en_us());
                store.config.output.jpeg_quality = 88;
                store.save();
                cx.notify();
            });
        });
        sleep_ms(cx, 80).await;
        let en_tab = cx.update(|cx| config_store.read(cx).strings.settings.tab_hotkeys.clone());
        if en_tab != "Hotkeys" {
            return Err(format!("S10: EnUs i18n mismatch: {en_tab}"));
        }
        cx.update(|cx| {
            config_store.update(cx, |store, cx| {
                store.config.general.locale = Locale::ja_jp();
                store.strings = Strings::for_locale(&Locale::ja_jp());
                store.save();
                cx.notify();
            });
        });
        sleep_ms(cx, 60).await;
        let ja_tab = cx.update(|cx| config_store.read(cx).strings.settings.tab_hotkeys.clone());
        if ja_tab != "ショートカット" {
            return Err(format!("S10: JaJp i18n mismatch: {ja_tab}"));
        }
        cx.update(|cx| {
            config_store.update(cx, |store, cx| {
                store.config.general.locale = Locale::zh_cn();
                store.config.general.theme = ThemeMode::Dark;
                store.strings = Strings::for_locale(&Locale::zh_cn());
                store.save();
                cx.notify();
            });
        });
        sleep_ms(cx, 80).await;
        cx.update(|cx| {
            config_store.update(cx, |store, cx| {
                store.config.general.theme = ThemeMode::System;
                store.save();
                cx.notify();
            });
        });
        sleep_ms(cx, 60).await;
        let _ = pinpaste_platform::system_prefers_dark_mode();
        let zh_tab = cx.update(|cx| config_store.read(cx).strings.settings.tab_hotkeys.clone());
        if zh_tab != "热键" {
            return Err(format!("S10: ZhCn i18n mismatch: {zh_tab}"));
        }
        let loaded = AppConfig::load_or_default(temp_config_file)
            .map_err(|e| format!("S10 reload config failed: {e}"))?;
        if loaded.output.jpeg_quality != 88
            || loaded.general.locale != Locale::zh_cn()
            || loaded.general.theme != ThemeMode::System
        {
            return Err(format!(
                "S10: persisted config mismatch: quality={}, locale={:?}, theme={:?}",
                loaded.output.jpeg_quality, loaded.general.locale, loaded.general.theme
            ));
        }
        // A queued close and immediate reopen must not focus the dying handle.
        let previous = cx.update(|cx| {
            let h = cx
                .global::<AppStore>()
                .settings_window
                .expect("settings open");
            gpui_compat::close_windows_deferred(vec![h.into()], cx);
            AppStore::open_or_focus_settings(cx);
            h
        });
        sleep_ms(cx, 350).await;
        if !cx.update(|cx| {
            cx.global::<AppStore>()
                .settings_window
                .is_some_and(|h| h != previous)
        }) || own_windows().len() != 1
        {
            return Err("S10: settings did not reopen after deferred close".into());
        }
        // Close settings window cleanly
        cx.update(|cx| {
            let handle = cx.global::<AppStore>().settings_window;
            if let Some(h) = handle {
                gpui_compat::close_windows_deferred(vec![h.into()], cx);
            }
        });
        let after_settings_close = wait_for_window_count(cx, 0, 1500).await;
        if cx.update(|cx| cx.global::<AppStore>().settings_window.is_some()) {
            return Err("S10: closed settings window still tracked".into());
        }
        if !after_settings_close.is_empty() {
            return Err(format!(
                "S10: Settings window leaked after close: {after_settings_close:?}"
            ));
        }

        // S11: Offline Apple Vision OCR on a Pin window + Permission Onboarding Dialog singleton lifecycle
        println!("[Pass {pass}] S11: Offline Vision OCR (Pin `O`) + Permission Dialog singleton");
        let ocr_base = BgraFrame::from_rgba(440, 140, &vec![255u8; 440 * 140 * 4]);
        let ocr_item = AnnotationItem {
            id: AnnotationId(1),
            style: AnnotationStyle {
                color: Rgba8::rgb(15, 23, 42),
                font_size: 42.0,
                ..Default::default()
            },
            geometry: AnnotationGeometry::Text {
                origin: Vec2::new(28.0, 42.0),
                content: "PinPaste 2026".to_string(),
                max_width: None,
                bold: true,
            },
            z_index: 1,
            rotation_rad: 0.0,
        };
        let ocr_frame = OffscreenCompositor::composite(&ocr_base, &[ocr_item])
            .map_err(|e| format!("S11 composite OCR test image: {e}"))?;
        let ocr_rect = LogicalRect::new(
            mon0.logical_bounds.x + 200.0,
            mon0.logical_bounds.y + 200.0,
            440.0,
            140.0,
        );
        cx.update(|cx| {
            PinManager::spawn_pin(
                pins.clone(),
                PinContent::Image {
                    source: ImageStorage::InMemory(Arc::new(ocr_frame)),
                    width: 440,
                    height: 140,
                    source_scale: 1.0,
                    annotations: AnnotationLayer::default(),
                },
                ocr_rect,
                Some(mon0),
                cx,
            );
        });
        let ocr_wins = wait_for_window_count(cx, 1, 1500).await;
        if ocr_wins.len() != 1 {
            return Err(format!("S11: OCR test pin failed to open: {ocr_wins:?}"));
        }
        let (ocr_pin_id, ocr_pin_handle) = cx.update(|cx| pins.read(cx).open_handles()[0]);
        let _ = platform.clipboard.write_text("__BEFORE_OCR__");
        let _ = cx.update_window(ocr_pin_handle.into(), |_, w, cx| {
            w.dispatch_action(Box::new(OcrPin), cx);
        });
        let mut ocr_text_found: Option<String> = None;
        for _ in 0..200 {
            sleep_ms(cx, 100).await;
            if let Ok(Some(ClipboardPayload::PlainText(text))) =
                platform.clipboard.read_pinnable_content()
                && text != "__BEFORE_OCR__"
            {
                ocr_text_found = Some(text);
                break;
            }
        }
        // Verify OCR triggered a visible Success feedback Toast containing the recognized preview
        // BEFORE closing the pin (closing emits its own destroy feedback toast).
        let mut last_toast = None;
        for _ in 0..20 {
            let msg = cx.update(|cx| {
                cx.global::<AppStore>()
                    .toast
                    .read(cx)
                    .last_message()
                    .cloned()
            });
            if msg.as_ref().is_some_and(|m| {
                m.kind == ToastKind::Success
                    && m.detail.as_deref().is_some_and(|d| d.contains("PinPaste"))
            }) {
                last_toast = msg;
                break;
            }
            sleep_ms(cx, 25).await;
        }
        cx.update(|cx| PinManager::close_pin(pins.clone(), ocr_pin_id, cx));
        let after_ocr_close = wait_for_window_count(cx, 0, 1500).await;
        match ocr_text_found {
            Some(ref text) if text.contains("PinPaste") => {
                println!("[Pass {pass}] S11 Vision OCR recognized: {text:?}");
            }
            other => {
                return Err(format!(
                    "S11: Vision OCR expected text containing 'PinPaste', got {other:?}"
                ));
            }
        }
        if !after_ocr_close.is_empty() {
            return Err(format!("S11: OCR pin leaked: {after_ocr_close:?}"));
        }
        if last_toast.is_none() {
            return Err("S11: expected Success OCR Toast previewing 'PinPaste'".into());
        }
        // Wait for a short toast to appear on WindowServer layer 27 AND auto-dismiss cleanly to 0!
        cx.update(|cx| {
            ToastManager::show(
                ToastMessage {
                    kind: ToastKind::Success,
                    title: "E2E Feedback Check".into(),
                    detail: Some("Auto-dismiss verification".into()),
                    swatch: None,
                    duration_ms: 450,
                },
                cx,
            );
        });
        let mut toast_seen = false;
        for _ in 0..20 {
            sleep_ms(cx, 25).await;
            if own_toast_windows().len() == 1 {
                toast_seen = true;
                break;
            }
        }
        if !toast_seen {
            return Err(
                "S11: feedback Toast window did not appear on macOS WindowServer layer 27".into(),
            );
        }
        let mut toast_dismissed = false;
        for _ in 0..40 {
            sleep_ms(cx, 50).await;
            if own_toast_windows().is_empty() {
                toast_dismissed = true;
                break;
            }
        }
        if !toast_dismissed {
            return Err(format!(
                "S11: feedback Toast window leaked after auto-dismiss: {:?}",
                own_toast_windows()
            ));
        }

        // Permission dialog singleton open -> focus -> close
        cx.update(|cx| {
            AppStore::open_or_focus_permission_dialog(cx);
            AppStore::open_or_focus_permission_dialog(cx);
        });
        let perm_wins = wait_for_window_count(cx, 1, 1500).await;
        if perm_wins.len() != 1 {
            return Err(format!(
                "S11: Permission dialog expected 1 window, got {perm_wins:?}"
            ));
        }
        cx.update(AppStore::open_or_focus_permission_dialog);
        sleep_ms(cx, 120).await;
        if own_windows().len() != 1 {
            return Err("S11: second open_or_focus_permission_dialog duplicated window".into());
        }
        let previous = cx.update(|cx| {
            let h = cx
                .global::<AppStore>()
                .permission_window
                .expect("permission guide open");
            gpui_compat::close_windows_deferred(vec![h.into()], cx);
            AppStore::open_or_focus_permission_dialog(cx);
            h
        });
        sleep_ms(cx, 350).await;
        if !cx.update(|cx| {
            cx.global::<AppStore>()
                .permission_window
                .is_some_and(|h| h != previous)
        }) || own_windows().len() != 1
        {
            return Err("S11: permission guide did not reopen after deferred close".into());
        }
        // This harness already captured the screen. The granted dialog should
        // dismiss itself even when no additional input is delivered.
        let after_perm_close = wait_for_window_count(cx, 0, 2000).await;
        if !after_perm_close.is_empty()
            || cx.update(|cx| cx.global::<AppStore>().permission_window.is_some())
        {
            return Err(format!(
                "S11: granted permission dialog did not auto-close: {after_perm_close:?}"
            ));
        }

        // S12: Per-tool persisted styles + Pro annotations (Outside/Stroke+Fill/Dashed/Rounded/Tapered/Spotlight/Shift)
        println!(
            "[Pass {pass}] S12: Per-tool style persistence to config.toml + Pro annotations + Shift-constrain"
        );
        cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
        let wins_s12 = wait_for_window_count(cx, expected_overlays, 2500).await;
        if wins_s12.len() != expected_overlays {
            return Err(format!(
                "S12: expected {expected_overlays} overlays, got {}",
                wins_s12.len()
            ));
        }
        let ov_s12 = cx.update(|cx| {
            use pinpaste_core::annotation::{
                ArrowStyle, ShapeFillMode, StrokeAlign, StrokeDash, TextBackground,
            };
            let sess = snip.read(cx).active_session().expect("s12 session");
            sess.update(cx, |s, cx| {
                s.begin_drag(LogicalPoint::new(
                    mon0.logical_bounds.x + 100.0,
                    mon0.logical_bounds.y + 100.0,
                ));
                s.update_drag(LogicalPoint::new(
                    mon0.logical_bounds.x + 420.0,
                    mon0.logical_bounds.y + 340.0,
                ));
                s.finish_drag();

                // Configure Rect with independent Blue stroke + Yellow fill, Outside align, Dashed, 10px radius
                s.set_active_tool(Some(AnnotationTool::Rect));
                s.update_active_style(|st| {
                    st.color = Rgba8::rgb(59, 130, 246);
                    st.fill_color = Rgba8::rgb(234, 179, 8);
                    st.stroke_width = 5.0;
                    st.stroke_align = StrokeAlign::Outside;
                    st.stroke_dash = StrokeDash::Dashed;
                    st.set_fill_mode(ShapeFillMode::StrokeAndFill);
                    st.corner_radius = 10.0;
                });
                // Shift-constrained drag draws a perfect 80x80 square
                s.begin_drag(LogicalPoint::new(
                    mon0.logical_bounds.x + 120.0,
                    mon0.logical_bounds.y + 120.0,
                ));
                s.update_drag_ex(
                    LogicalPoint::new(mon0.logical_bounds.x + 200.0, mon0.logical_bounds.y + 150.0),
                    true,
                );
                s.finish_drag();

                // Switch to Brush with independent Green 9px
                s.set_active_tool(Some(AnnotationTool::Brush));
                s.update_active_style(|st| {
                    st.color = Rgba8::rgb(34, 197, 94);
                    st.stroke_width = 9.0;
                });

                // Switch to Arrow (Tapered) + draw
                s.set_active_tool(Some(AnnotationTool::Arrow));
                s.update_active_style(|st| {
                    st.arrow_style = ArrowStyle::Tapered;
                    st.color = Rgba8::rgb(249, 115, 22);
                });
                s.begin_drag(LogicalPoint::new(
                    mon0.logical_bounds.x + 240.0,
                    mon0.logical_bounds.y + 140.0,
                ));
                s.update_drag_ex(
                    LogicalPoint::new(mon0.logical_bounds.x + 360.0, mon0.logical_bounds.y + 152.0),
                    true,
                );
                s.finish_drag();

                // Switch to Text with Filled background + Italic
                s.set_active_tool(Some(AnnotationTool::Text));
                s.update_active_style(|st| {
                    st.text_bg = TextBackground::Filled;
                    st.text_italic = true;
                });

                // Switch to Spotlight + draw highlight cutout
                s.set_active_tool(Some(AnnotationTool::Spotlight));
                s.begin_drag(LogicalPoint::new(
                    mon0.logical_bounds.x + 115.0,
                    mon0.logical_bounds.y + 115.0,
                ));
                s.update_drag_ex(
                    LogicalPoint::new(mon0.logical_bounds.x + 215.0, mon0.logical_bounds.y + 215.0),
                    false,
                );
                s.finish_drag();
                cx.notify();
            });
            SnipCoordinator::persist_tool_styles(&sess, cx);
            snip.read(cx).overlay_windows()[0]
        });
        sleep_ms(cx, 120).await;
        let _ = cx.update_window(ov_s12.into(), |_, w, cx| {
            w.dispatch_action(Box::new(CommitCopy), cx);
        });
        let rem_s12 = wait_for_window_count(cx, 0, 1500).await;
        if !rem_s12.is_empty() {
            return Err(format!("S12: overlay leaked after CommitCopy: {rem_s12:?}"));
        }

        // Verify config.toml persisted independent per-tool styles to disk!
        let reloaded = AppConfig::load_or_default(temp_config_file)
            .map_err(|e| format!("S12: reload config.toml failed: {e}"))?;
        let rect_saved = reloaded.snip.style_for_tool(AnnotationTool::Rect);
        let brush_saved = reloaded.snip.style_for_tool(AnnotationTool::Brush);
        if rect_saved.color != Rgba8::rgb(59, 130, 246)
            || rect_saved.fill_color != Rgba8::rgb(234, 179, 8)
            || (rect_saved.stroke_width - 5.0).abs() > 0.1
            || (rect_saved.corner_radius - 10.0).abs() > 0.1
        {
            return Err(format!(
                "S12: persisted rect style mismatch: {rect_saved:?}"
            ));
        }
        if brush_saved.color != Rgba8::rgb(34, 197, 94)
            || (brush_saved.stroke_width - 9.0).abs() > 0.1
        {
            return Err(format!(
                "S12: persisted brush style mismatch: {brush_saved:?}"
            ));
        }

        // Start a brand-new Snip session and verify Rect & Brush restore their distinct styles!
        cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
        let wins_s12b = wait_for_window_count(cx, expected_overlays, 2500).await;
        if wins_s12b.len() != expected_overlays {
            return Err(format!(
                "S12b: expected {expected_overlays} overlays, got {}",
                wins_s12b.len()
            ));
        }
        let (restored_rect, restored_brush, ov_s12b) = cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("s12b session");
            let pair = sess.update(cx, |s, _| {
                s.set_active_tool(Some(AnnotationTool::Rect));
                let r = s.current_style;
                s.set_active_tool(Some(AnnotationTool::Brush));
                let b = s.current_style;
                (r, b)
            });
            (pair.0, pair.1, snip.read(cx).overlay_windows()[0])
        });
        let _ = cx.update_window(ov_s12b.into(), |_, w, cx| {
            w.dispatch_action(Box::new(CancelSnip), cx);
        });
        let rem_s12b = wait_for_window_count(cx, 0, 1500).await;
        if !rem_s12b.is_empty() {
            return Err(format!(
                "S12b: overlay leaked after CancelSnip: {rem_s12b:?}"
            ));
        }
        if restored_rect.color != Rgba8::rgb(59, 130, 246)
            || restored_brush.color != Rgba8::rgb(34, 197, 94)
        {
            return Err(format!(
                "S12b: session did not restore independent styles: rect={restored_rect:?}, brush={restored_brush:?}"
            ));
        }

        // -----------------------------------------------------------------
        // S13: Multi-group + Hidden Pin backup & `restore_from_backup` round-trip
        // -----------------------------------------------------------------
        println!("[Pass {pass}] S13: Multi-group & hidden Pin backup + restore_from_backup...");
        let (pin_a, pin_b, pin_c) = cx.update(|cx| {
            PinManager::switch_active_group(pins.clone(), PinGroupId(0), cx);
            PinManager::spawn_pin(
                pins.clone(),
                PinContent::ColorSwatch {
                    color: Rgba8::rgb(239, 68, 68),
                    source_text: "#EF4444".into(),
                },
                LogicalRect::new(
                    mon0.logical_bounds.x + 120.0,
                    mon0.logical_bounds.y + 120.0,
                    160.0,
                    100.0,
                ),
                Some(mon0),
                cx,
            );
            PinManager::spawn_pin(
                pins.clone(),
                PinContent::PlainText {
                    text: "Work Group Pin".into(),
                    font_size: 14.0,
                },
                LogicalRect::new(
                    mon0.logical_bounds.x + 300.0,
                    mon0.logical_bounds.y + 120.0,
                    180.0,
                    100.0,
                ),
                Some(mon0),
                cx,
            );
            PinManager::spawn_pin(
                pins.clone(),
                PinContent::PlainText {
                    text: "Hidden Default Pin".into(),
                    font_size: 14.0,
                },
                LogicalRect::new(
                    mon0.logical_bounds.x + 500.0,
                    mon0.logical_bounds.y + 120.0,
                    180.0,
                    100.0,
                ),
                Some(mon0),
                cx,
            );
            let mut ids: Vec<_> = pins
                .read(cx)
                .open_handles()
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            // Even if async open tasks are still completing, wait right after; grab sorted IDs later.
            ids.sort_by_key(|i| i.0);
            (
                ids.first().copied(),
                ids.get(1).copied(),
                ids.get(2).copied(),
            )
        });
        let _ = (pin_a, pin_b, pin_c);
        let wins_s13 = wait_for_window_count(cx, 3, 2000).await;
        if wins_s13.len() != 3 {
            return Err(format!("S13: expected 3 live pins, got {}", wins_s13.len()));
        }
        let sorted_ids: Vec<_> = cx.update(|cx| {
            let mut ids: Vec<_> = pins
                .read(cx)
                .open_handles()
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            ids.sort_by_key(|i| i.0);
            ids
        });
        let (_id_a, id_b, id_c) = (sorted_ids[0], sorted_ids[1], sorted_ids[2]);
        // Move Pin B to Group 1 (Work) -> parked (visible remains true!), and Hide Pin C (visible = false)!
        cx.update(|cx| {
            PinManager::set_pin_group(pins.clone(), id_b, PinGroupId(1), cx);
            PinManager::hide_pin(pins.clone(), id_c, cx);
        });
        let wins_s13_after_park = wait_for_window_count(cx, 1, 1500).await;
        if wins_s13_after_park.len() != 1 {
            return Err(format!(
                "S13: expected 1 live pin in Group 0 after moving B & hiding C, got {}",
                wins_s13_after_park.len()
            ));
        }
        // Wait >550ms for debounced backup to flush to `pins_backup.toml`.
        sleep_ms(cx, 700).await;

        // Close Pin A's live window and reset `pins` in-place to simulate a fresh app restart!
        cx.update(|cx| {
            let old_handles: Vec<_> = pins
                .read(cx)
                .open_handles()
                .into_iter()
                .map(|(_, h)| h.into())
                .collect();
            pinpaste_ui::gpui_compat::close_windows_deferred(old_handles, cx);
            pins.update(cx, |mgr, cx| {
                *mgr = PinManager::default();
                cx.notify();
            });
        });
        let _ = wait_for_window_count(cx, 0, 1500).await;

        // Restore from `pins_backup.toml` -> ALL 3 pins must exist in memory, ONLY Pin A opens in Group 0,
        // and switching to Group 1 MUST open Pin B!
        cx.update(|cx| PinManager::restore_from_backup(pins.clone(), cx));
        let wins_restored_g0 = wait_for_window_count(cx, 1, 2000).await;
        if wins_restored_g0.len() != 1 {
            return Err(format!(
                "S13: expected 1 restored window in Group 0, got {}",
                wins_restored_g0.len()
            ));
        }
        let total_restored = cx.update(|cx| pins.read(cx).total_pin_count());
        if total_restored != 3 {
            return Err(format!(
                "S13: expected all 3 pins (active + inactive group + hidden) restored in memory, got {total_restored}"
            ));
        }
        cx.update(|cx| PinManager::switch_active_group(pins.clone(), PinGroupId(1), cx));
        sleep_ms(cx, 300).await;
        let wins_restored_g1 = wait_for_window_count(cx, 1, 2000).await;
        if wins_restored_g1.len() != 1 {
            return Err(format!(
                "S13: expected Pin B in Group 1 to open upon group switch after restore, got {}",
                wins_restored_g1.len()
            ));
        }
        // Clean up all 3 pins across Group 1 & Group 0 before next pass / exit
        cx.update(|cx| {
            let g1_ids: Vec<_> = pins
                .read(cx)
                .open_handles()
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            for id in g1_ids {
                PinManager::close_pin_with_feedback(pins.clone(), id, false, cx);
            }
            PinManager::switch_active_group(pins.clone(), PinGroupId(0), cx);
        });
        sleep_ms(cx, 250).await;
        // Now Group 0 has Pin A open and Pin C hidden: destroy Pin A, then toggle to reveal Pin C and destroy Pin C!
        cx.update(|cx| {
            let g0_open: Vec<_> = pins
                .read(cx)
                .open_handles()
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            for id in g0_open {
                PinManager::close_pin_with_feedback(pins.clone(), id, false, cx);
            }
            PinManager::toggle_all_visibility(pins.clone(), cx);
        });
        sleep_ms(cx, 250).await;
        cx.update(|cx| {
            let g0_rest: Vec<_> = pins
                .read(cx)
                .open_handles()
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            for id in g0_rest {
                PinManager::close_pin_with_feedback(pins.clone(), id, false, cx);
            }
        });
        let rem_s13 = wait_for_window_count(cx, 0, 1500).await;
        if !rem_s13.is_empty() {
            return Err(format!("S13: leaked windows after cleanup: {rem_s13:?}"));
        }
        if cx.update(|cx| pins.read(cx).total_pin_count()) != 0 {
            return Err("S13: pins not empty after cleanup".into());
        }

        println!("========== E2E PASS {pass}/2 PASSED ==========");
    }

    Ok(())
}
