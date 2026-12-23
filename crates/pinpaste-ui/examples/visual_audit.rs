//! Visual QA audit harness: renders EVERY PinPaste UI screen on the real GPUI GPU pipeline
//! and captures cropped PNG screenshots to `/tmp/pinpaste_visual_audit/` for pixel inspection.
//! On macOS, run `PINPASTE_AUDIT_TOOLBAR=1 cargo run -p pinpaste-ui --example visual_audit`
//! to capture the toolbar rows in target/site-audit. Inspect the crops before copying primary.png,
//! en-US.png and zh-CN.png, which the READMEs show, to packaging/site/toolbar when the toolbar
//! layout changes. The website draws its toolbar in packaging/site/demo.py.
//! `PINPASTE_AUDIT_FRAME=1` instead checks that the mask and the selection frame meet without a gap.

// Screen capture stops early everywhere but on macOS.
#![cfg_attr(not(target_os = "macos"), allow(unreachable_code, unused_variables))]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext, AsyncApp, BorrowAppContext};
use pinpaste_core::annotation::{
    AnnotationGeometry, AnnotationId, AnnotationItem, AnnotationLayer, AnnotationStyle,
    AnnotationTool, ArrowStyle, MosaicEffect, ShapeFillMode, StrokeAlign, StrokeDash,
    TextBackground, TextEffect,
};
use pinpaste_core::color::{ColorFormat, Rgba8};
use pinpaste_core::config::{AppConfig, AppPaths, Locale, OutputImageFormat, ThemeMode};
use pinpaste_core::geometry::{LogicalPoint, LogicalRect, Vec2};
use pinpaste_core::history::SnipHistoryStore;
use pinpaste_core::i18n::Strings;
use pinpaste_core::pin::{ImageStorage, PinContent};
use pinpaste_core::snip::BgraFrame;
use pinpaste_platform::PlatformBundle;
use pinpaste_render::codec::encode_frame;
use pinpaste_render::compositor::OffscreenCompositor;
use pinpaste_ui::actions::{
    CancelSnip, SelectToolArrow, SelectToolBrush, SelectToolEllipse, SelectToolEraser,
    SelectToolLine, SelectToolMosaic, SelectToolRect, SelectToolSpotlight, SelectToolStepNumber,
    SelectToolText, TogglePinAnnotate, register_default_keybindings,
};
use pinpaste_ui::gpui_compat;
use pinpaste_ui::settings::settings_window::SettingsTab;
use pinpaste_ui::snip::SnipOverlayView;
use pinpaste_ui::snip::toolbar::ColorTarget;
use pinpaste_ui::state::{AppServices, AppStore, ConfigStore, PinManager, SnipCoordinator};
use pinpaste_ui::toast::{ToastKind, ToastManager, ToastMessage};

async fn sleep_ms(cx: &AsyncApp, ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

fn capture_region_png(
    platform: &Arc<PlatformBundle>,
    rect: LogicalRect,
    out_path: &PathBuf,
) -> Result<(), String> {
    let monitors = platform
        .capturer
        .list_monitors()
        .map_err(|e| format!("list_monitors: {e}"))?;
    let center = LogicalPoint::new(rect.x + rect.width * 0.5, rect.y + rect.height * 0.5);
    let mon = monitors
        .iter()
        .find(|m| m.logical_bounds.contains(center))
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first())
        .ok_or("no primary monitor")?;
    #[cfg(target_os = "macos")]
    let frame = pinpaste_platform::macos::capture_display_bgra(mon.id.0 as u32)
        .map_err(|e| format!("capture: {e}"))?;
    #[cfg(not(target_os = "macos"))]
    let frame = {
        let _ = mon;
        return Err("visual_audit capture only implemented on macOS".into());
    };
    let captured = pinpaste_core::snip::CapturedDisplay {
        monitor: mon.clone(),
        frame,
        mosaic_cache: None,
        blur_cache: None,
    };
    let (cropped, _) =
        OffscreenCompositor::crop_displays(&[&captured], rect).map_err(|e| format!("crop: {e}"))?;
    let png = encode_frame(&cropped, OutputImageFormat::Png, 95)
        .map_err(|e| format!("encode_frame: {e}"))?;
    std::fs::write(out_path, png).map_err(|e| format!("write {out_path:?}: {e}"))?;
    println!("CAPTURED: {}", out_path.display());
    Ok(())
}

