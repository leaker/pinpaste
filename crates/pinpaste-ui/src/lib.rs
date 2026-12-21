pub mod actions;
pub mod color_picker;
pub mod cursor;
pub mod gpui_compat;
pub mod icons;
pub mod line_input;
pub mod permission_dialog;
pub mod pin;
pub mod scrubber;
pub mod settings;
pub mod snip;
pub mod state;
pub mod theme;
pub mod toast;
mod updates;

use std::borrow::Cow;
use std::sync::Arc;

use gpui::{App, AppContext, AsyncApp};
use pinpaste_core::annotation::STEP_BADGE_FONT_BYTES;
use pinpaste_core::config::{AppConfig, AppPaths};
use pinpaste_core::history::SnipHistoryStore;
use pinpaste_core::i18n::Strings;
use pinpaste_platform::hotkey::{HotkeyAction, HotkeyGuard};
use pinpaste_platform::tray::{TrayAction, TrayGuard};
use pinpaste_platform::{PlatformBundle, SystemEvent};

use crate::actions::register_default_keybindings;
use crate::state::{AppServices, AppStore, ConfigStore, PinManager, SnipCoordinator};
use crate::toast::ToastManager;

/// Register bundled embedded fonts (such as the digits-only symmetric monospace badge font)
/// into GPUI's cross-platform text system.
pub fn register_embedded_fonts(cx: &mut App) {
    if let Err(err) = cx
        .text_system()
        .add_fonts(vec![Cow::Borrowed(STEP_BADGE_FONT_BYTES)])
    {
        tracing::warn!(%err, "failed to register embedded PinPasteDigits font");
    }
}

#[cfg(target_os = "macos")]
gpui::actions!(pinpaste, [DockPreferences]);

// AppKit may skip the reopen callback while a pin is visible. Keep an
// explicit Preferences command in the Dock menu even in that case.
#[cfg(target_os = "macos")]
fn set_preferences_dock_menu(label: &str, cx: &mut App) {
    cx.set_dock_menu(vec![gpui::MenuItem::action(
        label.to_owned(),
        DockPreferences,
    )]);
}

