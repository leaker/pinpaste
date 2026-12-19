//! Visual QA audit harness: renders EVERY PinPaste UI screen on the real GPUI GPU pipeline
//! and captures cropped PNG screenshots to `/tmp/pinpaste_visual_audit/` for pixel inspection.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext, AsyncApp, BorrowAppContext};
use pinpaste_core::annotation::{
    AnnotationGeometry, AnnotationId, AnnotationItem, AnnotationLayer, AnnotationStyle,
    AnnotationTool, ArrowStyle, MosaicEffect, ShapeFillMode, StrokeAlign, StrokeDash,
    TextBackground,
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
    CancelSnip, SelectToolArrow, SelectToolMosaic, SelectToolRect, SelectToolSpotlight,
    SelectToolText, TogglePinAnnotate, register_default_keybindings,
};
use pinpaste_ui::gpui_compat;
use pinpaste_ui::settings::settings_window::SettingsTab;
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
    let mon = monitors
        .iter()
        .find(|m| m.is_primary)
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

        let out_dir = PathBuf::from("/tmp/pinpaste_visual_audit");
        let _ = std::fs::remove_dir_all(&out_dir);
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

async fn capture_all(
    cx: &mut AsyncApp,
    platform: &Arc<PlatformBundle>,
    config_store: &gpui::Entity<ConfigStore>,
    snip: &gpui::Entity<SnipCoordinator>,
    pins: &gpui::Entity<PinManager>,
    out_dir: &std::path::Path,
) -> Result<(), String> {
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
        if let Some(h) = cx.update_global::<AppStore, _>(|s, _| s.settings_window.take()) {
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

    let ov0 = cx.update(|cx| snip.read(cx).overlay_windows()[0]);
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
        LogicalRect::new(490.0, 390.0, 230.0, 270.0),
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
            });
            // Dual-color Inside Stroke+Fill rounded rect
            let mut dual_style = AnnotationStyle {
                color: Rgba8::rgb(239, 68, 68),
                fill_color: Rgba8::rgb(24, 24, 27),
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
            });
            // Tapered emphasis arrow
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: AnnotationStyle {
                    color: Rgba8::rgb(249, 115, 22),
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
        LogicalRect::new(240.0, 210.0, 880.0, 520.0),
        &out_dir.join("10_snip_icon_toolbar_dark.png"),
    )?;

    // 2c. Arrow style bar (Single / Double / Tapered + Solid / Dashed + Width & Opacity scrubbers)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolArrow), cx);
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(310.0, 620.0, 790.0, 105.0),
        &out_dir.join("10b_snip_arrow_stylebar_dark.png"),
    )?;

    // 2d. Text style bar (Dual color target + Font Size scrubber + Bold/Italic + TextBg segmented)
    let _ = cx.update_window(ov0.into(), |_, w, cx| {
        w.dispatch_action(Box::new(SelectToolText), cx);
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(310.0, 620.0, 790.0, 105.0),
        &out_dir.join("10c_snip_text_stylebar_dark.png"),
    )?;

    // 2e. Selection alignment check: CJK bordered text pill + Outside Rect + Tapered Arrow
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
            });
            let txt_id = s.annotations.items.last().unwrap().id;
            s.annotations.selected_id = Some(txt_id);
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(680.0, 410.0, 220.0, 120.0),
        &out_dir.join("10e_snip_select_text_aligned.png"),
    )?;

    // Select the dashed outside-bordered rect and verify exact corner alignment
    cx.update(|cx| {
        let sess = snip.read(cx).active_session().expect("session");
        sess.update(cx, |s, cx| {
            let rect_id = s.annotations.items[0].id;
            s.annotations.selected_id = Some(rect_id);
            cx.notify();
        });
    });
    sleep_ms(cx, 180).await;
    capture_region_png(
        platform,
        LogicalRect::new(280.0, 260.0, 220.0, 160.0),
        &out_dir.join("10f_snip_select_rect_aligned.png"),
    )?;

    // Select the tapered arrow and verify tight aligned selection box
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
            // Drag default 18px-tall frosted Gaussian Blur strokes across real live desktop UI text
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: mosaic_style,
                geometry: AnnotationGeometry::GaussianBlur {
                    strokes: vec![Vec2::new(6.0, 74.0), Vec2::new(165.0, 74.0)],
                    brush_radius: mosaic_style.stroke_width * 0.5,
                    sigma: mosaic_style.blur_sigma,
                },
                z_index: 0,
            });
            s.annotations.push_item(AnnotationItem {
                id: AnnotationId(0),
                style: mosaic_style,
                geometry: AnnotationGeometry::GaussianBlur {
                    strokes: vec![Vec2::new(395.0, 22.0), Vec2::new(530.0, 22.0)],
                    brush_radius: mosaic_style.stroke_width * 0.5,
                    sigma: mosaic_style.blur_sigma,
                },
                z_index: 1,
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

    // Also render badges 1..=11 through OffscreenCompositor (resvg + PinPasteDigits) to verify 1:1 export!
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
            });
        }
        let exported = OffscreenCompositor::composite(&bg, &badge_items)
            .map_err(|e| format!("badge export composite: {e}"))?;
        let png = encode_frame(&exported, OutputImageFormat::Png, 95)
            .map_err(|e| format!("badge export encode: {e}"))?;
        let path = out_dir.join("17_offscreen_badges_export.png");
        std::fs::write(&path, png).map_err(|e| format!("write badge export: {e}"))?;
        println!("CAPTURED: {}", path.display());

        // Render 6 lines of 15px UI text comparing Default Frosted Blur Brush, Blur Rect, and Pixelate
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
                        "2. Default Blur Brush: sk-live-9876543210 机密密钥\n",
                        "3. Untouched middle line stays crisp and sharp\n",
                        "4. Blur Rectangle: admin@example.com / 138-0013-8000\n",
                        "5. Untouched separator line stays crisp and sharp\n",
                        "6. Optional Pixelate: token_abc123_xyz789 内部账号"
                    )
                    .into(),
                    max_width: None,
                    bold: false,
                },
                z_index: 0,
            }],
        )
        .map_err(|e| format!("mosaic demo base: {e}"))?;
        let mosaic_style = AnnotationStyle::default_for_tool(AnnotationTool::Mosaic);
        let redacted = OffscreenCompositor::composite(
            &lines_rendered,
            &[
                // Line 2: Default Snipaste-style frosted Gaussian Blur brush (18px diameter, sigma=4.0)
                AnnotationItem {
                    id: AnnotationId(2),
                    style: mosaic_style,
                    geometry: AnnotationGeometry::GaussianBlur {
                        strokes: vec![Vec2::new(176.0, 45.0), Vec2::new(408.0, 45.0)],
                        brush_radius: mosaic_style.stroke_width * 0.5,
                        sigma: mosaic_style.blur_sigma,
                    },
                    z_index: 1,
                },
                // Line 4: Frosted Gaussian Blur Rectangle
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
                },
                // Line 6: Optional Pixelate brush (5px blocks)
                AnnotationItem {
                    id: AnnotationId(4),
                    style: mosaic_style,
                    geometry: AnnotationGeometry::Mosaic {
                        strokes: vec![Vec2::new(170.0, 126.0), Vec2::new(408.0, 126.0)],
                        brush_radius: mosaic_style.stroke_width * 0.5,
                        block_size: mosaic_style.mosaic_block_size,
                    },
                    z_index: 3,
                },
            ],
        )
        .map_err(|e| format!("mosaic demo redact: {e}"))?;
        let mosaic_png = encode_frame(&redacted, OutputImageFormat::Png, 95)
            .map_err(|e| format!("mosaic demo encode: {e}"))?;
        let mosaic_path = out_dir.join("17b_offscreen_mosaic_demo.png");
        std::fs::write(&mosaic_path, mosaic_png).map_err(|e| format!("write mosaic demo: {e}"))?;
        println!("CAPTURED: {}", mosaic_path.display());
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
        LogicalRect::new(300.0, 620.0, 820.0, 105.0),
        &out_dir.join("11_snip_icon_toolbar_light.png"),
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