fn main() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("warn,pinpaste=info")
        .with_target(false)
        .try_init();

    gpui_compat::run_application(|cx: &mut App| {
        pinpaste_platform::configure_background_agent_policy();
        pinpaste_ui::register_embedded_fonts(cx);
        register_default_keybindings(cx);

        let out_dir = if std::env::var_os("PINPASTE_AUDIT_TOOLBAR").is_some() {
            PathBuf::from("target/site-audit")
        } else if std::env::var_os("PINPASTE_AUDIT_LOCALES").is_some() {
            PathBuf::from("target/locale-audit")
        } else if std::env::var_os("PINPASTE_AUDIT_FRAME").is_some() {
            PathBuf::from("target/frame-audit")
        } else {
            let path = PathBuf::from("/tmp/pinpaste_visual_audit");
            let _ = std::fs::remove_dir_all(&path);
            path
        };
        std::fs::create_dir_all(&out_dir).expect("create audit dir");

        let temp_root =
            std::env::temp_dir().join(format!("pinpaste_visual_tmp_{}", std::process::id()));
        let paths = AppPaths {
            config_dir: temp_root.join("config"),
            config_file: temp_root.join("config/config.toml"),
            cache_dir: temp_root.join("cache"),
            history_dir: temp_root.join("cache/history"),
            pin_backup_file: temp_root.join("cache/pins_backup.toml"),
        };
        let mut config = AppConfig::default();
        config.general.locale = Locale::zh_cn();
        config.general.theme = ThemeMode::Dark;

        let platform = Arc::new(PlatformBundle::default_native());
        cx.set_global(AppServices {
            platform: Arc::clone(&platform),
            paths,
            tray_guard: None,
            hotkey_guard: None,
            event_tx: None,
        });

        let config_entity =
            cx.new(|_| ConfigStore::new(config, temp_root.join("config/config.toml")));
        let snip_entity = cx.new(|_| {
            SnipCoordinator::with_history(SnipHistoryStore::load(temp_root.join("h"), 10))
        });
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

        cx.spawn(async move |cx: &mut AsyncApp| {
            let res = capture_all(
                cx,
                &platform,
                &config_entity,
                &snip_entity,
                &pins_entity,
                &out_dir,
            )
            .await;
            let _ = std::fs::remove_dir_all(&temp_root);
            if let Err(err) = res {
                eprintln!("VISUAL_AUDIT_ERROR: {err}");
                cx.update(|cx| cx.quit());
                std::process::exit(1);
            }
            println!("VISUAL_AUDIT_DONE");
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}

/// Render the actual annotation controls against a synthetic frame, without capturing the desktop.
#[cfg(target_os = "macos")]
async fn capture_site_toolbar(cx: &mut AsyncApp, out_dir: &std::path::Path) -> Result<(), String> {
    use pinpaste_core::geometry::{DisplayId, MonitorInfo, PhysicalRect};
    use pinpaste_core::snip::{CapturedDisplay, SnipSession};
    let monitor = MonitorInfo {
        id: DisplayId(1),
        name: "Preview".into(),
        is_primary: true,
        logical_bounds: LogicalRect::new(0., 0., 760., 300.),
        physical_bounds: PhysicalRect::new(0, 0, 760, 300),
        scale_factor: 1.,
    };
    let frame = BgraFrame::from_rgba(760, 300, &[25, 49, 70, 255].repeat(760 * 300));
    let mut session = SnipSession::new(
        1,
        vec![CapturedDisplay {
            monitor: monitor.clone(),
            frame: frame.clone(),
            mosaic_cache: None,
            blur_cache: None,
        }],
        vec![],
    );
    session.begin_drag(LogicalPoint::new(80., 20.));
    session.update_drag(LogicalPoint::new(680., 158.));
    session.finish_drag();
    session.set_active_tool(Some(AnnotationTool::Arrow));
    session.begin_drag(LogicalPoint::new(350., 88.));
    session.update_drag(LogicalPoint::new(420., 48.));
    session.finish_drag();
    session.annotations.selected_id = None;
    let mut options = gpui_compat::snip_overlay_window_options(&monitor, false);
    options.display_id = None;
    options.show = true;
    // Keep pointer hover states out of the toolbar on the primary screen.
    if let Some(gpui::WindowBounds::Windowed(bounds)) = &mut options.window_bounds {
        bounds.origin.y = gpui::px(310.);
    }
    let task = cx.update(|cx| {
        let session = cx.new(|_| session);
        cx.open_window(options, move |window, cx| {
            cx.new(|cx| SnipOverlayView::new(monitor, frame, session, window, cx))
        })
    });
    let handle = task.await.map_err(|e| e.to_string())?;
    sleep_ms(cx, 450).await;
    let mut number = None;
    gpui_compat::apply_native_window_op_async(handle.into(), cx, |raw| {
        number = pinpaste_platform::macos::native_window_number(raw).ok();
    });
    let id = number.filter(|n| *n > 0).ok_or("missing toolbar window")?;
    let config = cx.update(|cx| cx.global::<AppStore>().config.clone());
    let path = out_dir.join("toolbar.png");
    for desc in pinpaste_core::i18n::available_locales() {
        cx.update(|cx| {
            config.update(cx, |store, cx| {
                store.config.general.locale = Locale::from_code(desc.code);
                store.strings = Strings::for_locale(&store.config.general.locale);
                cx.notify();
            })
        });
        sleep_ms(cx, 180).await;
        let status = std::process::Command::new("/usr/sbin/screencapture")
            .args(["-x", "-o", "-t", "png", &format!("-l{id}")])
            .arg(&path)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("Could not capture toolbar".into());
        }
        let shot = image::open(&path).map_err(|e| e.to_string())?;
        let scale = shot.width() / 760;
        if scale == 0 || shot.width() != 760 * scale || shot.height() != 300 * scale {
            return Err("Unexpected window size".into());
        }
        // Two separate rows allow the website to retain the transparent gap and shadows.
        let save_row = |name: &str, x: u32, y: u32, w: u32, h: u32| {
            shot.crop_imm(x * scale, y * scale, w * scale, h * scale)
                .save(out_dir.join(format!("{name}.png")))
                .map_err(|e| e.to_string())
        };
        save_row("primary", 62, 166, 636, 38)?;
        save_row(desc.code, 108, 208, 544, 70)?;
    }
    Ok(())
}

/// Drag selections that end between pixels over a white frame and read the drawn pixels back.
/// Exactly the exported pixels may stay unmasked.
#[cfg(target_os = "macos")]
async fn check_frame_edges(
    cx: &mut AsyncApp,
    platform: &Arc<PlatformBundle>,
    config: &gpui::Entity<ConfigStore>,
    out_dir: &std::path::Path,
) -> Result<(), String> {
    use pinpaste_core::geometry::{DisplayId, MonitorInfo, PhysicalRect};
    use pinpaste_core::snip::{CapturedDisplay, SnipSession};
    const W: u32 = 400;
    const H: u32 = 260;
    let monitors = platform
        .capturer
        .list_monitors()
        .map_err(|e| e.to_string())?;
    let scale = monitors
        .iter()
        .find(|m| m.is_primary)
        .map_or(1., |m| m.scale_factor);
    let (pw, ph) = ((W as f32 * scale) as u32, (H as f32 * scale) as u32);
    let monitor = MonitorInfo {
        id: DisplayId(1),
        name: "Preview".into(),
        is_primary: true,
        logical_bounds: LogicalRect::new(0., 0., W as f32, H as f32),
        physical_bounds: PhysicalRect::new(0, 0, pw, ph),
        scale_factor: scale,
    };
    let frame = BgraFrame::from_rgba(pw, ph, &[255; 4].repeat((pw * ph) as usize));
    let session = SnipSession::new(
        1,
        vec![CapturedDisplay {
            monitor: monitor.clone(),
            frame: frame.clone(),
            mosaic_cache: None,
            blur_cache: None,
        }],
        vec![],
    );
    cx.update(|cx| {
        config.update(cx, |store, _| store.config.snip.show_magnifier = false);
    });
    let mut options = gpui_compat::snip_overlay_window_options(&monitor, false);
    options.display_id = None;
    options.show = true;
    let session = cx.update(|cx| cx.new(|_| session));
    let (view_session, view_monitor) = (session.clone(), monitor.clone());
    let task = cx.update(|cx| {
        cx.open_window(options, move |window, cx| {
            cx.new(|cx| SnipOverlayView::new(view_monitor, frame, view_session, window, cx))
        })
    });
    let handle = task.await.map_err(|e| e.to_string())?;
    sleep_ms(cx, 450).await;
    let mut number = None;
    gpui_compat::apply_native_window_op_async(handle.into(), cx, |raw| {
        number = pinpaste_platform::macos::native_window_number(raw).ok();
    });
    let id = number.filter(|n| *n > 0).ok_or("missing overlay window")?;

    let mut failures = 0;
    for i in 0..24 {
        let step = i as f32 * 1.37;
        let from = LogicalPoint::new(60.3 + step, 50.6 + step * 0.7);
        let to = LogicalPoint::new(250.45 + step * 1.3, 170.2 + step * 1.1);
        // The last ones are released to show the resize handles. The toolbar covers the probes
        // then, so inspect those pictures instead.
        let released = i >= 20;
        session.update(cx, |s, cx| {
            s.selection = None;
            s.phase = pinpaste_core::snip::SnipPhase::HoverDetect;
            s.begin_drag(from);
            s.update_drag(to);
            if released {
                s.finish_drag();
            }
            cx.notify();
        });
        sleep_ms(cx, 120).await;
        let path = out_dir.join(format!("frame_{i:02}.png"));
        let status = std::process::Command::new("/usr/sbin/screencapture")
            .args(["-x", "-o", "-t", "png", &format!("-l{id}")])
            .arg(&path)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("Could not capture the overlay".into());
        }
        if released {
            continue;
        }
        let shot = image::open(&path).map_err(|e| e.to_string())?.to_rgb8();
        if shot.dimensions() != (pw, ph) {
            return Err(format!("Unexpected window size {:?}", shot.dimensions()));
        }
        let expected = monitor
            .logical_rect_to_local_physical(LogicalRect::from_points(from, to))
            .ok_or("empty selection")?;
        let (x0, y0) = (expected.x as u32, expected.y as u32);
        let (x1, y1) = (x0 + expected.width, y0 + expected.height);
        // The mask turns white into a neutral mid gray. The frame is close to white.
        let masked = |x: u32, y: u32| {
            let [r, g, b] = shot.get_pixel(x, y).0;
            r.abs_diff(b) < 12 && r.abs_diff(g) < 12 && r < 220
        };
        // Cross the selection away from its handles and badge, then follow its lower right sides.
        let (mid_x, mid_y) = (x0 + expected.width * 3 / 4, y0 + expected.height * 3 / 4);
        let bad = (0..ph)
            .filter(|&y| masked(mid_x, y) == (y0..y1).contains(&y))
            .map(|y| (mid_x, y))
            .chain(
                (0..pw)
                    .filter(|&x| masked(x, mid_y) == (x0..x1).contains(&x))
                    .map(|x| (x, mid_y)),
            )
            .chain((0..ph).filter(|&y| !masked(pw - 2, y)).map(|y| (pw - 2, y)))
            .collect::<Vec<_>>();
        if !bad.is_empty() {
            failures += 1;
            println!("FRAME {i}: expected {expected:?}, wrong pixels at {bad:?}");
        }
    }
    if failures > 0 {
        return Err(format!("{failures} of 20 selections do not meet the mask"));
    }
    println!("FRAME_OK at {scale}x");
    Ok(())
}

async fn capture_all(
    cx: &mut AsyncApp,
    platform: &Arc<PlatformBundle>,
    config_store: &gpui::Entity<ConfigStore>,
    snip: &gpui::Entity<SnipCoordinator>,
    pins: &gpui::Entity<PinManager>,
    out_dir: &std::path::Path,
) -> Result<(), String> {
    if std::env::var_os("PINPASTE_AUDIT_TOOLBAR").is_some() {
        #[cfg(not(target_os = "macos"))]
        return Err("Toolbar capture requires macOS".into());
        #[cfg(target_os = "macos")]
        return capture_site_toolbar(cx, out_dir).await;
    }
    if std::env::var_os("PINPASTE_AUDIT_FRAME").is_some() {
        #[cfg(not(target_os = "macos"))]
        return Err("Frame check requires macOS".into());
        #[cfg(target_os = "macos")]
        return check_frame_edges(cx, platform, config_store, out_dir).await;
    }
    // 1. Settings window across ALL 5 tabs in Dark + zh-CN, then Light + en-US
    cx.update(AppStore::open_or_focus_settings);
    sleep_ms(cx, 350).await;

    let settings_handle = cx
        .update(|cx| cx.global::<AppStore>().settings_window)
        .ok_or("settings window did not open")?;

    let settings_rect = {
        let ext = Arc::clone(&platform.window_ext);
        let mut r = None;
        gpui_compat::apply_native_window_op_async(settings_handle.into(), cx, |raw| {
            r = ext.window_frame_global(raw).ok();
        });
        r.ok_or("unable to query settings window frame")?
    };

    if std::env::var_os("PINPASTE_AUDIT_LOCALES").is_some() {
        #[cfg(not(target_os = "macos"))]
        return Err("Window-only locale audit requires macOS".into());
        #[cfg(target_os = "macos")]
        {
            let mut number = None;
            gpui_compat::apply_native_window_op_async(settings_handle.into(), cx, |raw| {
                number = pinpaste_platform::macos::native_window_number(raw).ok();
            });
            let id = number
                .filter(|n| *n > 0)
                .ok_or("missing settings window number")?;
            for desc in pinpaste_core::i18n::available_locales() {
                cx.update(|cx| {
                    config_store.update(cx, |store, cx| {
                        store.config.general.locale = Locale::from_code(desc.code);
                        store.strings = Strings::for_locale(&store.config.general.locale);
                        cx.notify();
                    })
                });
                for (name, tab, open) in [
                    ("general", SettingsTab::General, false),
                    ("pin", SettingsTab::Pin, false),
                    ("menu", SettingsTab::General, true),
                ] {
                    let _ = cx.update_window(settings_handle.into(), |view, _, cx| {
                        let v = view
                            .downcast::<pinpaste_ui::settings::SettingsWindowView>()
                            .unwrap();
                        v.update(cx, |s, cx| {
                            s.set_active_tab(tab, cx);
                            s.set_locale_menu_open(open, cx);
                        });
                    });
                    sleep_ms(cx, 220).await;
                    let status = std::process::Command::new("/usr/sbin/screencapture")
                        .args(["-x", "-o", "-t", "png", &format!("-l{id}")])
                        .arg(out_dir.join(format!("{}-{name}.png", desc.code)))
                        .status()
                        .map_err(|e| e.to_string())?;
                    if !status.success() {
                        return Err(format!("Failed to capture settings for {}", desc.code));
                    }
                }
            }
            return Ok(());
        }
    }

    for (name, tab) in [
        ("01_settings_general_dark_zh.png", SettingsTab::General),
        ("02_settings_snip_dark_zh.png", SettingsTab::Snip),
        ("03_settings_pin_dark_zh.png", SettingsTab::Pin),
        ("04_settings_output_dark_zh.png", SettingsTab::Output),
        ("05_settings_hotkeys_dark_zh.png", SettingsTab::Hotkeys),
    ] {
        let _ = cx.update_window(settings_handle.into(), |view, _, cx| {
            let v = view
                .downcast::<pinpaste_ui::settings::SettingsWindowView>()
                .unwrap();
            v.update(cx, |s, cx| s.set_active_tab(tab, cx));
        });
        sleep_ms(cx, 180).await;
        capture_region_png(platform, settings_rect, &out_dir.join(name))?;
    }

    // Capture open multi-language dropdown list on General tab!
    let _ = cx.update_window(settings_handle.into(), |view, _, cx| {
        let v = view
            .downcast::<pinpaste_ui::settings::SettingsWindowView>()
            .unwrap();
        v.update(cx, |s, cx| {
            s.set_active_tab(SettingsTab::General, cx);
            s.set_locale_menu_open(true, cx);
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        settings_rect,
        &out_dir.join("01b_settings_locale_dropdown.png"),
    )?;
    let _ = cx.update_window(settings_handle.into(), |view, _, cx| {
        let v = view
            .downcast::<pinpaste_ui::settings::SettingsWindowView>()
            .unwrap();
        v.update(cx, |s, cx| s.set_locale_menu_open(false, cx));
    });

    // Switch to Japanese (Dark) to verify extensible locale UI layout!
    cx.update(|cx| {
        config_store.update(cx, |s, cx| {
            s.config.general.locale = Locale::ja_jp();
            s.strings = Strings::for_locale(&Locale::ja_jp());
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        settings_rect,
        &out_dir.join("06b_settings_general_dark_ja.png"),
    )?;

    // Switch to Light + English and capture General + Pin + Hotkeys tabs!
    cx.update(|cx| {
        config_store.update(cx, |s, cx| {
            s.config.general.locale = Locale::en_us();
            s.config.general.theme = ThemeMode::Light;
            s.strings = Strings::for_locale(&Locale::en_us());
            cx.notify();
        });
    });
    // Re-focus settings window before Light captures so no background app obscures it
    let ext_focus = Arc::clone(&platform.window_ext);
    cx.update(|cx| cx.activate(true));
    gpui_compat::apply_native_window_op_async(settings_handle.into(), cx, |raw| {
        let _ = ext_focus.focus_window(raw);
    });
    for (name, tab) in [
        ("06_settings_general_light_en.png", SettingsTab::General),
        ("07_settings_pin_light_en.png", SettingsTab::Pin),
        ("08_settings_hotkeys_light_en.png", SettingsTab::Hotkeys),
    ] {
        let _ = cx.update_window(settings_handle.into(), |view, _, cx| {
            let v = view
                .downcast::<pinpaste_ui::settings::SettingsWindowView>()
                .unwrap();
            v.update(cx, |s, cx| s.set_active_tab(tab, cx));
        });
        sleep_ms(cx, 180).await;
        capture_region_png(platform, settings_rect, &out_dir.join(name))?;
    }

    // Close settings and restore ZhCn + Dark
    cx.update(|cx| {
        if let Some(h) = cx.global::<AppStore>().settings_window {
            gpui_compat::close_windows_deferred(vec![h.into()], cx);
        }
        config_store.update(cx, |s, cx| {
            s.config.general.locale = Locale::zh_cn();
            s.config.general.theme = ThemeMode::Dark;
            s.strings = Strings::for_locale(&Locale::zh_cn());
            cx.notify();
        });
    });
    sleep_ms(cx, 250).await;

    // 2. Snip overlay: Magnifier (HSL format) + Icon Toolbar + Secondary Style Bar + Live Annotations!
    cx.update(|cx| SnipCoordinator::start_snip(snip.clone(), cx));
    sleep_ms(cx, 450).await;

    let ov0 = {
        let handles = cx.update(|cx| snip.read(cx).overlay_windows());
        let mut primary = handles[0];
        for h in handles {
            let mut is_pri = false;
            let _ = cx.update_window(h.into(), |view, _, cx| {
                if let Ok(v) = view.downcast::<SnipOverlayView>() {
                    is_pri = v.read(cx).is_primary_monitor();
                }
            });
            if is_pri {
                primary = h;
                break;
            }
        }
        primary
    };
    // 2a. Capture Magnifier in HoverDetect with HSL (longest color string!)
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.color_format = ColorFormat::Hsl;
            s.update_hover(LogicalPoint::new(500.0, 400.0));
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(490.0, 390.0, 265.0, 285.0),
        &out_dir.join("09_snip_magnifier_hsl.png"),
    )?;

    // 2b. Selection + Rect tool active (primary icon toolbar + pro style bar + rich annotations)
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.begin_drag(LogicalPoint::new(260.0, 240.0));
            s.update_drag(LogicalPoint::new(1080.0, 620.0));
            s.finish_drag();
            // Rounded dashed outside-bordered rect
            let mut dashed_rect_style = AnnotationStyle {
                color: Rgba8::rgb(59, 130, 246),
                stroke_width: 4.0,
                stroke_align: StrokeAlign::Outside,
                stroke_dash: StrokeDash::Dashed,
                corner_radius: 10.0,
                ..Default::default()
            };
            dashed_rect_style.set_fill_mode(ShapeFillMode::Hollow);
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: dashed_rect_style,
                geometry: AnnotationGeometry::Rect {
                    min: Vec2::new(40.0, 40.0),
                    max: Vec2::new(210.0, 150.0),
                    corner_radius: 10.0,
                },
                z_index: 0,
                rotation_rad: 0.0,
            });
            // Dual-color Inside Stroke+Fill rounded rect
            let mut dual_style = AnnotationStyle {
                color: Rgba8::rgb(239, 68, 68),
                fill_color: Rgba8::rgb(24, 24, 27),
                outline_color: Rgba8::rgb(255, 255, 255),
                outline_width: 2.0,
                stroke_width: 4.0,
                opacity: 0.85,
                stroke_align: StrokeAlign::Inside,
                corner_radius: 8.0,
                ..Default::default()
            };
            dual_style.set_fill_mode(ShapeFillMode::StrokeAndFill);
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: dual_style,
                geometry: AnnotationGeometry::Rect {
                    min: Vec2::new(250.0, 40.0),
                    max: Vec2::new(410.0, 150.0),
                    corner_radius: 8.0,
                },
                z_index: 0,
                rotation_rad: 0.0,
            });
            // Tapered emphasis arrow with crisp white outer border
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: AnnotationStyle {
                    color: Rgba8::rgb(249, 115, 22),
                    outline_color: Rgba8::rgb(255, 255, 255),
                    outline_width: 2.0,
                    stroke_width: 4.0,
                    arrow_style: ArrowStyle::Tapered,
                    ..Default::default()
                },
                geometry: AnnotationGeometry::Arrow {
                    start: Vec2::new(60.0, 240.0),
                    end: Vec2::new(220.0, 180.0),
                    head_size: 18.0,
                },
                z_index: 0,
                rotation_rad: 0.0,
            });
            // Double measurement arrow
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: AnnotationStyle {
                    color: Rgba8::rgb(34, 197, 94),
                    stroke_width: 3.0,
                    arrow_style: ArrowStyle::Double,
                    stroke_dash: StrokeDash::Dashed,
                    ..Default::default()
                },
                geometry: AnnotationGeometry::Arrow {
                    start: Vec2::new(250.0, 220.0),
                    end: Vec2::new(420.0, 220.0),
                    head_size: 14.0,
                },
                z_index: 0,
                rotation_rad: 0.0,
            });
            // Bold+Italic filled pill text badge
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: AnnotationStyle {
                    color: Rgba8::rgb(248, 250, 252),
                    fill_color: Rgba8::rgb(239, 68, 68),
                    font_size: 18.0,
                    text_bold: true,
                    text_italic: true,
                    text_bg: TextBackground::Filled,
                    ..Default::default()
                },
                geometry: AnnotationGeometry::Text {
                    origin: Vec2::new(460.0, 60.0),
                    content: "Pro Label".into(),
                    max_width: None,
                    bold: true,
                },
                z_index: 0,
                rotation_rad: 0.0,
            });
            // Step badges
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: AnnotationStyle {
                    color: Rgba8::rgb(239, 68, 68),
                    ..Default::default()
                },
                geometry: AnnotationGeometry::StepNumber {
                    center: Vec2::new(480.0, 150.0),
                    number: 1,
                    radius: 16.0,
                },
                z_index: 0,
                rotation_rad: 0.0,
            });
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: AnnotationStyle {
                    color: Rgba8::rgb(34, 197, 94),
                    ..Default::default()
                },
                geometry: AnnotationGeometry::StepNumber {
                    center: Vec2::new(540.0, 150.0),
                    number: 2,
                    radius: 16.0,
                },
                z_index: 0,
                rotation_rad: 0.0,
            });
            cx.notify();
        });
    });
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolRect), cx);
    });
    sleep_ms(cx, 200).await;
    capture_region_png(
        platform,
        LogicalRect::new(240.0, 210.0, 880.0, 550.0),
        &out_dir.join("10_snip_icon_toolbar_dark.png"),
    )?;

    // 2c. Arrow style bar (Single / Double / Tapered + Solid / Dashed + Outline + Width & Opacity)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolArrow), cx);
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(310.0, 620.0, 790.0, 135.0),
        &out_dir.join("10b_snip_arrow_stylebar_dark.png"),
    )?;

    // 2d. Text style bar (with subtle bottom-row shortcut hint) + LIVE WYSIWYG default TextDraft
    // (White glyphs + #EF4444 red 3px outline, NO outer box border, crisp dual-contrast caret)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolText), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            // Reset to fresh default Text style so visual audit verifies the out-of-the-box look
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::Text);
            s.begin_drag(LogicalPoint::new(410.0, 520.0));
            if let Some(ref mut td) = s.text_draft {
                td.set_content("默认红描边 1111".into());
            }
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(260.0, 500.0, 840.0, 260.0),
        &out_dir.join("10c_snip_text_stylebar_dark.png"),
    )?;

    // 2d-1b. Text Fill auto-enable + VSCode mid-text cursor & selection highlight + Blue swatch double-ring
    let _ = cx.update_window(ov0.into(), |view, _, cx| {
        let v = view.downcast::<SnipOverlayView>().unwrap();
        v.update(cx, |ov, cx| {
            ov.apply_toolbar_color(
                AnnotationTool::Text,
                ColorTarget::Fill,
                Rgba8::rgb(59, 130, 246),
                cx,
            );
        });
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            assert_eq!(
                s.current_style.text_bg,
                TextBackground::Filled,
                "Picking a Fill color on Text must auto-enable TextBackground::Filled"
            );
            assert_eq!(s.current_style.fill_color, Rgba8::rgb(59, 130, 246));
            if let Some(ref mut td) = s.text_draft {
                // Move cursor mid-text ("默认红描边| 1111") and Shift-select "描边"
                td.move_word_left(false);
                td.move_left(false);
                td.move_left(true);
                td.move_left(true);
                assert_eq!(td.selected_text(), Some("描边"));
            }
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(260.0, 500.0, 840.0, 260.0),
        &out_dir.join("10k_snip_text_fill_and_selection_caret.png"),
    )?;

    // 2d-1c. Interactive HSV Color Picker popover with per-tool remembered custom swatches
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            for c in [
                Rgba8::rgb(16, 185, 129),
                Rgba8::rgb(244, 63, 94),
                Rgba8::rgb(14, 165, 233),
                Rgba8::rgb(245, 158, 11),
            ] {
                s.record_custom_color(AnnotationTool::Text, c);
            }
            cx.notify();
        });
    });
    let _ = cx.update_window(ov0.into(), |view, _, cx| {
        let v = view.downcast::<SnipOverlayView>().unwrap();
        v.update(cx, |ov, cx| {
            ov.open_color_picker_for_target(ColorTarget::Outline, cx);
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(260.0, 440.0, 840.0, 620.0),
        &out_dir.join("10l_snip_color_picker_popover.png"),
    )?;
    let _ = cx.update_window(ov0.into(), |view, _, cx| {
        let v = view.downcast::<SnipOverlayView>().unwrap();
        v.update(cx, |ov, cx| {
            ov.apply_toolbar_color(
                AnnotationTool::Text,
                ColorTarget::Stroke,
                Rgba8::rgb(255, 255, 255),
                cx,
            );
            ov.open_color_picker_for_target(ColorTarget::Stroke, cx);
        });
    });
    // 2d-1d. Live exact-diameter Mosaic brush cursor reticle on canvas
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolMosaic), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.cursor_pos = LogicalPoint::new(560.0, 440.0);
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(460.0, 360.0, 220.0, 160.0),
        &out_dir.join("10m_snip_brush_cursor_reticle.png"),
    )?;
    // Restore Text tool & clean canvas before 2d-2 live WYSIWYG effect showcase
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolText), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::Text);
            s.begin_drag(LogicalPoint::new(410.0, 520.0));
            if let Some(ref mut td) = s.text_draft {
                td.set_content("默认红描边 1111".into());
            }
            cx.notify();
        });
    });

    // 2d-2. Live WYSIWYG effect switching while typing (Glow + 3D + Plain None with ZERO border box)
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            // Commit default outlined text, then add live Glow draft + committed 3D & Plain None
            s.commit_text_draft();
            s.annotations.selected_id = None;
            let mut glow_st = AnnotationStyle::default_for_tool(AnnotationTool::Text);
            glow_st.text_effect = TextEffect::Glow;
            glow_st.outline_width = 0.0;
            glow_st.font_size = 24.0;
            s.current_style = glow_st;
            s.begin_drag(LogicalPoint::new(410.0, 566.0));
            if let Some(ref mut td) = s.text_draft {
                td.set_content("实时切换外发光 Glow".into());
            }
            let mut emboss_st = AnnotationStyle::default_for_tool(AnnotationTool::Text);
            emboss_st.text_effect = TextEffect::Emboss3d;
            emboss_st.font_size = 24.0;
            s.annotations.push_item(AnnotationItem::new(
                emboss_st,
                AnnotationGeometry::Text {
                    origin: Vec2::new(420.0, 280.0),
                    content: "3D 立体红边".into(),
                    max_width: None,
                    bold: true,
                },
            ));
            let mut plain_st = AnnotationStyle::default_for_tool(AnnotationTool::Text);
            plain_st.text_effect = TextEffect::None;
            plain_st.outline_width = 0.0;
            plain_st.font_size = 22.0;
            s.annotations.push_item(AnnotationItem::new(
                plain_st,
                AnnotationGeometry::Text {
                    origin: Vec2::new(420.0, 322.0),
                    content: "无边框纯文字 Plain".into(),
                    max_width: None,
                    bold: true,
                },
            ));
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(380.0, 505.0, 540.0, 112.0),
        &out_dir.join("10i_snip_live_text_draft_effects.png"),
    )?;

    // 2d-3. Empty TextDraft shows ONLY compact vertical caret beam (no long placeholder box, no border!)
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.cancel_text_draft();
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::Text);
            s.begin_drag(LogicalPoint::new(320.0, 555.0));
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(295.0, 535.0, 160.0, 60.0),
        &out_dir.join("10j_snip_empty_text_caret.png"),
    )?;
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.cancel_text_draft();
            cx.notify();
        });
    });

    // 2e. Selection alignment check: CJK bordered text pill + Rotated Rect + Arrow endpoint handles
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.set_active_tool(Some(AnnotationTool::Select));
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: AnnotationStyle {
                    color: Rgba8::rgb(248, 250, 252),
                    fill_color: Rgba8::rgb(220, 58, 58),
                    font_size: 24.0,
                    text_bold: true,
                    text_bg: TextBackground::Bordered,
                    ..Default::default()
                },
                geometry: AnnotationGeometry::Text {
                    origin: Vec2::new(460.0, 210.0),
                    content: "你好呀".into(),
                    max_width: None,
                    bold: true,
                },
                z_index: 0,
                rotation_rad: 0.0,
            });
            let txt_id = s.annotations.items.last().unwrap().id;
            s.annotations.selected_id = Some(txt_id);
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(680.0, 395.0, 220.0, 145.0),
        &out_dir.join("10e_snip_select_text_aligned.png"),
    )?;

    // Select a rotated (18°) outlined rect + verify oriented 8-point box, Rotate knob & FULL Select inspector!
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.items[1].rotation_rad = 18.0_f32.to_radians();
            let rect_id = s.annotations.items[1].id;
            s.annotations.selected_id = Some(rect_id);
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(260.0, 220.0, 840.0, 540.0),
        &out_dir.join("10f_snip_select_rect_aligned.png"),
    )?;

    // Select the outlined tapered arrow and verify draggable ArrowStart & ArrowEnd endpoint handles!
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            let arrow_id = s.annotations.items[2].id;
            s.annotations.selected_id = Some(arrow_id);
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(295.0, 395.0, 215.0, 115.0),
        &out_dir.join("10g_snip_select_arrow_aligned.png"),
    )?;
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.selected_id = None;
            cx.notify();
        });
    });

    // 2f. Dedicated visual check: StepNumber badges 1..11 (embedded PinPasteDigits) + Snipaste-style frosted Gaussian Blur!
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            let mosaic_style = AnnotationStyle::default_for_tool(AnnotationTool::Mosaic);
            // Drag default 26px Pixelate (6px block) + optional Blur strokes across live UI text
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: mosaic_style,
                geometry: AnnotationGeometry::Mosaic {
                    strokes: vec![Vec2::new(6.0, 74.0), Vec2::new(165.0, 74.0)],
                    brush_radius: mosaic_style.stroke_width * 0.5,
                    block_size: mosaic_style.mosaic_block_size,
                },
                z_index: 0,
                rotation_rad: 0.0,
            });
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: mosaic_style,
                geometry: AnnotationGeometry::GaussianBlur {
                    strokes: vec![Vec2::new(395.0, 22.0), Vec2::new(530.0, 22.0)],
                    brush_radius: 9.0,
                    sigma: mosaic_style.blur_sigma,
                },
                z_index: 1,
                rotation_rad: 0.0,
            });
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: mosaic_style,
                geometry: AnnotationGeometry::RedactRect {
                    min: Vec2::new(398.0, 215.0),
                    max: Vec2::new(535.0, 255.0),
                    effect: MosaicEffect::Blur,
                    block_size: mosaic_style.mosaic_block_size,
                    sigma: mosaic_style.blur_sigma,
                },
                z_index: 2,
                rotation_rad: 0.0,
            });
            // Place badges 1..=11 across two rows to inspect exact horizontal & vertical centering
            for n in 1..=11u32 {
                let col = (n - 1) % 6;
                let row = (n - 1) / 6;
                s.annotations.push_item(AnnotationItem {
                    id: AnnotationId(0),
                    style: AnnotationStyle {
                        color: Rgba8::rgb(239, 68, 68),
                        ..Default::default()
                    },
                    geometry: AnnotationGeometry::StepNumber {
                        center: Vec2::new(64.0 + col as f32 * 56.0, 140.0 + row as f32 * 56.0),
                        number: n,
                        radius: 15.0,
                    },
                    z_index: n,
                    rotation_rad: 0.0,
                });
            }
            cx.notify();
        });
    });
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolMosaic), cx);
    });
    sleep_ms(cx, 200).await;
    capture_region_png(
        platform,
        LogicalRect::new(260.0, 240.0, 760.0, 480.0),
        &out_dir.join("10h_snip_badges_and_mosaic.png"),
    )?;

    // Also render badges 1..=11, mosaic modes, AND artistic text effects + outlines via OffscreenCompositor!
    {
        let bg = BgraFrame::from_rgba(400, 140, &[24, 24, 27, 255].repeat(400 * 140));
        let mut badge_items = Vec::new();
        for n in 1..=11u32 {
            let col = (n - 1) % 6;
            let row = (n - 1) / 6;
            badge_items.push(AnnotationItem {
                id: AnnotationId(u64::from(n)),
                style: AnnotationStyle {
                    color: Rgba8::rgb(239, 68, 68),
                    ..Default::default()
                },
                geometry: AnnotationGeometry::StepNumber {
                    center: Vec2::new(42.0 + col as f32 * 60.0, 40.0 + row as f32 * 58.0),
                    number: n,
                    radius: 15.0,
                },
                z_index: n,
                rotation_rad: 0.0,
            });
        }
        let exported = OffscreenCompositor::composite(&bg, &badge_items)
            .map_err(|e| format!("badge export composite: {e}"))?;
        let png = encode_frame(&exported, OutputImageFormat::Png, 95)
            .map_err(|e| format!("badge export encode: {e}"))?;
        let path = out_dir.join("17_offscreen_badges_export.png");
        std::fs::write(&path, png).map_err(|e| format!("write badge export: {e}"))?;
        println!("CAPTURED: {}", path.display());

        // Render 6 lines of 15px UI text comparing Default Pixelate (26px/6px), Blur Brush, and Blur Rect
        let text_bg = BgraFrame::from_rgba(440, 175, &[28, 28, 30, 255].repeat(440 * 175));
        let lines_rendered = OffscreenCompositor::composite(
            &text_bg,
            &[AnnotationItem {
                id: AnnotationId(1),
                style: AnnotationStyle {
                    color: Rgba8::rgb(235, 235, 240),
                    font_size: 15.0,
                    text_bold: false,
                    ..Default::default()
                },
                geometry: AnnotationGeometry::Text {
                    origin: Vec2::new(20.0, 16.0),
                    content: concat!(
                        "1. Untouched header: PinPaste Screenshot Tool\n",
                        "2. Default Pixelate: sk-live-9876543210 机密密钥\n",
                        "3. Untouched middle line stays crisp and sharp\n",
                        "4. Blur Rectangle: admin@example.com / 138-0013-8000\n",
                        "5. Untouched separator line stays crisp and sharp\n",
                        "6. Soft Blur Brush: token_abc123_xyz789 内部账号"
                    )
                    .into(),
                    max_width: None,
                    bold: false,
                },
                z_index: 0,
                rotation_rad: 0.0,
            }],
        )
        .map_err(|e| format!("mosaic demo base: {e}"))?;
        let mosaic_style = AnnotationStyle::default_for_tool(AnnotationTool::Mosaic);
        let redacted = OffscreenCompositor::composite(
            &lines_rendered,
            &[
                AnnotationItem {
                    id: AnnotationId(2),
                    style: mosaic_style,
                    geometry: AnnotationGeometry::Mosaic {
                        strokes: vec![Vec2::new(168.0, 45.0), Vec2::new(408.0, 45.0)],
                        brush_radius: mosaic_style.stroke_width * 0.5,
                        block_size: mosaic_style.mosaic_block_size,
                    },
                    z_index: 1,
                    rotation_rad: 0.0,
                },
                AnnotationItem {
                    id: AnnotationId(3),
                    style: mosaic_style,
                    geometry: AnnotationGeometry::RedactRect {
                        min: Vec2::new(148.0, 76.0),
                        max: Vec2::new(432.0, 97.0),
                        effect: MosaicEffect::Blur,
                        block_size: mosaic_style.mosaic_block_size,
                        sigma: mosaic_style.blur_sigma,
                    },
                    z_index: 2,
                    rotation_rad: 0.0,
                },
                AnnotationItem {
                    id: AnnotationId(4),
                    style: mosaic_style,
                    geometry: AnnotationGeometry::GaussianBlur {
                        strokes: vec![Vec2::new(164.0, 126.0), Vec2::new(408.0, 126.0)],
                        brush_radius: 9.0,
                        sigma: mosaic_style.blur_sigma,
                    },
                    z_index: 3,
                    rotation_rad: 0.0,
                },
            ],
        )
        .map_err(|e| format!("mosaic demo redact: {e}"))?;
        let mosaic_png = encode_frame(&redacted, OutputImageFormat::Png, 95)
            .map_err(|e| format!("mosaic demo encode: {e}"))?;
        let mosaic_path = out_dir.join("17b_offscreen_mosaic_demo.png");
        std::fs::write(&mosaic_path, mosaic_png).map_err(|e| format!("write mosaic demo: {e}"))?;
        println!("CAPTURED: {}", mosaic_path.display());

        // Showcase all 4 artistic Text Effects + Rotated Text + Outlined Arrow & Rotated Outlined Rect!
        let fx_bg = BgraFrame::from_rgba(560, 260, &[34, 34, 38, 255].repeat(560 * 260));
        let mut rot_rect = AnnotationItem::new(
            AnnotationStyle {
                color: Rgba8::rgb(239, 68, 68),
                outline_color: Rgba8::rgb(255, 255, 255),
                outline_width: 3.0,
                stroke_width: 4.0,
                corner_radius: 8.0,
                ..Default::default()
            },
            AnnotationGeometry::Rect {
                min: Vec2::new(360.0, 34.0),
                max: Vec2::new(515.0, 110.0),
                corner_radius: 8.0,
            },
        );
        rot_rect.rotation_rad = (-10.0_f32).to_radians();
        let mut rot_txt = AnnotationItem::new(
            AnnotationStyle {
                color: Rgba8::rgb(255, 255, 255),
                outline_color: Rgba8::rgb(239, 68, 68),
                outline_width: 3.0,
                font_size: 24.0,
                text_bold: true,
                text_effect: TextEffect::Outline,
                ..Default::default()
            },
            AnnotationGeometry::Text {
                origin: Vec2::new(372.0, 152.0),
                content: "旋转文字 12°".into(),
                max_width: None,
                bold: true,
            },
        );
        rot_txt.rotation_rad = 12.0_f32.to_radians();

        let fx_items = vec![
            AnnotationItem::new(
                AnnotationStyle {
                    color: Rgba8::rgb(255, 255, 255),
                    outline_color: Rgba8::rgb(15, 23, 42),
                    outline_width: 3.0,
                    font_size: 26.0,
                    text_bold: true,
                    text_effect: TextEffect::Outline,
                    ..Default::default()
                },
                AnnotationGeometry::Text {
                    origin: Vec2::new(24.0, 18.0),
                    content: "Outline 文字外描边".into(),
                    max_width: None,
                    bold: true,
                },
            ),
            AnnotationItem::new(
                AnnotationStyle {
                    color: Rgba8::rgb(248, 250, 252),
                    font_size: 26.0,
                    text_bold: true,
                    text_effect: TextEffect::Shadow,
                    ..Default::default()
                },
                AnnotationGeometry::Text {
                    origin: Vec2::new(24.0, 74.0),
                    content: "Shadow 柔和投影".into(),
                    max_width: None,
                    bold: true,
                },
            ),
            AnnotationItem::new(
                AnnotationStyle {
                    color: Rgba8::rgb(255, 255, 255),
                    outline_color: Rgba8::rgb(6, 182, 212),
                    outline_width: 2.0,
                    font_size: 26.0,
                    text_bold: true,
                    text_effect: TextEffect::Glow,
                    ..Default::default()
                },
                AnnotationGeometry::Text {
                    origin: Vec2::new(24.0, 130.0),
                    content: "Neon Glow 外发光".into(),
                    max_width: None,
                    bold: true,
                },
            ),
            AnnotationItem::new(
                AnnotationStyle {
                    color: Rgba8::rgb(250, 204, 21),
                    outline_color: Rgba8::rgb(24, 24, 27),
                    outline_width: 3.0,
                    font_size: 26.0,
                    text_bold: true,
                    text_effect: TextEffect::Emboss3d,
                    ..Default::default()
                },
                AnnotationGeometry::Text {
                    origin: Vec2::new(24.0, 188.0),
                    content: "3D Emboss 立体字".into(),
                    max_width: None,
                    bold: true,
                },
            ),
            rot_rect,
            AnnotationItem::new(
                AnnotationStyle {
                    color: Rgba8::rgb(249, 115, 22),
                    outline_color: Rgba8::rgb(255, 255, 255),
                    outline_width: 3.0,
                    stroke_width: 5.0,
                    arrow_style: ArrowStyle::Tapered,
                    ..Default::default()
                },
                AnnotationGeometry::Arrow {
                    start: Vec2::new(355.0, 228.0),
                    end: Vec2::new(528.0, 198.0),
                    head_size: 20.0,
                },
            ),
            rot_txt,
        ];
        let fx_out = OffscreenCompositor::composite(&fx_bg, &fx_items)
            .map_err(|e| format!("text fx composite: {e}"))?;
        let fx_png = encode_frame(&fx_out, OutputImageFormat::Png, 95)
            .map_err(|e| format!("text fx encode: {e}"))?;
        let fx_path = out_dir.join("17c_offscreen_text_effects_and_outlines.png");
        std::fs::write(&fx_path, fx_png).map_err(|e| format!("write text fx: {e}"))?;
        println!("CAPTURED: {}", fx_path.display());

        // 17d. Offscreen verification of live TextDraft bitmap: auto-enabled Fill pill + mid-text
        // selection highlight + exact shaped CaretLayout + IME marked underline + HSV spectrum!
        let (dst_w, dst_h) = (620u32, 260u32);
        let mut dst_buf = [27u8, 24, 24, 255].repeat((dst_w * dst_h) as usize);
        let blend_over = |dst: &mut [u8], ox: i32, oy: i32, src: &BgraFrame| {
            for sy in 0..src.height as i32 {
                let dy = oy + sy;
                if dy < 0 || dy >= dst_h as i32 {
                    continue;
                }
                for sx in 0..src.width as i32 {
                    let dx = ox + sx;
                    if dx < 0 || dx >= dst_w as i32 {
                        continue;
                    }
                    let si = ((sy as u32 * src.width + sx as u32) * 4) as usize;
                    let di = ((dy as u32 * dst_w + dx as u32) * 4) as usize;
                    let sa = src.pixels[si + 3] as f32 / 255.0;
                    if sa <= 0.001 {
                        continue;
                    }
                    let inv = 1.0 - sa;
                    for ch in 0..3 {
                        dst[di + ch] = (src.pixels[si + ch] as f32 * sa + dst[di + ch] as f32 * inv)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                    }
                    dst[di + 3] = 255;
                }
            }
        };
        let draw_caret = |dst: &mut [u8], x: f32, top: f32, height: f32| {
            let cx_i = x.round() as i32;
            let y0 = top.round() as i32;
            let y1 = (top + height).round() as i32;
            for y in y0.max(0)..y1.min(dst_h as i32) {
                for dx in -1..=2 {
                    let px = cx_i + dx;
                    if px < 0 || px >= dst_w as i32 {
                        continue;
                    }
                    let di = ((y as u32 * dst_w + px as u32) * 4) as usize;
                    if dx == 0 || dx == 1 {
                        dst[di] = 255;
                        dst[di + 1] = 255;
                        dst[di + 2] = 255;
                    } else {
                        dst[di] = 14;
                        dst[di + 1] = 12;
                        dst[di + 2] = 12;
                    }
                    dst[di + 3] = 255;
                }
            }
        };

        // Draft 1: Default White + Red outline + auto-enabled Blue Fill pill + mid-text selection + caret
        let mut fill_style = AnnotationStyle::default_for_tool(AnnotationTool::Text);
        fill_style.fill_color = Rgba8::rgb(59, 130, 246);
        fill_style.text_bg = TextBackground::Filled;
        fill_style.font_size = 24.0;
        let fill_text = "默认红描边 1111";
        let sel_start = "默认红".len();
        let sel_end = "默认红描边".len();
        let fill_item = AnnotationItem::new(
            fill_style,
            AnnotationGeometry::Text {
                origin: Vec2::new(28.0, 26.0),
                content: fill_text.into(),
                max_width: None,
                bold: true,
            },
        );
        if let Some((rect, bmp, caret)) = OffscreenCompositor::render_text_draft_bitmap(
            &fill_item,
            1.0,
            sel_start,
            None,
            Some((sel_start, sel_end)),
        ) {
            blend_over(
                &mut dst_buf,
                rect.x.round() as i32,
                rect.y.round() as i32,
                &bmp,
            );
            draw_caret(&mut dst_buf, caret.x, caret.top, caret.height);
        }

        // Draft 2: Multiline with IME preedit underline + caret at end of marked range
        let ime_style = AnnotationStyle {
            font_size: 22.0,
            ..AnnotationStyle::default_for_tool(AnnotationTool::Text)
        };
        let ime_text = "第一行 Hello\n第二行 pin世界";
        let mk_start = "第一行 Hello\n第二行 ".len();
        let mk_end = mk_start + "pin".len();
        let ime_item = AnnotationItem::new(
            ime_style,
            AnnotationGeometry::Text {
                origin: Vec2::new(28.0, 108.0),
                content: ime_text.into(),
                max_width: None,
                bold: true,
            },
        );
        if let Some((rect, bmp, caret)) = OffscreenCompositor::render_text_draft_bitmap(
            &ime_item,
            1.0,
            mk_end,
            Some((mk_start, mk_end)),
            None,
        ) {
            blend_over(
                &mut dst_buf,
                rect.x.round() as i32,
                rect.y.round() as i32,
                &bmp,
            );
            draw_caret(&mut dst_buf, caret.x, caret.top, caret.height);
        }

        // Right side: HSV 2D SV square (hue = 217 deg Blue) + 1D Rainbow Hue bar verification
        let sv_ox = 390;
        let sv_oy = 28;
        let sv_w = 196;
        let sv_h = 128;
        for y in 0..sv_h {
            let v = 1.0 - (y as f32 / (sv_h - 1) as f32);
            for x in 0..sv_w {
                let s = x as f32 / (sv_w - 1) as f32;
                let c = Rgba8::from_hsv(217.0, s, v);
                let di = (((sv_oy + y) as u32 * dst_w + (sv_ox + x) as u32) * 4) as usize;
                dst_buf[di] = c.b;
                dst_buf[di + 1] = c.g;
                dst_buf[di + 2] = c.r;
                dst_buf[di + 3] = 255;
            }
        }
        let hue_oy = 172;
        let hue_h = 16;
        for y in 0..hue_h {
            for x in 0..sv_w {
                let h = (x as f32 / (sv_w - 1) as f32) * 360.0;
                let c = Rgba8::from_hsv(h, 1.0, 1.0);
                let di = (((hue_oy + y) as u32 * dst_w + (sv_ox + x) as u32) * 4) as usize;
                dst_buf[di] = c.b;
                dst_buf[di + 1] = c.g;
                dst_buf[di + 2] = c.r;
                dst_buf[di + 3] = 255;
            }
        }

        let draft_canvas = BgraFrame {
            width: dst_w,
            height: dst_h,
            stride: dst_w * 4,
            pixels: Arc::from(dst_buf),
        };
        let draft_png = encode_frame(&draft_canvas, OutputImageFormat::Png, 95)
            .map_err(|e| format!("draft fx encode: {e}"))?;
        let draft_path = out_dir.join("17d_offscreen_text_draft_fill_selection_caret.png");
        std::fs::write(&draft_path, draft_png).map_err(|e| format!("write draft fx: {e}"))?;
        println!("CAPTURED: {}", draft_path.display());
    }

    // 2g. Spotlight tool + live spotlight cutout dimming everything outside the highlight rect!
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolSpotlight), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: AnnotationStyle::default_for_tool(AnnotationTool::Spotlight),
                geometry: AnnotationGeometry::Spotlight {
                    min: Vec2::new(240.0, 32.0),
                    max: Vec2::new(620.0, 200.0),
                    corner_radius: 10.0,
                },
                z_index: 0,
                rotation_rad: 0.0,
            });
            cx.notify();
        });
    });
    sleep_ms(cx, 200).await;
    capture_region_png(
        platform,
        LogicalRect::new(240.0, 210.0, 860.0, 520.0),
        &out_dir.join("10d_snip_spotlight_dark.png"),
    )?;

    // 2h. All-12-Tools Live GPU Preview vs Offscreen PNG Export 1:1 Parity Matrix!
    // Renders EVERY visual tool simultaneously inside SnipOverlayView AND composites the exact
    // same items via OffscreenCompositor so live preview & PNG export can be compared side-by-side.
    {
        use pinpaste_core::annotation::StrokePoint;

        let mut all_items = Vec::new();
        // 1. Rect (Hollow + Dashed + Outside + White Outline)
        let mut r1 = AnnotationStyle::default_for_tool(AnnotationTool::Rect);
        r1.stroke_dash = StrokeDash::Dashed;
        r1.outline_width = 2.0;
        r1.outline_color = Rgba8::rgb(255, 255, 255);
        r1.corner_radius = 8.0;
        all_items.push(AnnotationItem::new(
            r1,
            AnnotationGeometry::Rect {
                min: Vec2::new(22.0, 22.0),
                max: Vec2::new(152.0, 96.0),
                corner_radius: 8.0,
            },
        ));
        // 2. Ellipse (Stroke+Fill + Rotated 15° + Outline)
        let mut e1 = AnnotationStyle::default_for_tool(AnnotationTool::Ellipse);
        e1.color = Rgba8::rgb(59, 130, 246);
        e1.fill_color = Rgba8::rgb(30, 58, 138);
        e1.opacity = 0.85;
        e1.outline_width = 2.0;
        e1.outline_color = Rgba8::rgb(255, 255, 255);
        e1.set_fill_mode(ShapeFillMode::StrokeAndFill);
        let mut ell = AnnotationItem::new(
            e1,
            AnnotationGeometry::Ellipse {
                center: Vec2::new(245.0, 62.0),
                radii: Vec2::new(58.0, 32.0),
            },
        );
        ell.rotation_rad = 15.0_f32.to_radians();
        all_items.push(ell);
        // 3. Arrow (Tapered + White Outline) + Double Dashed Arrow
        let mut a1 = AnnotationStyle::default_for_tool(AnnotationTool::Arrow);
        a1.outline_width = 2.0;
        a1.outline_color = Rgba8::rgb(255, 255, 255);
        all_items.push(AnnotationItem::new(
            a1,
            AnnotationGeometry::Arrow {
                start: Vec2::new(335.0, 92.0),
                end: Vec2::new(475.0, 32.0),
                head_size: 18.0,
            },
        ));
        let mut a2 = AnnotationStyle::default_for_tool(AnnotationTool::Arrow);
        a2.color = Rgba8::rgb(34, 197, 94);
        a2.arrow_style = ArrowStyle::Double;
        a2.stroke_dash = StrokeDash::Dashed;
        all_items.push(AnnotationItem::new(
            a2,
            AnnotationGeometry::Arrow {
                start: Vec2::new(340.0, 114.0),
                end: Vec2::new(490.0, 114.0),
                head_size: 14.0,
            },
        ));
        // 4. Polyline (Multi-vertex + White Outline)
        let mut p1 = AnnotationStyle::default_for_tool(AnnotationTool::Polyline);
        p1.outline_width = 2.0;
        p1.outline_color = Rgba8::rgb(255, 255, 255);
        all_items.push(AnnotationItem::new(
            p1,
            AnnotationGeometry::Polyline {
                points: vec![
                    Vec2::new(525.0, 95.0),
                    Vec2::new(570.0, 30.0),
                    Vec2::new(625.0, 88.0),
                    Vec2::new(685.0, 35.0),
                ],
            },
        ));
        // 5. Brush (Freehand + White Outline)
        let mut b1 = AnnotationStyle::default_for_tool(AnnotationTool::Brush);
        b1.color = Rgba8::rgb(236, 72, 153);
        b1.stroke_width = 5.0;
        b1.outline_width = 2.0;
        b1.outline_color = Rgba8::rgb(255, 255, 255);
        all_items.push(AnnotationItem::new(
            b1,
            AnnotationGeometry::Freehand {
                points: (0..=18)
                    .map(|i| {
                        let t = i as f32 / 18.0;
                        StrokePoint {
                            pos: Vec2::new(26.0 + t * 140.0, 155.0 + (t * 9.0).sin() * 14.0),
                            pressure: 1.0,
                        }
                    })
                    .collect(),
                is_highlighter: false,
            },
        ));
        // 6. Highlighter (Translucent Amber)
        let hi = AnnotationStyle::default_for_tool(AnnotationTool::Highlighter);
        all_items.push(AnnotationItem::new(
            hi,
            AnnotationGeometry::Freehand {
                points: vec![
                    StrokePoint {
                        pos: Vec2::new(198.0, 155.0),
                        pressure: 1.0,
                    },
                    StrokePoint {
                        pos: Vec2::new(330.0, 155.0),
                        pressure: 1.0,
                    },
                ],
                is_highlighter: true,
            },
        ));
        // 7. StepNumber (Normal + Rotated 25° + Translucent)
        let st1 = AnnotationStyle::default_for_tool(AnnotationTool::StepNumber);
        all_items.push(AnnotationItem::new(
            st1,
            AnnotationGeometry::StepNumber {
                center: Vec2::new(382.0, 158.0),
                number: 1,
                radius: 16.0,
            },
        ));
        let mut st2 = AnnotationStyle::default_for_tool(AnnotationTool::StepNumber);
        st2.color = Rgba8::rgb(59, 130, 246);
        let mut rot_step = AnnotationItem::new(
            st2,
            AnnotationGeometry::StepNumber {
                center: Vec2::new(432.0, 158.0),
                number: 2,
                radius: 16.0,
            },
        );
        rot_step.rotation_rad = 25.0_f32.to_radians();
        all_items.push(rot_step);
        let mut st3 = AnnotationStyle::default_for_tool(AnnotationTool::StepNumber);
        st3.opacity = 0.55;
        all_items.push(AnnotationItem::new(
            st3,
            AnnotationGeometry::StepNumber {
                center: Vec2::new(482.0, 158.0),
                number: 3,
                radius: 16.0,
            },
        ));
        // 8. Mosaic (Default 26px/6px Pixelate Brush + Blur Rect)
        let mst = AnnotationStyle::default_for_tool(AnnotationTool::Mosaic);
        all_items.push(AnnotationItem::new(
            mst,
            AnnotationGeometry::Mosaic {
                strokes: vec![Vec2::new(540.0, 155.0), Vec2::new(670.0, 155.0)],
                brush_radius: 13.0,
                block_size: 6,
            },
        ));
        all_items.push(AnnotationItem::new(
            mst,
            AnnotationGeometry::RedactRect {
                min: Vec2::new(540.0, 195.0),
                max: Vec2::new(685.0, 245.0),
                effect: MosaicEffect::Blur,
                block_size: 6,
                sigma: 4.5,
            },
        ));
        // 9. Text (Default White+Red Outline + Glow + 3D + Plain)
        all_items.push(AnnotationItem::new(
            AnnotationStyle::default_for_tool(AnnotationTool::Text),
            AnnotationGeometry::Text {
                origin: Vec2::new(26.0, 215.0),
                content: "默认红描边 Default".into(),
                max_width: None,
                bold: true,
            },
        ));
        let mut t_glow = AnnotationStyle::default_for_tool(AnnotationTool::Text);
        t_glow.text_effect = TextEffect::Glow;
        t_glow.outline_width = 0.0;
        t_glow.outline_color = Rgba8::rgb(6, 182, 212);
        all_items.push(AnnotationItem::new(
            t_glow,
            AnnotationGeometry::Text {
                origin: Vec2::new(26.0, 260.0),
                content: "Glow Neon 外发光".into(),
                max_width: None,
                bold: true,
            },
        ));
        let mut t_3d = AnnotationStyle::default_for_tool(AnnotationTool::Text);
        t_3d.text_effect = TextEffect::Emboss3d;
        all_items.push(AnnotationItem::new(
            t_3d,
            AnnotationGeometry::Text {
                origin: Vec2::new(265.0, 215.0),
                content: "3D Emboss 立体".into(),
                max_width: None,
                bold: true,
            },
        ));
        let mut t_plain = AnnotationStyle::default_for_tool(AnnotationTool::Text);
        t_plain.text_effect = TextEffect::None;
        t_plain.outline_width = 0.0;
        all_items.push(AnnotationItem::new(
            t_plain,
            AnnotationGeometry::Text {
                origin: Vec2::new(265.0, 260.0),
                content: "Plain 无边框".into(),
                max_width: None,
                bold: true,
            },
        ));

        // Add an opaque vector over an earlier bitmap. Both renderers must paint
        // the vector last, even when the bitmap cache is warm.
        let cover = Rgba8::rgb(39, 174, 96);
        all_items.push(AnnotationItem::new(
            AnnotationStyle::default_for_tool(AnnotationTool::StepNumber),
            AnnotationGeometry::StepNumber {
                center: Vec2::new(602., 285.),
                number: 8,
                radius: 18.,
            },
        ));
        let mut cover_style = AnnotationStyle::default_for_tool(AnnotationTool::Rect);
        cover_style.set_fill_mode(ShapeFillMode::Filled);
        cover_style.color = cover;
        cover_style.fill_color = cover;
        cover_style.opacity = 1.;
        all_items.push(AnnotationItem::new(
            cover_style,
            AnnotationGeometry::Rect {
                min: Vec2::new(575., 280.),
                max: Vec2::new(630., 290.),
                corner_radius: 0.,
            },
        ));
        let (selection, scale, exported_frame) = cx.update(|cx| {
            let sess = snip.read(cx).active_session().expect("session");
            sess.update(cx, |s, cx| {
                s.set_active_tool(None);
                s.annotations.clear();
                for item in all_items.clone() {
                    s.annotations.push_item(item);
                }
                cx.notify();
            });
            let s = sess.read(cx);
            let sel = s.selection.expect("sel");
            let disp_refs: Vec<_> = s.displays.values().collect();
            let (cropped, scale) =
                OffscreenCompositor::crop_displays(&disp_refs, sel).expect("crop for parity");
            let scaled: Vec<_> = s
                .annotations
                .items
                .iter()
                .map(|i| i.scaled(scale))
                .collect();
            (
                sel,
                scale,
                OffscreenCompositor::composite_with_scale(&cropped, &scaled, scale)
                    .expect("composite parity"),
            )
        });
        sleep_ms(cx, 220).await;
        let preview_path = out_dir.join("18_all_12_tools_live_matrix.png");
        capture_region_png(platform, selection, &preview_path)?;
        let preview =
            pinpaste_render::codec::decode_image_file(&preview_path).map_err(|e| e.to_string())?;
        if (preview.width, preview.height) != (exported_frame.width, exported_frame.height) {
            return Err("Preview and export dimensions differ".into());
        }
        let probe =
            |frame: &BgraFrame| frame.pixel_at((602. * scale) as u32, (285. * scale) as u32);
        let live = probe(&preview).ok_or("Missing overlap probe")?;
        if probe(&exported_frame) != Some(cover) || live.g < 140 || live.r > 100 || live.b > 140 {
            return Err(format!(
                "Unexpected foreground order: preview {live:?}, export {:?}",
                probe(&exported_frame)
            ));
        }
        println!(
            "Verified foreground overlap and dimensions: {}x{}",
            preview.width, preview.height
        );
        let parity_png = encode_frame(&exported_frame, OutputImageFormat::Png, 95)
            .map_err(|e| format!("encode parity: {e}"))?;
        let parity_path = out_dir.join("18b_all_12_tools_export_parity.png");
        std::fs::write(&parity_path, parity_png).map_err(|e| format!("write parity: {e}"))?;
        println!("CAPTURED: {}", parity_path.display());
    }

    // Switch back to Rect + Light theme while snipping and capture pro toolbar in Light mode!
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolRect), cx);
    });
    cx.update(|cx| {
        config_store.update(cx, |s, cx| {
            s.config.general.theme = ThemeMode::Light;
            cx.notify();
        });
    });
    sleep_ms(cx, 200).await;
    capture_region_png(
        platform,
        LogicalRect::new(260.0, 620.0, 840.0, 135.0),
        &out_dir.join("11_snip_icon_toolbar_light.png"),
    )?;

    // 2h. Toolbar placement QA: centered narrow selection, left-edge squeeze, and fullscreen bottom-center!
    cx.update(|cx| {
        config_store.update(cx, |s, cx| {
            s.config.general.theme = ThemeMode::Dark;
            cx.notify();
        });
    });
    // 2h-1: Narrow 478x255 selection in screen center with Mosaic sub-toolbar -> BOTH rows dead-center!
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            s.select_rect(LogicalRect::new(720.0, 320.0, 478.0, 255.0));
            cx.notify();
        });
    });
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolMosaic), cx);
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(560.0, 290.0, 800.0, 390.0),
        &out_dir.join("10n_toolbar_centered_narrow_sel.png"),
    )?;

    // 2h-2: Left-edge selection (x=12..220) -> primary & sub-toolbar gently squeeze flush left (8px)!
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.select_rect(LogicalRect::new(12.0, 320.0, 210.0, 180.0));
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(0.0, 290.0, 720.0, 320.0),
        &out_dir.join("10o_toolbar_left_edge_clamped.png"),
    )?;

    // 2h-3: Fullscreen selection -> centered floating bottom bar (16px inside bottom) + upward color picker!
    let mon_bounds = cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        let s = sess.read(cx);
        s.displays
            .values()
            .find(|d| d.monitor.is_primary)
            .map(|d| d.monitor.logical_bounds)
            .unwrap()
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.select_rect(mon_bounds);
            cx.notify();
        });
    });
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolText), cx);
    });
    let _ = cx.update_window(ov0.into(), |view, _, cx| {
        let v = view.downcast::<SnipOverlayView>().unwrap();
        v.update(cx, |ov, cx| {
            ov.open_color_picker_for_target(ColorTarget::Outline, cx);
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(
            (mon_bounds.width * 0.5 - 420.0).max(0.0),
            (mon_bounds.height - 440.0).max(0.0),
            840.0,
            440.0,
        ),
        &out_dir.join("10p_toolbar_fullscreen_bottom_centered.png"),
    )?;

    // 2h-3b: Bottom-of-screen selection (`ToolbarVAnchor::Above`) + open HSV Color Picker popover ->
    // verify the toolbar stays anchored 8px above the selection and NEVER jumps or clips!
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.select_rect(LogicalRect::new(
                (mon_bounds.width * 0.5 - 260.0).max(16.0),
                (mon_bounds.height - 220.0).max(120.0),
                520.0,
                200.0,
            ));
            cx.notify();
        });
    });
    let _ = cx.update_window(ov0.into(), |view, _, cx| {
        let v = view.downcast::<SnipOverlayView>().unwrap();
        v.update(cx, |ov, cx| {
            ov.open_color_picker_for_target(ColorTarget::Outline, cx);
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(
            (mon_bounds.width * 0.5 - 420.0).max(0.0),
            (mon_bounds.height - 640.0).max(0.0),
            840.0,
            620.0,
        ),
        &out_dir.join("10p2_toolbar_above_color_picker.png"),
    )?;
    let _ = cx.update_window(ov0.into(), |view, _, cx| {
        let v = view.downcast::<SnipOverlayView>().unwrap();
        v.update(cx, |ov, cx| {
            ov.open_color_picker_for_target(ColorTarget::Stroke, cx);
        });
    });

    // 2h-4: Real interactive Rect post-draw workflow: draw default Red Hollow Rect via begin_drag ->
    // update_drag -> finish_drag, stay in Rect tool, and immediately apply StrokeAndFill + Dashed +
    // 3px White Outline + 14px Radius + 10° Rotation -> verify live canvas updates immediately!
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolRect), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            s.select_rect(LogicalRect::new(620.0, 260.0, 560.0, 320.0));
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::Rect);
            s.begin_drag(LogicalPoint::new(760.0, 330.0));
            s.update_drag(LogicalPoint::new(1040.0, 510.0));
            s.finish_drag();
            // Immediately tweak styles WITHOUT switching to Select tool!
            s.update_active_style(|st| {
                st.set_fill_mode(ShapeFillMode::StrokeAndFill);
                st.stroke_width = 5.0;
                st.stroke_align = StrokeAlign::Outside;
                st.stroke_dash = StrokeDash::Dashed;
                st.corner_radius = 14.0;
                st.outline_width = 3.0;
                st.outline_color = Rgba8::rgb(255, 255, 255);
            });
            s.set_selected_rotation_deg(8.0);
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(500.0, 240.0, 820.0, 480.0),
        &out_dir.join("10q_rect_post_draw_live_restyle.png"),
    )?;

    // 2h-5: Side-by-side matrix of Inner / Dual (Both Sides) / Outer decorative borders across
    // Hollow Solid, Hollow Dashed (phase-locked 1:1!), and Filled shapes + live toolbar icons!
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            s.annotations.selected_id = None;
            s.select_rect(LogicalRect::new(540.0, 180.0, 680.0, 430.0));
            let aligns = [
                StrokeAlign::Inside,
                StrokeAlign::Center,
                StrokeAlign::Outside,
            ];
            let rows = [
                (ShapeFillMode::Hollow, StrokeDash::Solid, 30.0),
                (ShapeFillMode::Hollow, StrokeDash::Dashed, 165.0),
                (ShapeFillMode::Filled, StrokeDash::Solid, 300.0),
            ];
            for (fill_mode, dash, y0) in rows {
                for (col, align) in aligns.into_iter().enumerate() {
                    let x0 = 45.0 + col as f32 * 210.0;
                    let mut st = AnnotationStyle::default_for_tool(AnnotationTool::Rect);
                    st.set_fill_mode(fill_mode);
                    st.stroke_width = 4.0;
                    st.stroke_align = align;
                    st.stroke_dash = dash;
                    st.corner_radius = 10.0;
                    st.outline_width = 3.0;
                    st.outline_color = Rgba8::rgb(255, 255, 255);
                    s.annotations.push_item(AnnotationItem::new(
                        st,
                        AnnotationGeometry::Rect {
                            min: Vec2::new(x0, y0),
                            max: Vec2::new(x0 + 170.0, y0 + 96.0),
                            corner_radius: 10.0,
                        },
                    ));
                }
            }
            // Show active Dual Border state in the toolbar right below!
            let mut tb_st = AnnotationStyle::default_for_tool(AnnotationTool::Rect);
            tb_st.stroke_align = StrokeAlign::Center;
            tb_st.outline_width = 3.0;
            tb_st.outline_color = Rgba8::rgb(255, 255, 255);
            s.current_style = tb_st;
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(470.0, 160.0, 820.0, 620.0),
        &out_dir.join("10r_rect_inner_dual_outer_borders.png"),
    )?;

    // 2h-6: Exact user scenario — Hollow Rect with 2px Outer Border rotated to -15°!
    // Verifies ONLY 2 active color targets ([Stroke][Outline], NO Fill!) and `-15°` signed rotation!
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            s.select_rect(LogicalRect::new(620.0, 240.0, 560.0, 320.0));
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::Rect);
            s.begin_drag(LogicalPoint::new(770.0, 310.0));
            s.update_drag(LogicalPoint::new(1030.0, 490.0));
            s.finish_drag();
            s.update_active_style(|st| {
                st.set_fill_mode(ShapeFillMode::Hollow);
                st.stroke_width = 3.0;
                st.stroke_align = StrokeAlign::Outside;
                st.outline_width = 2.0;
                st.outline_color = Rgba8::rgb(255, 255, 255);
            });
            s.set_selected_rotation_deg(-15.0);
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(500.0, 220.0, 820.0, 480.0),
        &out_dir.join("10s_hollow_rect_two_color_targets_neg_rot.png"),
    )?;

    // 2h-7: Verify all 5 latest fixes live:
    // (1) CornerRadius=0px + thick 8px OutlineWidth working seamlessly together,
    // (2) Razor-tight 2-row sub-toolbar with ZERO dead right void,
    // (3) Crisp 3-bar Dashed icon,
    // (4) Photoshop outer-corner rotation indicator hovering outside SE corner,
    // (5) 8 always-visible selection resize handles even while Rect tool is active!
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            s.select_rect(LogicalRect::new(620.0, 240.0, 560.0, 320.0));
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::Rect);
            s.begin_drag(LogicalPoint::new(770.0, 320.0));
            s.update_drag(LogicalPoint::new(1030.0, 470.0));
            s.finish_drag();
            s.update_active_style(|st| {
                st.set_fill_mode(ShapeFillMode::Hollow);
                st.stroke_width = 3.0;
                st.stroke_align = StrokeAlign::Center;
                st.corner_radius = 0.0;
                st.outline_width = 8.0;
                st.outline_color = Rgba8::rgb(255, 255, 255);
            });
            // Place cursor 15px outside the SE corner handle so the Photoshop corner-rotate indicator appears!
            if let Some(item) = s.annotations.items.last()
                && let Some(ind) = item.corner_rotate_indicator_pos(
                    pinpaste_core::geometry::ResizeHandle::SouthEast,
                    4.0,
                )
            {
                s.cursor_pos = LogicalPoint::new(620.0 + ind.x, 240.0 + ind.y);
            }
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 220.0, 760.0, 490.0),
        &out_dir.join("10t_corner_rotate_and_tight_toolbar.png"),
    )?;

    // 2i. Complete remaining-tools GPU toolbar & rendering audit (Ellipse, Arrow, Polyline,
    // Brush/Highlighter, StepNumber White+Red, Mosaic Selected, Plain Text corner-rotate!)
    // 19a: Ellipse (Filled + Dual Border -> ONLY [Fill][Outline], stroke width cleanly hidden!)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolEllipse), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            s.select_rect(LogicalRect::new(620.0, 240.0, 560.0, 260.0));
            s.begin_drag(LogicalPoint::new(780.0, 290.0));
            s.update_drag(LogicalPoint::new(1020.0, 440.0));
            s.finish_drag();
            s.update_active_style(|st| {
                st.set_fill_mode(ShapeFillMode::Filled);
                st.stroke_align = StrokeAlign::Center;
                st.outline_width = 3.0;
                st.outline_color = Rgba8::rgb(255, 255, 255);
            });
            cx.notify();
        });
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 225.0, 760.0, 420.0),
        &out_dir.join("19a_tool_ellipse_filled_dual.png"),
    )?;

    // 19b: Arrow (Single + Dashed + 2px Outline -> crisp 2-row toolbar + phase-locked dashed arrow)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolArrow), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            s.begin_drag(LogicalPoint::new(720.0, 420.0));
            s.update_drag(LogicalPoint::new(1060.0, 300.0));
            s.finish_drag();
            s.update_active_style(|st| {
                st.arrow_style = ArrowStyle::Single;
                st.stroke_dash = StrokeDash::Dashed;
                st.stroke_width = 4.0;
                st.outline_width = 2.5;
                st.outline_color = Rgba8::rgb(255, 255, 255);
            });
            cx.notify();
        });
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 225.0, 760.0, 420.0),
        &out_dir.join("19b_tool_arrow_dashed_outline.png"),
    )?;

    // 19c: Polyline (Selected with vertex handles + Dashed + 2px Outline)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolLine), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            let mut st = AnnotationStyle::default_for_tool(AnnotationTool::Polyline);
            st.stroke_dash = StrokeDash::Dashed;
            st.stroke_width = 4.0;
            st.outline_width = 2.0;
            st.outline_color = Rgba8::rgb(255, 255, 255);
            let id = s.annotations.push_item(AnnotationItem::new(
                st,
                AnnotationGeometry::Polyline {
                    points: vec![
                        Vec2::new(80.0, 190.0),
                        Vec2::new(220.0, 70.0),
                        Vec2::new(360.0, 175.0),
                        Vec2::new(480.0, 80.0),
                    ],
                },
            ));
            s.annotations.selected_id = Some(id);
            s.current_style = st;
            cx.notify();
        });
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 225.0, 760.0, 420.0),
        &out_dir.join("19c_tool_polyline_selected.png"),
    )?;

    // 19d: Brush & Highlighter (Select a Brush stroke with 2px outline -> inspect selected Brush bar)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolBrush), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            let mut st = AnnotationStyle::default_for_tool(AnnotationTool::Brush);
            st.color = Rgba8::rgb(236, 72, 153);
            st.stroke_width = 7.0;
            st.outline_width = 2.0;
            st.outline_color = Rgba8::rgb(255, 255, 255);
            let pts: Vec<pinpaste_core::annotation::StrokePoint> = (0..24)
                .map(|i| {
                    let t = i as f32 / 23.0;
                    pinpaste_core::annotation::StrokePoint {
                        pos: Vec2::new(
                            90.0 + t * 380.0,
                            130.0 + (t * std::f32::consts::TAU).sin() * 45.0,
                        ),
                        pressure: 1.0,
                    }
                })
                .collect();
            let id = s.annotations.push_item(AnnotationItem::new(
                st,
                AnnotationGeometry::Freehand {
                    points: pts,
                    is_highlighter: false,
                },
            ));
            s.set_active_tool(Some(AnnotationTool::Select));
            s.annotations.selected_id = Some(id);
            s.current_style = st;
            cx.notify();
        });
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 225.0, 760.0, 420.0),
        &out_dir.join("19d_tool_brush_selected.png"),
    )?;

    // 19e: StepNumber (Red badge with 2px ring + White badge with auto-contrasting dark digit + 0px ring!)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolStepNumber), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            s.step_counter = 1;
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::StepNumber);
            s.begin_drag(LogicalPoint::new(780.0, 370.0));
            // Switch to Pure White badge with 0px ring for badge #2 -> must NOT mutate #1!
            s.update_active_style(|st| {
                st.color = Rgba8::rgb(255, 255, 255);
                st.outline_width = 0.0;
                st.font_size = 24.0;
            });
            s.begin_drag(LogicalPoint::new(900.0, 370.0));
            // Switch to Blue badge with 3px white ring for badge #3
            s.update_active_style(|st| {
                st.color = Rgba8::rgb(59, 130, 246);
                st.outline_width = 3.0;
                st.outline_color = Rgba8::rgb(255, 255, 255);
                st.font_size = 24.0;
            });
            s.begin_drag(LogicalPoint::new(1020.0, 370.0));
            cx.notify();
        });
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 225.0, 760.0, 420.0),
        &out_dir.join("19e_tool_step_number_white_and_red.png"),
    )?;

    // 19f: Mosaic (Selected Mosaic Rect in `Select` tool + Mosaic bar)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolMosaic), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::Mosaic);
            s.current_style.mosaic_shape = pinpaste_core::annotation::MosaicShape::Rect;
            s.begin_drag(LogicalPoint::new(740.0, 300.0));
            s.update_drag(LogicalPoint::new(1060.0, 440.0));
            s.finish_drag();
            s.set_active_tool(Some(AnnotationTool::Select));
            if let Some(id) = s.annotations.items.last().map(|i| i.id) {
                s.annotations.selected_id = Some(id);
                s.current_style = s.annotations.items.last().unwrap().style;
            }
            cx.notify();
        });
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 225.0, 760.0, 420.0),
        &out_dir.join("19f_tool_mosaic_rect_selected.png"),
    )?;

    // 19g: Plain unrotated Text selected with SE outer-corner rotation indicator + single-target collapsed bar
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolText), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            let mut st = AnnotationStyle::default_for_tool(AnnotationTool::Text);
            st.text_effect = pinpaste_core::annotation::TextEffect::None;
            st.outline_width = 0.0;
            st.font_size = 24.0;
            let id = s.annotations.push_item(AnnotationItem::new(
                st,
                AnnotationGeometry::Text {
                    origin: Vec2::new(160.0, 110.0),
                    content: "Plain Text Rotate".into(),
                    max_width: None,
                    bold: true,
                },
            ));
            s.annotations.selected_id = Some(id);
            s.current_style = st;
            if let Some(item) = s.annotations.items.last()
                && let Some(ind) = item.corner_rotate_indicator_pos(
                    pinpaste_core::geometry::ResizeHandle::SouthEast,
                    4.0,
                )
            {
                s.cursor_pos = LogicalPoint::new(620.0 + ind.x, 240.0 + ind.y);
            }
            cx.notify();
        });
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 225.0, 760.0, 420.0),
        &out_dir.join("19g_tool_plain_text_corner_rotate.png"),
    )?;

    // 19h: New default Rect (2px red + 1px dual white border + 2px radius) + 2-digit StepNumbers (10,11,12,20,88,99)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolRect), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            let rect_st = AnnotationStyle::default_for_tool(AnnotationTool::Rect);
            s.current_style = rect_st;
            // Draw default Rect on left
            s.begin_drag(LogicalPoint::new(660.0, 300.0));
            s.update_drag(LogicalPoint::new(820.0, 410.0));
            s.finish_drag();
            let rect_id = s.annotations.selected_id;
            // Add 1-digit and 2-digit StepNumber badges on right (Blue & Red) to prove 0.00px GPU centering
            for (idx, (num, col, ow)) in [
                (1u32, Rgba8::rgb(239, 68, 68), 2.0_f32),
                (10, Rgba8::rgb(59, 130, 246), 0.0),
                (11, Rgba8::rgb(59, 130, 246), 0.0),
                (12, Rgba8::rgb(59, 130, 246), 2.0),
                (20, Rgba8::rgb(239, 68, 68), 0.0),
                (47, Rgba8::rgb(34, 197, 94), 2.0),
                (88, Rgba8::rgb(168, 85, 247), 0.0),
                (99, Rgba8::rgb(255, 255, 255), 0.0),
            ]
            .into_iter()
            .enumerate()
            {
                let mut st = AnnotationStyle::default_for_tool(AnnotationTool::StepNumber);
                st.color = col;
                st.outline_width = ow;
                st.font_size = 24.0;
                let col_i = (idx % 4) as f32;
                let row_i = (idx / 4) as f32;
                let center = Vec2::new(260.0 + col_i * 68.0, 92.0 + row_i * 68.0);
                s.annotations.push_item(AnnotationItem::new(
                    st,
                    AnnotationGeometry::StepNumber {
                        center,
                        number: num,
                        radius: pinpaste_core::annotation::step_badge_radius(st.font_size),
                    },
                ));
            }
            s.annotations.selected_id = rect_id;
            s.current_style = rect_st;
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 225.0, 760.0, 420.0),
        &out_dir.join("19h_default_rect_and_2digit_badges.png"),
    )?;

    // 19i: Render exact Retina 2x native hardware NSCursor reticle bitmaps onto a dark/light verification strip
    {
        use pinpaste_platform::window_ext::{CursorReticleSpec, render_reticle_rgba};
        let specs = [
            CursorReticleSpec {
                diameter_px: 26,
                ring_rgb: 0xF4F4F5,
                fill_rgba: 0xFFFFFF18,
                show_center_cross: true,
            },
            CursorReticleSpec {
                diameter_px: 30,
                ring_rgb: 0xEF4444,
                fill_rgba: 0xEF444424,
                show_center_cross: true,
            },
            CursorReticleSpec {
                diameter_px: 20,
                ring_rgb: 0xF87171,
                fill_rgba: 0xEF44441A,
                show_center_cross: true,
            },
            CursorReticleSpec {
                diameter_px: 38,
                ring_rgb: 0x3B82F6,
                fill_rgba: 0x3B82F624,
                show_center_cross: true,
            },
        ];
        let w = 440u32;
        let h = 160u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            let bg = if y < h / 2 { 24u8 } else { 242u8 };
            for x in 0..w {
                let off = ((y * w + x) * 4) as usize;
                rgba[off] = bg;
                rgba[off + 1] = bg;
                rgba[off + 2] = bg;
                rgba[off + 3] = 255;
            }
        }
        for (i, spec) in specs.into_iter().enumerate() {
            let (_, phys_side, sprite) = render_reticle_rgba(spec, 2);
            let cx_p = (55 + i as u32 * 110) as i32;
            for &cy_p in &[40i32, 120i32] {
                let ox = cx_p - (phys_side as i32 / 2);
                let oy = cy_p - (phys_side as i32 / 2);
                for sy in 0..phys_side {
                    for sx in 0..phys_side {
                        let dx = ox + sx as i32;
                        let dy = oy + sy as i32;
                        if dx < 0 || dy < 0 || dx >= w as i32 || dy >= h as i32 {
                            continue;
                        }
                        let s = ((sy * phys_side + sx) * 4) as usize;
                        let sa = sprite[s + 3] as f32 / 255.0;
                        if sa <= 0.001 {
                            continue;
                        }
                        let d = ((dy as u32 * w + dx as u32) * 4) as usize;
                        let inv = 1.0 - sa;
                        // `sprite` is premultiplied RGBA
                        rgba[d] = (sprite[s] as f32 + rgba[d] as f32 * inv).min(255.0) as u8;
                        rgba[d + 1] =
                            (sprite[s + 1] as f32 + rgba[d + 1] as f32 * inv).min(255.0) as u8;
                        rgba[d + 2] =
                            (sprite[s + 2] as f32 + rgba[d + 2] as f32 * inv).min(255.0) as u8;
                    }
                }
            }
        }
        let frame = BgraFrame::from_rgba(w, h, &rgba);
        let png = pinpaste_render::codec::encode_frame(
            &frame,
            pinpaste_core::config::OutputImageFormat::Png,
            90,
        )
        .map_err(|e| e.to_string())?;
        let path = out_dir.join("19i_native_reticle_cursors_2x.png");
        std::fs::write(&path, png).map_err(|e| e.to_string())?;
        println!("CAPTURED: {}", path.display());
    }

    // 19j: New default Arrow (5px red tapered + 1px white outline) + default Ellipse (4px red + 1px dual white)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolArrow), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            let arrow_st = AnnotationStyle::default_for_tool(AnnotationTool::Arrow);
            let ellipse_st = AnnotationStyle::default_for_tool(AnnotationTool::Ellipse);
            s.set_active_tool(Some(AnnotationTool::Ellipse));
            s.current_style = ellipse_st;
            s.begin_drag(LogicalPoint::new(920.0, 290.0));
            s.update_drag(LogicalPoint::new(1120.0, 410.0));
            s.finish_drag();
            s.set_active_tool(Some(AnnotationTool::Arrow));
            s.current_style = arrow_st;
            s.begin_drag(LogicalPoint::new(660.0, 390.0));
            s.update_drag(LogicalPoint::new(870.0, 340.0));
            s.finish_drag();
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 225.0, 760.0, 420.0),
        &out_dir.join("19j_default_arrow_and_ellipse.png"),
    )?;

    // 19k: Idle selection (`active_tool = None`) showing compact 1-line `#snip-toolbar-guide` capsule
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.clear();
            s.set_active_tool(None);
            cx.notify();
        });
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 470.0, 760.0, 140.0),
        &out_dir.join("19k_guide_idle_selection.png"),
    )?;

    // 19l: Polyline idle (before placing vertices) — verify Row 2 `polyline_idle_hint` stays <= Row 1 width
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolLine), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::Polyline);
            cx.notify();
        });
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 470.0, 760.0, 175.0),
        &out_dir.join("19l_guide_polyline_idle.png"),
    )?;

    // 19m & 19n: Polyline actively building multi-vertex path (3 placed anchor vertices + rubber-band
    // segment to 4th hover point + green `[✓ Finish]` button + hint in ZhCn and EnUs)
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            // Click 1
            s.begin_drag(LogicalPoint::new(690.0, 410.0));
            s.finish_drag();
            // Click 2
            s.update_hover(LogicalPoint::new(820.0, 300.0));
            s.begin_drag(LogicalPoint::new(820.0, 300.0));
            s.finish_drag();
            // Click 3
            s.update_hover(LogicalPoint::new(960.0, 405.0));
            s.begin_drag(LogicalPoint::new(960.0, 405.0));
            s.finish_drag();
            // Hover 4th live preview endpoint
            s.update_hover(LogicalPoint::new(1110.0, 315.0));
            assert!(s.polyline_building, "Polyline must remain in building mode");
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 225.0, 760.0, 420.0),
        &out_dir.join("19m_guide_polyline_building_zh.png"),
    )?;

    // Check English locale width budget on active Polyline building too!
    cx.update(|cx| {
        config_store.update(cx, |s, cx| {
            s.config.general.locale = Locale::en_us();
            s.strings = Strings::for_locale(&Locale::en_us());
            cx.notify();
        });
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 470.0, 760.0, 175.0),
        &out_dir.join("19n_guide_polyline_building_en.png"),
    )?;
    // Restore ZhCn and finish the active polyline cleanly via `finish_active_polyline`
    cx.update(|cx| {
        config_store.update(cx, |s, cx| {
            s.config.general.locale = Locale::zh_cn();
            s.strings = Strings::for_locale(&Locale::zh_cn());
            cx.notify();
        });
    });
    let _ = cx.update_window(ov0.into(), |view, _, cx| {
        let v = view.downcast::<SnipOverlayView>().unwrap();
        v.update(cx, |ov, cx| ov.finish_active_polyline(cx));
    });

    // 19o: Text idle (before clicking canvas) + 19p: Eraser guide capsule
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolText), cx);
    });
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            s.annotations.selected_id = None;
            s.current_style = AnnotationStyle::default_for_tool(AnnotationTool::Text);
            cx.notify();
        });
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 470.0, 760.0, 175.0),
        &out_dir.join("19o_guide_text_idle.png"),
    )?;

    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolEraser), cx);
    });
    sleep_ms(cx, 160).await;
    capture_region_png(
        platform,
        LogicalRect::new(520.0, 470.0, 760.0, 140.0),
        &out_dir.join("19p_guide_eraser.png"),
    )?;

    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(CancelSnip), cx);
    });
    cx.update(|cx| {
        config_store.update(cx, |s, cx| {
            s.config.general.theme = ThemeMode::Dark;
            cx.notify();
        });
    });
    sleep_ms(cx, 250).await;

    // 3. Pin Re-Annotation Mode + Floating Right-Click Context Menu
    let base = BgraFrame::from_rgba(480, 300, &vec![45u8; 480 * 300 * 4]);
    let pin_rect = LogicalRect::new(300.0, 220.0, 480.0, 300.0);
    cx.update(|cx| {
        PinManager::spawn_pin(
            pins.clone(),
            PinContent::Image {
                source: ImageStorage::InMemory(Arc::new(base)),
                width: 480,
                height: 300,
                source_scale: 1.0,
                annotations: AnnotationLayer::default(),
            },
            pin_rect,
            None,
            cx,
        );
    });
    sleep_ms(cx, 350).await;
    let (pin_id, pin_handle) = cx.update(|cx| pins.read(cx).open_handles()[0]);
    let _ = cx.update_window(pin_handle.into(), |_, w, cx| {
        w.dispatch_action(Box::new(TogglePinAnnotate), cx);
    });
    let pin_ent = cx
        .update_window(pin_handle.into(), |view, _, cx| {
            let v = view.downcast::<pinpaste_ui::pin::PinWindowView>().unwrap();
            v.read(cx).pin_entity()
        })
        .ok();
    if let Some(pe) = pin_ent {
        cx.update(|cx| {
            pe.update(cx, |p, cx| {
                p.annotations.push_item(AnnotationItem {
                    id: AnnotationId(0),
                    style: AnnotationStyle::default(),
                    geometry: AnnotationGeometry::StepNumber {
                        center: Vec2::new(140.0, 120.0),
                        number: 1,
                        radius: 16.0,
                    },
                    z_index: 0,
                    rotation_rad: 0.0,
                });
                cx.notify();
            });
        });
    }
    sleep_ms(cx, 200).await;
    capture_region_png(
        platform,
        LogicalRect::new(290.0, 210.0, 500.0, 320.0),
        &out_dir.join("12_pin_annotate_bar.png"),
    )?;

    // Open Pin Right-Click Context Menu beside the pin and capture FULL menu height (Dark & Light)!
    cx.update(|cx| {
        PinManager::open_context_menu(pins.clone(), pin_id, LogicalPoint::new(820.0, 220.0), cx);
    });
    sleep_ms(cx, 300).await;
    capture_region_png(
        platform,
        LogicalRect::new(812.0, 212.0, 256.0, 536.0),
        &out_dir.join("13_pin_context_menu_dark.png"),
    )?;
    cx.update(|cx| {
        config_store.update(cx, |s, cx| {
            s.config.general.theme = ThemeMode::Light;
            cx.notify();
        });
    });
    sleep_ms(cx, 200).await;
    capture_region_png(
        platform,
        LogicalRect::new(812.0, 212.0, 256.0, 536.0),
        &out_dir.join("13b_pin_context_menu_light.png"),
    )?;
    cx.update(|cx| {
        config_store.update(cx, |s, cx| {
            s.config.general.theme = ThemeMode::Dark;
            cx.notify();
        });
        PinManager::close_pin(pins.clone(), pin_id, cx);
    });
    sleep_ms(cx, 200).await;

    // 3b. Rich HTML Pin + Color Swatch Pin visual check
    cx.update(|cx| {
        let html = "<h2>PinPaste Rich Text Pin</h2><p>Supports <b>bold</b>, <i>italic</i>, and <code>inline_code</code> wrapping.</p><ul><li>Multi-monitor HiDPI precision</li><li>Press Space to annotate</li></ul>";
        let doc = pinpaste_core::rich_text::RichDocument::from_html(html);
        PinManager::spawn_pin(
            pins.clone(),
            PinContent::RichHtml {
                raw_html: html.into(),
                document: doc,
            },
            LogicalRect::new(300.0, 220.0, 360.0, 200.0),
            None,
            cx,
        );
        PinManager::spawn_pin(
            pins.clone(),
            PinContent::ColorSwatch {
                color: Rgba8::rgb(14, 165, 233),
                source_text: "#0EA5E9".into(),
            },
            LogicalRect::new(680.0, 220.0, 220.0, 120.0),
            None,
            cx,
        );
    });
    sleep_ms(cx, 350).await;
    capture_region_png(
        platform,
        LogicalRect::new(290.0, 210.0, 620.0, 220.0),
        &out_dir.join("16_rich_html_and_color_pins.png"),
    )?;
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
    sleep_ms(cx, 200).await;

    // 4. Permission Dialog + Toast HUD
    cx.update(|cx| {
        AppStore::open_or_focus_permission_dialog(cx);
        ToastManager::show(
            ToastMessage {
                kind: ToastKind::Success,
                title: "OCR text copied (13)".into(),
                detail: Some("PinPaste 2026 offline Vision OCR".into()),
                swatch: None,
                duration_ms: 4000,
            },
            cx,
        );
    });
    sleep_ms(cx, 350).await;

    let perm_handle = cx
        .update(|cx| cx.global::<AppStore>().permission_window)
        .ok_or("permission window did not open")?;
    let perm_rect = {
        let ext = Arc::clone(&platform.window_ext);
        let mut r = None;
        gpui_compat::apply_native_window_op_async(perm_handle.into(), cx, |raw| {
            r = ext.window_frame_global(raw).ok();
        });
        r.ok_or("permission frame unavailable")?
    };
    capture_region_png(
        platform,
        perm_rect,
        &out_dir.join("14_permission_dialog.png"),
    )?;

    #[cfg(target_os = "macos")]
    {
        if let Some((toast_rect, _)) =
            pinpaste_platform::macos::list_onscreen_windows_with_layer_for_pid(std::process::id())
                .into_iter()
                .find(|(_, l)| *l == pinpaste_platform::macos::NS_TOAST_WINDOW_LEVEL as i32)
        {
            capture_region_png(platform, toast_rect, &out_dir.join("15_toast_hud.png"))?;
        }
    }

    cx.update(|cx| {
        ToastManager::dismiss(cx);
        if let Some(h) = cx.update_global::<AppStore, _>(|s, _| s.permission_window.take()) {
            gpui_compat::close_windows_deferred(vec![h.into()], cx);
        }
    });
    sleep_ms(cx, 150).await;

    // Touch AnnotationTool so imports stay warning-free.
    let _ = AnnotationTool::Select;
    Ok(())
}