/// Bootstrap and run the PinPaste GPUI background application.
pub fn run_app() {
    gpui_compat::run_application(|cx: &mut App| {
        // Switch macOS process to Accessory policy so no Dock icon appears.
        pinpaste_platform::configure_background_agent_policy();
        register_embedded_fonts(cx);
        register_default_keybindings(cx);
        cx.on_action(|_: &actions::OpenPreferences, cx| {
            dispatch_shortcut(TrayAction::OpenSettings, cx)
        })
        .on_action(|_: &actions::CheckForUpdates, cx| {
            dispatch_shortcut(TrayAction::CheckUpdates, cx)
        })
        .on_action(|_: &actions::QuitApp, cx| dispatch_shortcut(TrayAction::Quit, cx));

        let paths = AppPaths::resolve().expect("failed to resolve platform application paths");
        let config = AppConfig::load_or_default(&paths.config_file).unwrap_or_else(|err| {
            tracing::warn!(%err, "failed to load config; using defaults");
            AppConfig::default()
        });
        let strings = Strings::for_locale_with_os(
            &config.general.locale,
            pinpaste_platform::preferred_system_locale().as_deref(),
        );
        #[cfg(target_os = "macos")]
        {
            cx.on_action(|_: &DockPreferences, cx| {
                handle_system_event(SystemEvent::Tray(TrayAction::OpenSettings), cx)
            });
            set_preferences_dock_menu(&strings.tray.settings, cx);
        }
        let platform = Arc::new(PlatformBundle::default_native());

        #[cfg(target_os = "macos")]
        let check_on_start = config.general.check_permissions_on_start;

        // Zero-polling event channel pushed directly by OS tray & hotkey callbacks.
        let (event_tx, event_rx) = async_channel::unbounded::<SystemEvent>();

        #[cfg(not(all(target_os = "macos", feature = "mas")))]
        if let Err(err) = pinpaste_platform::reopen::listen(&paths, event_tx.clone()) {
            tracing::warn!(%err, "cannot receive settings requests from subsequent launches");
        }

        #[cfg(all(target_os = "macos", not(feature = "mas")))]
        cx.on_app_quit(|_| async {
            if let Ok(paths) = AppPaths::resolve() {
                pinpaste_platform::reopen::cleanup(&paths);
            }
        })
        .detach();

        let tray_guard = if config.general.show_tray_icon {
            match TrayGuard::init_with_hotkeys(&strings, &config.hotkeys, event_tx.clone()) {
                Ok(guard) => Some(guard),
                Err(err) => {
                    tracing::error!(%err, "failed to initialize system tray icon");
                    None
                }
            }
        } else {
            None
        };

        let mut startup_hotkey_conflicts = Vec::new();
        let hotkey_guard = match HotkeyGuard::init(&config.hotkeys, event_tx.clone()) {
            Ok((guard, conflicts)) => {
                for c in conflicts {
                    tracing::warn!(?c.action, binding = %c.binding, reason = %c.reason, "hotkey conflict");
                    startup_hotkey_conflicts.push(c.binding);
                }
                Some(guard)
            }
            Err(err) => {
                tracing::error!(%err, "failed to initialize global hotkeys");
                None
            }
        };

        let config_path = paths.config_file.clone();
        let history_dir = paths.history_dir.clone();
        let max_history = config.snip.max_history_items;
        let should_restore_pins = config.pin.restore_pins_on_launch;

        let has_tray = tray_guard.is_some();

        cx.set_global(AppServices {
            platform: Arc::clone(&platform),
            paths,
            tray_guard,
            hotkey_guard,
            event_tx: Some(event_tx),
        });

        let config_entity = cx.new(|_| ConfigStore::new(config, config_path));
        let history_store = SnipHistoryStore::load(history_dir, max_history);
        let snip_entity = cx.new(|_| SnipCoordinator::with_history(history_store));
        let pins_entity = cx.new(|_| PinManager::default());
        let toast_entity = cx.new(|_| ToastManager::default());

        cx.set_global(AppStore {
            config: config_entity,
            snip: snip_entity,
            pins: pins_entity.clone(),
            toast: toast_entity,
            settings_window: None,
            permission_window: None,
        });

        updates::start(
            cx,
            has_tray
                || !cx
                    .global::<AppStore>()
                    .config
                    .read(cx)
                    .config
                    .general
                    .show_tray_icon,
        );
        if !startup_hotkey_conflicts.is_empty() {
            let t = cx
                .global::<AppStore>()
                .config
                .read(cx)
                .strings
                .toast
                .clone();
            let detail = format!(
                "{} — {}",
                startup_hotkey_conflicts.join(", "),
                t.hotkey_conflict_hint
            );
            ToastManager::warning(t.hotkey_conflict, Some(detail), cx);
        }

        #[cfg(target_os = "macos")]
        if check_on_start {
            cx.spawn(async move |cx: &mut AsyncApp| {
                let granted = cx
                    .background_executor()
                    .spawn(async { pinpaste_platform::macos::ensure_screen_capture_access() })
                    .await;
                cx.update(|cx| {
                    if !granted {
                        AppStore::open_or_focus_permission_dialog(cx);
                    } else {
                        AppStore::offer_accessibility_guide(cx);
                    }
                });
            })
            .detach();
        }
        if !has_tray {
            // Safeguard: when launched without a system tray icon (`show_tray_icon = false`),
            // surface Preferences immediately so the user is never locked out of settings or Quit!
            AppStore::open_or_focus_settings(cx);
        }

        // Restore previously backed-up pins when enabled in user preferences.
        if should_restore_pins {
            PinManager::restore_from_backup(pins_entity, cx);
        }

        prepare_snip_runtime(cx).detach();

        // Main-thread reactive loop receiving zero-polling hotkey & tray events.
        cx.spawn(async move |cx: &mut AsyncApp| {
            while let Ok(event) = event_rx.recv().await {
                cx.update(|cx| handle_system_event(event, cx));
            }
        })
        .detach();

        tracing::info!("PinPaste is running in the background");
    });
}

#[cfg(target_os = "macos")]
struct RendererWarmup;

#[cfg(target_os = "macos")]
impl gpui::Render for RendererWarmup {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::ParentElement;
        gpui::div().child("123 × 456").child(gpui::img(
            gpui_compat::bgra_slice_to_render_image(8, 8, &[0; 256]).unwrap(),
        ))
    }
}

/// Initialize the same GPUI renderer used by overlays without keeping a
/// full-size drawable or a screenshot around while the tray app is idle.
pub fn prepare_snip_runtime(cx: &mut App) -> gpui::Task<()> {
    let platform = Arc::clone(&cx.global::<AppServices>().platform);
    #[cfg(target_os = "macos")]
    let warm_inspector = {
        let config = &cx.global::<AppStore>().config.read(cx).config;
        config.general.check_permissions_on_start && config.snip.auto_detect_ui_elements
    };
    let background = cx.background_executor().spawn(async move {
        if let Err(err) = platform.capturer.warmup().await {
            tracing::debug!(%err, "screen capturer warmup skipped");
        }
        #[cfg(target_os = "macos")]
        if warm_inspector
            && platform
                .permissions
                .check(pinpaste_platform::permission::PermissionKind::ScreenRecording)
                == pinpaste_platform::permission::PermissionState::Granted
        {
            let _ = platform
                .inspector
                .list_visible_windows(std::process::id(), true);
        }
        pinpaste_render::compositor::OffscreenCompositor::warmup();
    });
    #[cfg(target_os = "macos")]
    let renderer = cx.open_window(
        gpui::WindowOptions {
            show: false,
            focus: false,
            titlebar: None,
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                gpui::point(gpui::px(0.), gpui::px(0.)),
                gpui::size(gpui::px(32.), gpui::px(32.)),
            ))),
            ..Default::default()
        },
        |_, cx| cx.new(|_| RendererWarmup),
    );
    cx.spawn(async move |cx: &mut AsyncApp| {
        #[cfg(target_os = "macos")]
        if let Ok(handle) = renderer.await {
            let mut number = None;
            gpui_compat::apply_native_window_op_async(handle.into(), cx, |raw| {
                number = pinpaste_platform::macos::native_window_number(raw)
                    .ok()
                    .and_then(|n| u32::try_from(n).ok());
            });
            if let Some(id) = number {
                cx.background_executor()
                    .spawn(async move {
                        pinpaste_platform::macos::warm_capture_window(id);
                    })
                    .await;
            }
            let _ = cx.update_window(handle.into(), |_, window, _| window.remove_window());
        }
        #[cfg(not(target_os = "macos"))]
        let _ = cx;
        background.await;
    })
}

fn dispatch_shortcut(action: TrayAction, cx: &mut App) {
    let keys = &cx.global::<AppStore>().config.read(cx).config.hotkeys;
    if action.app_shortcut(keys).is_none()
        || (action == TrayAction::CheckUpdates
            && cx
                .try_global::<updates::Updater>()
                .is_some_and(|u| u.installing))
    {
        return;
    }
    handle_system_event(SystemEvent::Tray(action), cx);
}

fn handle_system_event(event: SystemEvent, cx: &mut App) {
    if updates::committing(cx) {
        return;
    }
    tracing::info!(?event, "handling system event");
    let store = cx.global::<AppStore>();
    let snip = store.snip.clone();
    let pins = store.pins.clone();

    match event {
        SystemEvent::Reopen => gpui_compat::reopen(cx),
        SystemEvent::Hotkey(HotkeyAction::Snip) | SystemEvent::Tray(TrayAction::Snip) => {
            SnipCoordinator::start_snip(snip, cx);
        }
        SystemEvent::Hotkey(HotkeyAction::PastePin) | SystemEvent::Tray(TrayAction::PastePin) => {
            PinManager::paste_from_clipboard(pins, cx);
        }
        SystemEvent::Hotkey(HotkeyAction::ToggleAllPins)
        | SystemEvent::Tray(TrayAction::ToggleAllPins) => {
            PinManager::toggle_all_visibility(pins, cx);
        }
        SystemEvent::Hotkey(HotkeyAction::ToggleClickThrough)
        | SystemEvent::Tray(TrayAction::DisableAllClickThrough) => {
            PinManager::disable_all_click_through(pins, cx);
        }
        SystemEvent::Tray(TrayAction::CancelUpdate) => updates::cancel(cx),
        SystemEvent::Tray(TrayAction::SkipUpdate) => updates::defer(cx, true),
        SystemEvent::Tray(TrayAction::DeferUpdate) => updates::defer(cx, false),
        SystemEvent::Tray(TrayAction::InstallUpdate) => updates::install(cx),
        SystemEvent::Tray(TrayAction::CheckUpdates) => updates::check(cx, true),
        SystemEvent::Tray(TrayAction::OpenSettings) => {
            AppStore::open_or_focus_settings(cx);
        }
        SystemEvent::Tray(TrayAction::Quit) => {
            cx.quit();
        }
        SystemEvent::Hotkey(HotkeyAction::QuickSnipCopy) => {
            SnipCoordinator::start_quick_snip_copy(snip, cx);
        }
        SystemEvent::Hotkey(HotkeyAction::ReplayLastSnip) => {
            SnipCoordinator::start_or_replay_last_snip(snip, cx);
        }
    }
}
