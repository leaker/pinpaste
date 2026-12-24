use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    Action, AnyWindowHandle, App, AppContext, AsyncApp, BorrowAppContext, Entity, Global,
    WindowHandle,
};
use pinpaste_core::annotation::{AnnotationLayer, AnnotationStyle};
use pinpaste_core::color::{ColorFormat, Rgba8};
use pinpaste_core::config::{
    AppConfig, AppPaths, OutputImageFormat, format_output_filename_with_offset, write_unique_output,
};
use pinpaste_core::geometry::{DisplayId, LogicalPoint, LogicalRect, MonitorInfo};
use pinpaste_core::history::SnipHistoryStore;
use pinpaste_core::i18n::Strings;
use pinpaste_core::pin::{
    ImageStorage, PersistedPinPayload, PersistedPinRecord, PinBackupManifest, PinContent,
    PinGroupId, PinId, PinItem, PinTransform,
};
use pinpaste_core::rich_text::RichDocument;
use pinpaste_core::snip::{BgraFrame, SnipHistoryEntry, SnipSession};
use pinpaste_platform::clipboard::ClipboardPayload;
use pinpaste_platform::hotkey::HotkeyGuard;
use pinpaste_platform::permission::{PermissionKind, PermissionState};
use pinpaste_platform::tray::TrayGuard;
use pinpaste_platform::{PlatformBundle, SystemEvent};
use pinpaste_render::codec::{decode_image_file, encode_frame};
use pinpaste_render::compositor::OffscreenCompositor;

use crate::gpui_compat::{
    self, docked_guide_window_options, permission_dialog_window_options, pin_window_options,
    settings_window_options, snip_overlay_window_options,
};
use crate::permission_dialog::PermissionDialogView;
use crate::pin::PinWindowView;
use crate::pin::context_menu::{
    PIN_MENU_HEIGHT_IMAGE, PIN_MENU_HEIGHT_NON_IMAGE, PIN_MENU_WIDTH, PinContextMenuView,
};
use crate::settings::SettingsWindowView;
use crate::snip::SnipOverlayView;
use crate::toast::{ToastManager, truncate_preview};

/// Long-lived OS service handles stored as a GPUI Global so tray/hotkeys never drop early.
pub struct AppServices {
    pub platform: Arc<PlatformBundle>,
    pub paths: AppPaths,
    pub tray_guard: Option<TrayGuard>,
    pub hotkey_guard: Option<HotkeyGuard>,
    pub event_tx: Option<async_channel::Sender<SystemEvent>>,
}

impl Global for AppServices {}

/// Top-level reactive state entities stored as a GPUI Global.
pub struct AppStore {
    pub config: Entity<ConfigStore>,
    pub snip: Entity<SnipCoordinator>,
    pub pins: Entity<PinManager>,
    pub toast: Entity<ToastManager>,
    pub settings_window: Option<WindowHandle<SettingsWindowView>>,
    pub permission_window: Option<WindowHandle<PermissionDialogView>>,
}

impl Global for AppStore {}

// GPUI creates windows asynchronously. Coalesce requests until their handles exist.
#[derive(Default)]
struct OpeningWindows {
    settings: bool,
    permission: Option<PermissionGuide>,
}
impl Global for OpeningWindows {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PermissionGuide {
    pub kind: PermissionKind,
    /// Attached to System Settings instead of a dialog of its own.
    pub docked: bool,
}

impl AppStore {
    /// Enable uncoalesced high-frequency mouse sampling strictly while Snip or any Pin annotation
    /// canvas is active, and restore OS default event coalescing whenever idle in the background.
    pub fn sync_high_rate_mouse_input(cx: &mut App) {
        let Some(services) = cx.try_global::<AppServices>() else {
            return;
        };
        let ext = Arc::clone(&services.platform.window_ext);
        let Some(store) = cx.try_global::<AppStore>() else {
            ext.set_high_rate_mouse_input(false);
            return;
        };
        let snip_ent = store.snip.clone();
        let pins_ent = store.pins.clone();
        let snip_active = snip_ent.read(cx).is_active();
        let pin_handles: Vec<WindowHandle<PinWindowView>> =
            pins_ent.read(cx).windows.values().copied().collect();
        let any_pin_annotating = !snip_active
            && pin_handles.into_iter().any(|h| {
                cx.update_window(h.into(), |view, _, cx| {
                    view.downcast::<PinWindowView>()
                        .ok()
                        .is_some_and(|v| v.read(cx).is_annotating())
                })
                .unwrap_or(false)
            });
        ext.set_high_rate_mouse_input(snip_active || any_pin_annotating);
    }

    pub fn open_or_focus_permission_dialog(cx: &mut App) {
        Self::show_permission_guide(PermissionKind::ScreenRecording, cx);
    }

    pub(crate) fn offer_accessibility_guide(cx: &mut App) {
        let config = &cx.global::<AppStore>().config.read(cx).config;
        if cfg!(all(target_os = "macos", not(feature = "mas")))
            && crate::permission_dialog::should_offer_accessibility(config)
            && cx
                .global::<AppServices>()
                .platform
                .permissions
                .check(PermissionKind::Accessibility)
                == PermissionState::Denied
        {
            Self::show_permission_guide(PermissionKind::Accessibility, cx);
        }
    }

    pub(crate) fn permission_open_pending(cx: &App) -> bool {
        cx.try_global::<OpeningWindows>()
            .is_some_and(|pending| pending.permission.is_some())
    }

    /// Explain the permission, or bring an unfinished guide back into view.
    pub(crate) fn show_permission_guide(kind: PermissionKind, cx: &mut App) {
        let docked = false;
        Self::show_guide(PermissionGuide { kind, docked }, cx);
    }

    /// Open the matching System Settings list and guide the user from there.
    pub fn authorize(kind: PermissionKind, cx: &mut App) {
        if cfg!(target_os = "macos") {
            Self::show_guide(PermissionGuide { kind, docked: true }, cx);
        }
        Self::open_permission_settings(kind, cx);
    }

    fn open_permission_settings(kind: PermissionKind, cx: &mut App) {
        let permissions = Arc::clone(&cx.global::<AppServices>().platform.permissions);
        // Native prompts can run a nested event loop. Release the GPUI
        // borrow before calling into AppKit.
        cx.spawn(async move |_| {
            if let Err(err) = permissions.request_or_open_settings(kind) {
                tracing::warn!(%err, ?kind, "failed to open permission settings");
            }
        })
        .detach();
    }

    pub(crate) fn show_guide(guide: PermissionGuide, cx: &mut App) {
        if guide.docked && guide.kind == PermissionKind::ScreenRecording {
            // Setting up again from the start. Continue with Accessibility
            // afterwards, including when macOS restarts the app in between.
            PermissionDialogView::set_accessibility_dismissed(false, cx);
        }
        if let Some(requested) = &mut cx.default_global::<OpeningWindows>().permission {
            *requested = guide;
            return;
        }
        cx.default_global::<OpeningWindows>().permission = Some(guide);
        // Resolve the handle after any queued close. A later request may also
        // change which guide should be displayed before this task runs.
        cx.spawn(async move |cx: &mut AsyncApp| {
            let focus = cx.update(|cx| {
                let guide = cx.default_global::<OpeningWindows>().permission.take()?;
                if let Some(handle) = cx.global::<Self>().permission_window
                    && let Ok(view) = handle.read(cx)
                {
                    let current = view.guide;
                    if current == guide && !guide.docked {
                        cx.activate(true);
                        return Some(handle);
                    }
                    if current.kind == guide.kind && current.docked {
                        if !guide.docked {
                            Self::open_permission_settings(guide.kind, cx);
                        }
                        return None;
                    }
                    gpui_compat::close_windows_deferred(vec![handle.into()], cx);
                }
                Self::open_permission_guide(guide, cx);
                None
            });
            let Some(handle) = focus else { return };
            #[cfg(target_os = "linux")]
            let _ = cx.update_window(handle.into(), |_, window, _| window.activate_window());
            #[cfg(not(target_os = "linux"))]
            {
                let ext =
                    cx.update(|cx| Arc::clone(&cx.global::<AppServices>().platform.window_ext));
                gpui_compat::apply_native_window_op_async(handle.into(), cx, |raw| {
                    let _ = ext.focus_window(raw);
                });
            }
        })
        .detach();
    }

    fn open_permission_guide(guide: PermissionGuide, cx: &mut App) {
        let strings = &cx.global::<AppStore>().config.read(cx).strings;
        let title = match guide.kind {
            PermissionKind::ScreenRecording => strings.permission_dialog.title.clone(),
            PermissionKind::Accessibility => strings.settings.perm_accessibility.clone(),
        };
        cx.default_global::<OpeningWindows>().permission = Some(guide);
        let options = if guide.docked {
            docked_guide_window_options()
        } else {
            permission_dialog_window_options(title, cx)
        };
        let open_task = cx.open_window(options, move |_window, cx| {
            cx.new(|cx| PermissionDialogView::new(guide, cx))
        });

        cx.spawn(async move |cx: &mut AsyncApp| {
            let result = open_task.await;
            cx.update(|cx| {
                let requested = cx.default_global::<OpeningWindows>().permission.take();
                let Ok(handle) = result else { return };
                if handle.read(cx).is_err() {
                    return;
                }
                cx.update_global::<AppStore, _>(|store, _| {
                    store.permission_window = Some(handle);
                });
                if let Some(next) = requested.filter(|next| *next != guide) {
                    Self::show_guide(next, cx);
                    return;
                }
                #[cfg(target_os = "macos")]
                cx.set_activation_policy(gpui::ActivationPolicy::Regular);
                // A docked guide must leave System Settings active.
                if !guide.docked {
                    cx.activate(true);
                }
            });
        })
        .detach();
    }

    // Both the native close control and the in-window button end up here.
    // Minimizing or switching apps must leave the Dock entry intact.
    // Only macOS has more to do after the early return.
    #[cfg_attr(not(target_os = "macos"), allow(clippy::needless_return))]
    pub(crate) fn on_window_closed(cx: &mut App, id: gpui::WindowId) {
        let Some(store) = cx.try_global::<Self>() else {
            return;
        };
        if store.permission_window.is_some_and(|h| h.window_id() == id) {
            cx.update_global::<Self, _>(|store, _| store.permission_window = None);
        } else if store.settings_window.is_some_and(|h| h.window_id() == id) {
            cx.update_global::<Self, _>(|store, _| store.settings_window = None);
        } else {
            return;
        }
        #[cfg(target_os = "macos")]
        {
            let store = cx.global::<Self>();
            if store.settings_window.is_none()
                && store.permission_window.is_none()
                && !cx
                    .try_global::<OpeningWindows>()
                    .is_some_and(|pending| pending.settings || pending.permission.is_some())
                && cx.global::<AppServices>().tray_guard.is_some()
            {
                cx.set_activation_policy(gpui::ActivationPolicy::Accessory);
            }
        }
    }

    pub fn open_or_focus_settings(cx: &mut App) {
        if let Some(handle) = cx.global::<AppStore>().settings_window {
            // A close from the in-window button is also deferred. Resolve the
            // handle after that operation rather than focusing a removed window.
            cx.spawn(async move |cx: &mut AsyncApp| {
                if !cx.update(|cx| {
                    if cx.global::<Self>().settings_window != Some(handle) {
                        Self::open_or_focus_settings(cx);
                        return false;
                    }
                    cx.activate(true);
                    true
                }) {
                    return;
                }
                #[cfg(target_os = "linux")]
                let _ = cx.update_window(handle.into(), |_, window, _| window.activate_window());
                #[cfg(not(target_os = "linux"))]
                {
                    let ext =
                        cx.update(|cx| Arc::clone(&cx.global::<AppServices>().platform.window_ext));
                    gpui_compat::apply_native_window_op_async(handle.into(), cx, |raw| {
                        let _ = ext.focus_window(raw);
                    });
                }
            })
            .detach();
            return;
        }
        if std::mem::replace(&mut cx.default_global::<OpeningWindows>().settings, true) {
            return;
        }

        let config_entity = cx.global::<AppStore>().config.clone();
        let title = {
            let s = &config_entity.read(cx).strings;
            format!(
                "{} — {}",
                s.app_name,
                s.tray.settings.trim_end_matches("...")
            )
        };
        let options = settings_window_options(title, cx);
        let open_task = cx.open_window(options, move |_window, cx| {
            cx.new(|cx| SettingsWindowView::new(config_entity, cx))
        });

        cx.spawn(async move |cx: &mut AsyncApp| {
            let result = open_task.await;
            cx.update(|cx| {
                cx.default_global::<OpeningWindows>().settings = false;
                let Ok(handle) = result else { return };
                if handle.read(cx).is_err() {
                    return;
                }
                cx.update_global::<AppStore, _>(|store, _| {
                    store.settings_window = Some(handle);
                });
                #[cfg(target_os = "macos")]
                cx.set_activation_policy(gpui::ActivationPolicy::Regular);
                cx.activate(true);
            });
        })
        .detach();
    }
}

pub struct ConfigStore {
    pub config: AppConfig,
    pub strings: Strings,
    pub config_path: PathBuf,
}

impl ConfigStore {
    pub fn new(config: AppConfig, config_path: PathBuf) -> Self {
        let strings = Strings::for_locale_with_os(
            &config.general.locale,
            pinpaste_platform::preferred_system_locale().as_deref(),
        );
        Self {
            config,
            strings,
            config_path,
        }
    }

    pub fn save(&self) {
        if let Err(err) = self.config.save_atomic(&self.config_path) {
            tracing::error!(%err, path = ?self.config_path, "failed to persist config");
        }
    }

    pub fn save_tool_styles(&mut self, styles: BTreeMap<String, AnnotationStyle>) {
        if !self.config.snip.remember_last_tool {
            return;
        }
        if self.config.snip.tool_styles != styles {
            self.config.snip.tool_styles = styles;
            self.save();
        }
    }

    pub fn save_tool_styles_and_colors(
        &mut self,
        styles: BTreeMap<String, AnnotationStyle>,
        custom_colors: BTreeMap<String, Vec<Rgba8>>,
    ) {
        if !self.config.snip.remember_last_tool {
            return;
        }
        let mut dirty = false;
        if self.config.snip.tool_styles != styles {
            self.config.snip.tool_styles = styles;
            dirty = true;
        }
        if self.config.snip.tool_custom_colors != custom_colors {
            self.config.snip.tool_custom_colors = custom_colors;
            dirty = true;
        }
        if dirty {
            self.save();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnipCommitMode {
    CopyToClipboard,
    QuickSave,
    SaveAs,
    PinToScreen,
    OcrToClipboard,
}

pub(crate) enum QuickSaveTryOutcome {
    Saved {
        path: PathBuf,
        refreshed_bookmark: Option<String>,
    },
    #[cfg_attr(not(feature = "mas"), allow(dead_code))]
    NeedsFolderAuthorization,
}

pub(crate) fn try_write_quick_save_file(
    output_cfg: &pinpaste_core::config::OutputConfig,
    filename: &str,
    bytes: &[u8],
) -> Result<QuickSaveTryOutcome, std::io::Error> {
    #[cfg(feature = "mas")]
    {
        if !output_cfg.quick_save_bookmark.is_empty() {
            if let Some(access) = pinpaste_platform::access_bookmarked_directory(
                &output_cfg.quick_save_dir,
                &output_cfg.quick_save_bookmark,
            ) {
                match write_unique_output(access.path(), filename, bytes) {
                    Ok(path) => {
                        return Ok(QuickSaveTryOutcome::Saved {
                            path,
                            refreshed_bookmark: access.refreshed_bookmark().map(str::to_owned),
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                        return Ok(QuickSaveTryOutcome::NeedsFolderAuthorization);
                    }
                    Err(err) => return Err(err),
                }
            } else if pinpaste_platform::is_mas_sandbox() {
                return Ok(QuickSaveTryOutcome::NeedsFolderAuthorization);
            }
        }
        if pinpaste_platform::is_mas_sandbox() {
            return Ok(QuickSaveTryOutcome::NeedsFolderAuthorization);
        }
        match write_unique_output(&output_cfg.quick_save_dir, filename, bytes) {
            Ok(path) => Ok(QuickSaveTryOutcome::Saved {
                path,
                refreshed_bookmark: None,
            }),
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                Ok(QuickSaveTryOutcome::NeedsFolderAuthorization)
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(not(feature = "mas"))]
    {
        write_unique_output(&output_cfg.quick_save_dir, filename, bytes).map(|path| {
            QuickSaveTryOutcome::Saved {
                path,
                refreshed_bookmark: None,
            }
        })
    }
}

pub(crate) fn safe_save_as_initial_dir(
    output_cfg: &pinpaste_core::config::OutputConfig,
) -> PathBuf {
    #[cfg(feature = "mas")]
    {
        if !output_cfg.quick_save_bookmark.is_empty()
            && let Some(access) = pinpaste_platform::access_bookmarked_directory(
                &output_cfg.quick_save_dir,
                &output_cfg.quick_save_bookmark,
            )
        {
            let _ = std::fs::create_dir_all(access.path());
            return access.path().to_path_buf();
        }
        if pinpaste_platform::is_mas_sandbox() {
            return output_cfg
                .quick_save_dir
                .parent()
                .filter(|p| p.exists())
                .map(std::path::Path::to_path_buf)
                .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("."));
        }
    }
    let _ = std::fs::create_dir_all(&output_cfg.quick_save_dir);
    output_cfg.quick_save_dir.clone()
}

/// Write `bytes` to the configured Quick Save directory, prompting once via macOS Powerbox
/// (`NSOpenPanel`) and persisting a Security-Scoped Bookmark when running in the MAS App Sandbox
/// without prior folder authorization. Returns `Ok(None)` if the user cancels the folder prompt.
pub(crate) async fn execute_quick_save(
    output_cfg: pinpaste_core::config::OutputConfig,
    filename: String,
    bytes: Vec<u8>,
    cx: &mut AsyncApp,
) -> Result<Option<PathBuf>, String> {
    // Move the encoded frame through the worker. A second full-size allocation
    // on the GPUI thread would stall large captures even on direct installs.
    let (first_attempt, output_cfg, filename, bytes) = cx
        .background_executor()
        .spawn(async move {
            let result = try_write_quick_save_file(&output_cfg, &filename, &bytes);
            (result, output_cfg, filename, bytes)
        })
        .await;
    let first_attempt = first_attempt.map_err(|e| e.to_string())?;

    match first_attempt {
        QuickSaveTryOutcome::Saved {
            path,
            refreshed_bookmark,
        } => {
            if let Some(bm) = refreshed_bookmark {
                cx.update(|cx| {
                    let config_entity = cx.global::<AppStore>().config.clone();
                    config_entity.update(cx, |store, _| {
                        if store.config.output.quick_save_dir == output_cfg.quick_save_dir
                            && store.config.output.quick_save_bookmark
                                == output_cfg.quick_save_bookmark
                        {
                            store.config.output.quick_save_bookmark = bm;
                            store.save();
                        }
                    });
                });
            }
            Ok(Some(path))
        }
        QuickSaveTryOutcome::NeedsFolderAuthorization => {
            let rx = cx.update(|cx| {
                let prompt = cx
                    .global::<AppStore>()
                    .config
                    .read(cx)
                    .strings
                    .settings
                    .quick_save_dir
                    .clone();
                cx.activate(true);
                cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(prompt.into()),
                })
            });
            let Ok(Ok(Some(paths))) = rx.await else {
                return Ok(None);
            };
            let Some(chosen_dir) = paths.into_iter().next() else {
                return Ok(None);
            };
            let dir_for_write = chosen_dir.clone();
            let (saved_path, bookmark) = cx
                .background_executor()
                .spawn(async move {
                    let bm = pinpaste_platform::create_directory_bookmark(&dir_for_write)
                        .unwrap_or_default();
                    let path = write_unique_output(&dir_for_write, &filename, &bytes)
                        .map_err(|e| e.to_string())?;
                    Ok::<(PathBuf, String), String>((path, bm))
                })
                .await?;
            cx.update(|cx| {
                let config_entity = cx.global::<AppStore>().config.clone();
                config_entity.update(cx, |store, cx| {
                    store.config.output.quick_save_dir = chosen_dir;
                    store.config.output.quick_save_bookmark = bookmark;
                    store.save();
                    cx.notify();
                });
            });
            Ok(Some(saved_path))
        }
    }
}

/// Coordinates per-display frozen overlay windows sharing a single `Entity<SnipSession>`.
#[derive(Default)]
pub struct SnipCoordinator {
    capture_generation: u64,
    active_session: Option<Entity<SnipSession>>,
    overlay_windows: Vec<WindowHandle<SnipOverlayView>>,
    focused_display: Option<DisplayId>,
    capturing: bool,
    auto_copy_next_selection: bool,
    replay_on_open: bool,
    history: SnipHistoryStore,
    history_write: Option<gpui::Task<()>>,
    remembered_style: AnnotationStyle,
    remembered_text_bold: bool,
}

impl SnipCoordinator {
    pub fn with_history(history: SnipHistoryStore) -> Self {
        Self {
            history,
            ..Self::default()
        }
    }

    pub fn is_active(&self) -> bool {
        self.capturing || self.active_session.is_some()
    }

    pub fn active_session(&self) -> Option<Entity<SnipSession>> {
        self.active_session.clone()
    }

    pub fn overlay_windows(&self) -> Vec<WindowHandle<SnipOverlayView>> {
        self.overlay_windows.clone()
    }

    pub fn focused_display(&self) -> Option<DisplayId> {
        self.focused_display
    }

    pub fn set_focused_display(&mut self, id: DisplayId) {
        self.focused_display = Some(id);
    }

    pub fn update_busy(&self) -> bool {
        self.is_active()
            || self
                .history_write
                .as_ref()
                .is_some_and(|task| !task.is_ready())
    }

    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    pub fn update_history(&mut self, max_items: usize, entry: Option<SnipHistoryEntry>, cx: &App) {
        if let Some(write) = self.history.update(max_items, entry) {
            let previous = self.history_write.take();
            self.history_write = Some(cx.background_executor().spawn(async move {
                if let Some(task) = previous {
                    task.await;
                }
                if let Err(error) = write() {
                    tracing::error!(%error, "failed to persist screenshot history");
                }
            }));
        }
    }

    pub fn take_auto_copy_next_selection(&mut self) -> bool {
        let was = self.auto_copy_next_selection;
        self.auto_copy_next_selection = false;
        was
    }

    /// Start snip mode where releasing the first selection immediately copies to clipboard (`quick_snip_copy`).
    pub fn start_quick_snip_copy(entity: Entity<Self>, cx: &mut App) {
        if entity.read(cx).is_active() {
            return;
        }
        entity.update(cx, |this, _| {
            this.auto_copy_next_selection = true;
        });
        Self::start_snip(entity, cx);
    }

    /// Replay the most recent snip history entry: steps immediately if snip is already active,
    /// or captures displays and pre-populates the last history selection & annotations!
    pub fn start_or_replay_last_snip(entity: Entity<Self>, cx: &mut App) {
        if entity.read(cx).is_active() {
            Self::replay_history(entity, -1, cx);
            return;
        }
        if entity.read(cx).history.is_empty() {
            let msg = cx
                .global::<AppStore>()
                .config
                .read(cx)
                .strings
                .toast
                .history_empty
                .clone();
            ToastManager::info(msg, None, cx);
            return;
        }
        entity.update(cx, |this, _| {
            this.replay_on_open = true;
        });
        Self::start_snip(entity, cx);
    }

    /// Navigate saved screenshot history with `,` (delta = -1) / `.` (delta = +1).
    pub fn replay_history(entity: Entity<Self>, delta: i32, cx: &mut App) {
        let entry_opt = entity.update(cx, |this, _| {
            let entry = if delta < 0 {
                this.history.step_prev()
            } else {
                this.history.step_next()
            };
            entry.cloned()
        });
        let Some(entry) = entry_opt else {
            let msg = cx
                .global::<AppStore>()
                .config
                .read(cx)
                .strings
                .toast
                .history_empty
                .clone();
            ToastManager::info(msg, None, cx);
            return;
        };
        if let Some(session_entity) = entity.read(cx).active_session.clone() {
            session_entity.update(cx, |session, cx| {
                session.replay(entry.selection, entry.annotations);
                cx.notify();
            });
        }
    }

    pub fn start_snip(entity: Entity<Self>, cx: &mut App) {
        if crate::updates::committing(cx) {
            return;
        }
        let already_active = entity.read(cx).is_active();
        if already_active {
            tracing::debug!("snip already active; ignoring duplicate trigger");
            return;
        }
        let started = std::time::Instant::now();
        let capture_id = entity.update(cx, |this, _| {
            this.capturing = true;
            this.history.reset_cursor();
            this.capture_generation = this.capture_generation.wrapping_add(1);
            this.capture_generation
        });
        // Dismiss any floating feedback toast before capture so it is never baked into screenshots.
        ToastManager::dismiss(cx);

        let platform = Arc::clone(&cx.global::<AppServices>().platform);
        let snip = &cx.global::<AppStore>().config.read(cx).config.snip;
        // AX needs the underlying PID even when whole-window snapping is disabled.
        let controls = snip.auto_detect_ui_elements;
        let detect_windows = snip.auto_detect_windows
            || (cfg!(all(target_os = "macos", not(feature = "mas"))) && controls);
        let own_pid = std::process::id();

        cx.spawn(async move |cx: &mut AsyncApp| {
            // Enumerate the frozen desktop alongside capture, before opening overlays.
            let inspector = platform.inspector.clone();
            let inspection = detect_windows.then(|| {
                cx.background_executor().spawn(async move {
                    let wins = inspector
                        .list_visible_windows(own_pid, controls)
                        .unwrap_or_default();
                    tracing::debug!(elapsed = ?started.elapsed(), "snip inspected");
                    wins
                })
            });
            #[cfg(target_os = "macos")]
            let capturer = platform.capturer.clone();
            let capture_task = cx.background_executor().spawn(async move {
                let displays = platform.capturer.capture_all_displays().await?;
                tracing::debug!(elapsed = ?started.elapsed(), "snip captured");
                let prebuilt_images = std::thread::scope(|scope| {
                    let img_handles: Vec<_> = displays
                        .iter()
                        .map(|d| {
                            let id = d.monitor.id;
                            let frame_ref = &d.frame;
                            scope.spawn(move || {
                                (id, gpui_compat::bgra_frame_to_render_image(frame_ref))
                            })
                        })
                        .collect();
                    let mut imgs = HashMap::with_capacity(img_handles.len());
                    for h in img_handles {
                        if let Ok((id, img_opt)) = h.join()
                            && let Some(img) = img_opt
                        {
                            imgs.insert(id, img);
                        }
                    }
                    imgs
                });
                let windows = match inspection {
                    Some(task) => task.await,
                    None => Vec::new(),
                };
                Ok::<_, pinpaste_platform::PlatformError>((displays, windows, prebuilt_images))
            });

            // Create hidden, unfocused Metal surfaces while CoreGraphics freezes the
            // desktop. Do not retain full-size surfaces while the app is idle.
            #[allow(unused_mut)]
            let mut shells = HashMap::<DisplayId, AnyWindowHandle>::new();
            #[cfg(target_os = "macos")]
            if capture_id == 1 {
                let tasks = cx.update(|cx| {
                    capturer
                        .list_monitors()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|monitor| {
                            let options = snip_overlay_window_options(&monitor, false);
                            (
                                monitor.id,
                                cx.open_window(options, |_, cx| cx.new(|_| gpui::EmptyView)),
                            )
                        })
                        .collect::<Vec<_>>()
                });
                for (id, task) in tasks {
                    if let Ok(handle) = task.await {
                        shells.insert(id, handle.into());
                    }
                }
            }
            let result = capture_task.await;
            // A cancelled capture may finish after the next F1 has already started.
            if !cx.update(|cx| {
                let coordinator = entity.read(cx);
                coordinator.capturing && coordinator.capture_generation == capture_id
            }) {
                cx.update(|cx| {
                    gpui_compat::close_windows_deferred(shells.into_values().collect(), cx)
                });
                return;
            }
            match result {
                Ok((displays, windows, prebuilt_images)) => {
                    cx.update(|cx| {
                        Self::open_overlays(
                            entity.clone(),
                            displays,
                            windows,
                            prebuilt_images,
                            shells,
                            started,
                            cx,
                        );
                    });
                }
                Err(err) => {
                    cx.update(|cx| {
                        gpui_compat::close_windows_deferred(shells.into_values().collect(), cx)
                    });
                    tracing::error!(%err, "failed to capture displays for snip");
                    let err_msg = err.to_string();
                    cx.update(|cx| {
                        entity.update(cx, |this, _| {
                            this.capturing = false;
                            this.auto_copy_next_selection = false;
                            this.replay_on_open = false;
                        });
                        let perm = cx
                            .global::<AppServices>()
                            .platform
                            .permissions
                            .check(PermissionKind::ScreenRecording);
                        if perm == PermissionState::Denied {
                            AppStore::open_or_focus_permission_dialog(cx);
                        } else {
                            let title = cx
                                .global::<AppStore>()
                                .config
                                .read(cx)
                                .strings
                                .toast
                                .snip_capture_failed
                                .clone();
                            ToastManager::error(title, Some(err_msg), cx);
                        }
                    });
                }
            }
        })
        .detach();
    }

    fn open_overlays(
        entity: Entity<Self>,
        displays: Vec<pinpaste_core::snip::CapturedDisplay>,
        windows: Vec<pinpaste_core::snip::DetectedElement>,
        mut prebuilt_images: HashMap<DisplayId, Arc<gpui::RenderImage>>,
        mut shells: HashMap<DisplayId, AnyWindowHandle>,
        started: std::time::Instant,
        cx: &mut App,
    ) {
        if displays.is_empty() {
            gpui_compat::close_windows_deferred(shells.into_values().collect(), cx);
            Self::cancel_snip(entity, cx);
            return;
        }
        tracing::debug!(elapsed = ?started.elapsed(), "snip prepared");
        let session_id = entity.read(cx).capture_generation;

        let monitors_and_frames: Vec<_> = displays
            .iter()
            .map(|d| (d.monitor.clone(), d.frame.clone()))
            .collect();

        // Capture and image preparation may span several pointer events.
        #[cfg(target_os = "windows")]
        let (displays, windows, initial_cursor) = {
            let (mut displays, mut windows) = (displays, windows);
            let scale = pinpaste_core::snip::windows_snip_space(&mut displays, &mut windows);
            (
                displays,
                windows,
                pinpaste_platform::windows::snip_cursor_position(scale),
            )
        };
        #[cfg(not(target_os = "windows"))]
        let initial_cursor = cx.global::<AppServices>().platform.cursor_position();
        let active_display_id = initial_cursor
            .and_then(|cursor| {
                displays
                    .iter()
                    .find(|d| d.monitor.logical_bounds.contains(cursor))
                    .map(|d| d.monitor.id)
            })
            .or_else(|| {
                monitors_and_frames
                    .iter()
                    .find(|(m, _)| m.is_primary)
                    .map(|(m, _)| m.id)
            })
            .unwrap_or(monitors_and_frames[0].0.id);

        let config = cx.global::<AppStore>().config.clone();
        let session = cx.new(|cx| {
            let config = &config.read(cx).config.snip;
            let (styles, custom) = if config.remember_last_tool {
                (
                    config.tool_styles.clone(),
                    config.tool_custom_colors.clone(),
                )
            } else {
                Default::default()
            };
            let mut s = SnipSession::new_with_tool_styles(session_id, displays, windows, styles)
                .with_tool_custom_colors(custom);
            s.snap_to_windows = config.auto_detect_windows;
            s.mosaic_from_original = config.mosaic_from_original;
            if let Some(cursor) = initial_cursor {
                s.update_hover(cursor);
            }
            s
        });
        let window_ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        window_ext.set_high_rate_mouse_input(true);

        let should_replay = entity.update(cx, |this, cx| {
            this.capturing = false;
            let replay = this.replay_on_open;
            this.replay_on_open = false;
            this.active_session = Some(session.clone());
            this.focused_display = Some(active_display_id);
            this.overlay_windows.clear();
            cx.notify();
            replay
        });
        if should_replay {
            Self::replay_history(entity.clone(), -1, cx);
        }

        let mut ordered = monitors_and_frames;
        ordered.sort_by_key(|(m, _)| if m.id == active_display_id { 1 } else { 0 });

        let mut open_tasks = Vec::with_capacity(ordered.len());
        for (monitor, frame) in ordered {
            let make_key = monitor.id == active_display_id;
            let options = snip_overlay_window_options(&monitor, make_key);
            let session_clone = session.clone();
            let monitor_for_view = monitor.clone();
            let prebuilt = prebuilt_images
                .remove(&monitor.id)
                .or_else(|| gpui_compat::bgra_frame_to_render_image(&frame));

            let build = move |window: &mut gpui::Window,
                              cx: &mut gpui::Context<SnipOverlayView>| {
                SnipOverlayView::new_with_image(
                    monitor_for_view,
                    frame,
                    prebuilt,
                    session_clone,
                    window,
                    cx,
                )
            };
            let task = if let Some(shell) = shells.remove(&monitor.id) {
                gpui::Task::ready(cx.update_window(shell, |_, window, cx| {
                    window.replace_root(cx, build);
                    window.draw(cx).clear(cx);
                    WindowHandle::<SnipOverlayView>::new(shell.window_id())
                }))
            } else {
                cx.open_window(options, move |window, cx| cx.new(|cx| build(window, cx)))
            };
            open_tasks.push((monitor, make_key, task));
        }
        gpui_compat::close_windows_deferred(shells.into_values().collect(), cx);

        cx.spawn(async move |cx: &mut AsyncApp| {
            let mut opened = Vec::with_capacity(open_tasks.len());
            for (monitor, make_key, task) in open_tasks {
                match task.await {
                    Ok(handle) => {
                        let still_active = cx.update(|cx| {
                            let active = entity
                                .read(cx)
                                .active_session
                                .as_ref()
                                .is_some_and(|s| s.read(cx).id == session_id);
                            if active {
                                entity.update(cx, |this, _| this.overlay_windows.push(handle));
                            }
                            active
                        });
                        if still_active {
                            opened.push((handle, monitor, make_key));
                        } else {
                            let _ = cx.update_window(handle.into(), |_, window, _| {
                                window.remove_window();
                            });
                        }
                    }
                    Err(err) => tracing::error!(%err, "failed to open snip overlay window"),
                }
            }

            if opened.is_empty() {
                cx.update(|cx| {
                    if entity
                        .read(cx)
                        .active_session
                        .as_ref()
                        .is_some_and(|s| s.read(cx).id == session_id)
                    {
                        Self::cancel_snip(entity, cx);
                    }
                });
                return;
            }

            tracing::debug!(elapsed = ?started.elapsed(), "snip opened");
            cx.update(|cx| cx.activate(true));

            for (handle, monitor, make_key) in opened {
                let ext = Arc::clone(&window_ext);
                gpui_compat::apply_native_window_op_async(handle.into(), cx, move |raw| {
                    if let Err(err) = ext.configure_snip_overlay(raw, &monitor, make_key) {
                        tracing::warn!(%err, "failed to configure native snip overlay window");
                    }
                });
            }
            tracing::debug!(elapsed = ?started.elapsed(), "snip visible");
        })
        .detach();
    }

    /// Persist the active snip session's per-tool annotation styles and remembered custom color
    /// palettes atomically into `config.toml`.
    pub fn persist_tool_styles(session: &Entity<SnipSession>, cx: &mut App) {
        let (exported, custom) = {
            let g = session.read(cx);
            (g.export_tool_styles(), g.tool_custom_colors.clone())
        };
        let config_entity = cx.global::<AppStore>().config.clone();
        config_entity.update(cx, |store, _| {
            store.save_tool_styles_and_colors(exported, custom);
        });
    }

    pub fn cancel_snip(entity: Entity<Self>, cx: &mut App) {
        let remember = cx
            .global::<AppStore>()
            .config
            .read(cx)
            .config
            .snip
            .remember_last_tool;
        let saved = if remember {
            entity.read(cx).active_session.as_ref().map(|s| {
                let g = s.read(cx);
                (
                    g.current_style,
                    g.text_bold,
                    g.export_tool_styles(),
                    g.tool_custom_colors.clone(),
                )
            })
        } else {
            None
        };
        let windows: Vec<AnyWindowHandle> = entity.update(cx, |this, cx| {
            if let Some((style, bold, _, _)) = saved.as_ref() {
                this.remembered_style = *style;
                this.remembered_text_bold = *bold;
            }
            this.capturing = false;
            this.auto_copy_next_selection = false;
            this.replay_on_open = false;
            this.active_session = None;
            this.focused_display = None;
            cx.notify();
            std::mem::take(&mut this.overlay_windows)
                .into_iter()
                .map(Into::into)
                .collect()
        });
        if let Some((_, _, tool_styles, custom_colors)) = saved {
            let config_entity = cx.global::<AppStore>().config.clone();
            config_entity.update(cx, |store, _| {
                store.save_tool_styles_and_colors(tool_styles, custom_colors);
            });
        }
        gpui_compat::close_windows_deferred(windows, cx);
        AppStore::sync_high_rate_mouse_input(cx);
    }

    pub fn commit_snip(entity: Entity<Self>, mode: SnipCommitMode, cx: &mut App) {
        let session_opt = entity.read(cx).active_session.clone();
        let Some(session_entity) = session_opt else {
            return;
        };

        // Keyboard shortcuts can arrive while a redaction stroke is still held down.
        session_entity.update(cx, |s, _| s.prepare_export());
        let snapshot = session_entity.read(cx);
        let Some(selection) = snapshot
            .selection
            .or(snapshot.active_hover_rect)
            .filter(|r| !r.is_empty())
        else {
            Self::cancel_snip(entity, cx);
            return;
        };
        let captured_displays: Vec<_> = snapshot.displays.values().cloned().collect();
        let logical_annotations = snapshot.annotations.items.clone();
        Self::cancel_snip(entity.clone(), cx);

        let toast_strings = cx
            .global::<AppStore>()
            .config
            .read(cx)
            .strings
            .toast
            .clone();
        if mode == SnipCommitMode::OcrToClipboard {
            ToastManager::progress(
                toast_strings.ocr_running.clone(),
                Some(toast_strings.ocr_running_detail.clone()),
                cx,
            );
        }
        let platform = Arc::clone(&cx.global::<AppServices>().platform);
        let history_dir = cx.global::<AppServices>().paths.history_dir.clone();
        let (output_cfg, max_history) = {
            let cfg = &cx.global::<AppStore>().config.read(cx).config;
            (cfg.output.clone(), cfg.snip.max_history_items)
        };
        let pins_entity = cx.global::<AppStore>().pins.clone();
        let coord_entity = entity.clone();
        // A pin only needs the finished picture, so it goes up before the copy for the history
        // list is compressed and written to disk.
        let (pin_tx, pin_rx) = async_channel::bounded::<(BgraFrame, f32)>(1);

        let platform_bg = Arc::clone(&platform);
        let busy = crate::updates::activity();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let _busy=busy;
            let work = cx.background_executor().spawn(async move {
                let refs: Vec<_> = captured_displays.iter().collect();
                let (cropped, out_scale) = OffscreenCompositor::crop_displays(&refs, selection)?;
                let scaled_annotations: Vec<_> = logical_annotations
                    .iter()
                    .map(|item| item.scaled(out_scale))
                    .collect();
                let composited = OffscreenCompositor::composite_with_scale(
                    &cropped,
                    &scaled_annotations,
                    out_scale,
                )?;
                if mode == SnipCommitMode::PinToScreen {
                    let _ = pin_tx.try_send((composited.clone(), out_scale));
                }
                let png =
                    encode_frame(&composited, OutputImageFormat::Png, output_cfg.jpeg_quality)?;

                // Write PNG directly to the OS clipboard BEFORE history disk I/O so `Enter` ->
                // immediate `Cmd+V` paste in another app never waits on filesystem latency!
                let early_copy_res = if mode == SnipCommitMode::CopyToClipboard {
                    Some(
                        platform_bg
                            .clipboard
                            .write_image_png(&png)
                            .map_err(|e| e.to_string()),
                    )
                } else {
                    None
                };

                let save_bytes = if mode == SnipCommitMode::QuickSave
                    && output_cfg.default_format != OutputImageFormat::Png
                {
                    encode_frame(
                        &composited,
                        output_cfg.default_format,
                        output_cfg.jpeg_quality,
                    )?
                } else {
                    Vec::new()
                };

                // Persist compressed PNG into history dir asynchronously.
                let ts = unix_millis();
                let hist_path = history_dir.join(format!("snip_{ts}.png"));
                let _ = std::fs::create_dir_all(&history_dir);
                let hist_entry = if std::fs::write(&hist_path, &png).is_ok() {
                    Some(SnipHistoryEntry {
                        id: ts as u64,
                        created_at_ms: ts,
                        image_path: hist_path,
                        width: composited.width,
                        height: composited.height,
                        selection,
                        annotations: logical_annotations,
                    })
                } else {
                    None
                };

                Ok::<_, pinpaste_render::RenderError>((
                    composited,
                    out_scale,
                    png,
                    save_bytes,
                    hist_entry,
                    early_copy_res,
                ))
            });

            // Closed without a picture when the image could not be put together; the error is
            // reported below.
            if mode == SnipCommitMode::PinToScreen
                && let Ok((frame, scale)) = pin_rx.recv().await
            {
                cx.update(|cx| {
                    PinManager::spawn_image_pin(pins_entity, frame, scale, selection, cx);
                });
            }

            match work.await {
                Ok((composited, _, png, save_bytes, hist_entry, early_copy_res)) => {
                    if let Some(entry) = hist_entry {
                        cx.update(|cx| {
                            coord_entity.update(cx, |this, cx| {
                                this.update_history(max_history, Some(entry), cx);
                            });
                        });
                    }
                    match mode {
                        SnipCommitMode::CopyToClipboard => {
                            let dims = format!("{} × {}", composited.width, composited.height);
                            let copy_res = early_copy_res.unwrap_or_else(|| {
                                platform
                                    .clipboard
                                    .write_image_png(&png)
                                    .map_err(|e| e.to_string())
                            });
                            match copy_res {
                                Ok(()) => {
                                    cx.update(|cx| {
                                        ToastManager::success(
                                            toast_strings.snip_copied.clone(),
                                            Some(dims),
                                            cx,
                                        );
                                    });
                                }
                                Err(err) => {
                                    tracing::error!(%err, "failed to copy snipped image to clipboard");
                                    cx.update(|cx| {
                                        ToastManager::error(
                                            toast_strings.snip_copy_failed.clone(),
                                            Some(err),
                                            cx,
                                        );
                                    });
                                }
                            }
                        }
                        SnipCommitMode::QuickSave => {
                            let filename = format_output_filename_with_offset(
                                &output_cfg.filename_template,
                                output_cfg.default_format,
                                pinpaste_platform::local_utc_offset_secs(),
                                None,
                            );
                            let bytes = if output_cfg.default_format == OutputImageFormat::Png {
                                png
                            } else {
                                save_bytes
                            };
                            let write_res = execute_quick_save(output_cfg, filename, bytes, cx).await;
                            cx.update(|cx| match write_res {
                                Ok(Some(path)) => {
                                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("image");
                                    tracing::info!(?path, "saved snipped image");
                                    ToastManager::success(toast_strings.snip_saved, Some(name.to_owned()), cx);
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    tracing::error!(%err, "failed to save snipped image");
                                    ToastManager::error(toast_strings.snip_save_failed, Some(err), cx);
                                }
                            });
                        }
                        SnipCommitMode::SaveAs => {
                            let initial_dir = safe_save_as_initial_dir(&output_cfg);
                            let suggested = format_output_filename_with_offset(
                                &output_cfg.filename_template,
                                output_cfg.default_format,
                                pinpaste_platform::local_utc_offset_secs(),
                                None,
                            );
                            let rx = cx.update(|cx| {
                                cx.activate(true);
                                cx.prompt_for_new_path(
                                    &initial_dir,
                                    Some(&suggested),
                                )
                            });
                            if let Ok(Ok(Some(chosen_path))) = rx.await {
                                let fmt = format_from_path(&chosen_path, output_cfg.default_format);
                                let quality = output_cfg.jpeg_quality;
                                let display_name = chosen_path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("image")
                                    .to_string();
                                let write_res = cx
                                    .background_executor()
                                    .spawn(async move {
                                        let bytes = if fmt == OutputImageFormat::Png {
                                            png
                                        } else {
                                            encode_frame(&composited, fmt, quality).map_err(|e| e.to_string())?
                                        };
                                        std::fs::write(&chosen_path, bytes)
                                            .map_err(|e| e.to_string())?;
                                        tracing::info!(?chosen_path, "saved image via save-as dialog");
                                        Ok::<(), String>(())
                                    })
                                    .await;
                                cx.update(|cx| match write_res {
                                    Ok(()) => ToastManager::success(
                                        toast_strings.snip_saved_as.clone(),
                                        Some(display_name),
                                        cx,
                                    ),
                                    Err(err) => ToastManager::error(
                                        toast_strings.snip_save_failed.clone(),
                                        Some(err),
                                        cx,
                                    ),
                                });
                            }
                        }
                        SnipCommitMode::OcrToClipboard => {
                            let ocr_platform = Arc::clone(&platform);
                            let text_res = cx
                                .background_executor()
                                .spawn(async move { ocr_platform.ocr.recognize_text(&png) })
                                .await;
                            match text_res {
                                Ok(text) if !text.trim().is_empty() => {
                                    let char_count = text.chars().count();
                                    let preview = truncate_preview(&text, 44);
                                    match platform.clipboard.write_text(&text) {
                                        Ok(()) => {
                                            tracing::info!(chars = char_count, "OCR text copied to clipboard");
                                            cx.update(|cx| {
                                                ToastManager::success(
                                                    format!("{} ({char_count})", toast_strings.ocr_success),
                                                    Some(preview),
                                                    cx,
                                                );
                                            });
                                        }
                                        Err(err) => {
                                            tracing::error!(%err, "failed to copy OCR text to clipboard");
                                            cx.update(|cx| {
                                                ToastManager::error(
                                                    toast_strings.snip_copy_failed.clone(),
                                                    Some(err.to_string()),
                                                    cx,
                                                );
                                            });
                                        }
                                    }
                                }
                                Ok(_) => {
                                    tracing::info!("OCR completed: no text detected");
                                    cx.update(|cx| {
                                        ToastManager::warning(
                                            toast_strings.ocr_empty.clone(),
                                            None,
                                            cx,
                                        );
                                    });
                                }
                                Err(err) => {
                                    tracing::warn!(%err, "OCR failed");
                                    cx.update(|cx| {
                                        ToastManager::error(
                                            toast_strings.ocr_failed.clone(),
                                            Some(err.to_string()),
                                            cx,
                                        );
                                    });
                                }
                            }
                        }
                        // Already on screen.
                        SnipCommitMode::PinToScreen => {}
                    }
                }
                Err(err) => {
                    tracing::error!(%err, "failed to composite snipped image");
                    cx.update(|cx| {
                        ToastManager::error(
                            toast_strings.snip_save_failed.clone(),
                            Some(err.to_string()),
                            cx,
                        );
                    });
                }
            }
        })
        .detach();
    }
}

/// Manages all floating always-on-top pin windows, click-through escape hatch, visibility,
/// and debounced backup/restore across restarts.
#[derive(Default)]
pub struct PinManager {
    next_pin_id: u64,
    active_group: PinGroupId,
    pins: HashMap<PinId, Entity<PinItem>>,
    windows: HashMap<PinId, WindowHandle<PinWindowView>>,
    pending_opens: HashSet<PinId>,
    context_menu: Option<WindowHandle<PinContextMenuView>>,
    backup_generation: u64,
    saved_generation: Arc<std::sync::atomic::AtomicU64>,
    backup_timer: Option<gpui::Task<()>>,
    backup_write: Option<gpui::Task<()>>,
}

impl PinManager {
    pub fn active_group(&self) -> PinGroupId {
        self.active_group
    }

    pub fn open_window_count(&self) -> usize {
        self.windows.len()
    }

    pub fn update_busy(&self, cx: &App) -> bool {
        !self.pending_opens.is_empty()
            || self.context_menu.is_some()
            || self.backup_timer.is_some()
            || self
                .backup_write
                .as_ref()
                .is_some_and(|task| !task.is_ready())
            || self.pins.values().any(|p| p.read(cx).color_picker_active)
            || self
                .windows
                .values()
                .any(|h| h.read(cx).is_ok_and(|v| v.update_busy()))
    }

    pub fn backup_current(&self) -> bool {
        self.saved_generation
            .load(std::sync::atomic::Ordering::Acquire)
            == self.backup_generation
    }

    pub fn total_pin_count(&self) -> usize {
        self.pins.len()
    }

    pub fn open_handles(&self) -> Vec<(PinId, WindowHandle<PinWindowView>)> {
        self.windows.iter().map(|(id, h)| (*id, *h)).collect()
    }

    /// Open an unclipped floating context menu popup window at the global right-click point.
    pub fn open_context_menu(
        entity: Entity<Self>,
        pin_id: PinId,
        anchor_global: LogicalPoint,
        cx: &mut App,
    ) {
        Self::close_context_menu(entity.clone(), cx);

        let Some(pin_entity) = entity.read(cx).pins.get(&pin_id).cloned() else {
            return;
        };
        let is_annotating = entity
            .read(cx)
            .windows
            .get(&pin_id)
            .copied()
            .and_then(|h| {
                cx.update_window(h.into(), |view, _, cx| {
                    view.downcast::<PinWindowView>()
                        .ok()
                        .map(|v| v.read(cx).is_annotating())
                })
                .ok()
                .flatten()
            })
            .unwrap_or(false);
        let is_image = matches!(
            pin_entity.read(cx).content,
            PinContent::Image { .. } | PinContent::ImageFile { .. }
        );
        let menu_h = if is_image {
            PIN_MENU_HEIGHT_IMAGE
        } else {
            PIN_MENU_HEIGHT_NON_IMAGE
        };

        let monitors = cx
            .global::<AppServices>()
            .platform
            .capturer
            .list_monitors()
            .unwrap_or_default();
        let target_mon = pick_monitor_for_point(&monitors, Some(anchor_global));
        let raw_bounds = LogicalRect::new(
            anchor_global.x + 2.0,
            anchor_global.y + 2.0,
            PIN_MENU_WIDTH,
            menu_h,
        );
        let bounds = match &target_mon {
            Some(mon) => raw_bounds.clamp_within(mon.logical_bounds),
            None => raw_bounds,
        };

        let options = pin_window_options(bounds, target_mon.as_ref());
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        let mgr_weak = entity.downgrade();
        let open_task = cx.open_window(options, move |window, cx| {
            window.set_window_title(pinpaste_platform::inspector::PIN_MENU_TITLE);
            cx.new(|cx| {
                PinContextMenuView::new(pin_id, pin_entity, mgr_weak, is_annotating, window, cx)
            })
        });

        cx.spawn(async move |cx: &mut AsyncApp| {
            if let Ok(handle) = open_task.await {
                cx.update(|cx| {
                    let prev = entity.update(cx, |this, _| this.context_menu.replace(handle));
                    if let Some(old) = prev {
                        gpui_compat::close_windows_deferred(vec![old.into()], cx);
                    }
                    cx.activate(true);
                });
                gpui_compat::apply_native_window_op_async(handle.into(), cx, move |raw| {
                    let _ = ext.configure_pin_window(raw, bounds);
                    let _ = ext.focus_window(raw);
                });
            }
        })
        .detach();
    }

    pub fn close_context_menu(entity: Entity<Self>, cx: &mut App) {
        let existing = entity.update(cx, |this, _| this.context_menu.take());
        if let Some(handle) = existing {
            gpui_compat::close_windows_deferred(vec![handle.into()], cx);
        }
    }

    pub fn dispatch_action_to_pin(
        entity: Entity<Self>,
        pin_id: PinId,
        action: Box<dyn Action>,
        cx: &mut App,
    ) {
        let Some(handle) = entity.read(cx).windows.get(&pin_id).copied() else {
            return;
        };
        cx.spawn(async move |cx: &mut AsyncApp| {
            let _ = cx.update_window(handle.into(), |_, window, cx| {
                window.dispatch_action(action, cx);
            });
        })
        .detach();
    }

    pub fn adjust_pin_opacity(entity: Entity<Self>, pin_id: PinId, delta: f32, cx: &mut App) {
        let (pin_opt, handle_opt) = {
            let guard = entity.read(cx);
            (
                guard.pins.get(&pin_id).cloned(),
                guard.windows.get(&pin_id).copied(),
            )
        };
        let Some(pin_entity) = pin_opt else {
            return;
        };
        let next_opacity = pin_entity.update(cx, |pin, cx| {
            pin.set_opacity(pin.opacity + delta);
            cx.notify();
            pin.opacity
        });
        if let Some(handle) = handle_opt {
            let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
            gpui_compat::schedule_native_window_op(handle.into(), cx, move |raw| {
                let _ = ext.set_window_opacity(raw, next_opacity);
            });
        }
        Self::schedule_backup(entity, cx);
    }

    /// Schedule a debounced (500ms) atomic backup of all pins to `pins_backup.toml`.
    pub fn schedule_backup(entity: Entity<Self>, cx: &mut App) {
        if !cx
            .global::<AppStore>()
            .config
            .read(cx)
            .config
            .pin
            .auto_backup_pins
        {
            return;
        }
        let gen_id = entity.update(cx, |this, _| {
            this.backup_generation = this.backup_generation.wrapping_add(1);
            this.backup_generation
        });

        let saved = entity.read(cx).saved_generation.clone();
        let backup_file = cx.global::<AppServices>().paths.pin_backup_file.clone();
        let pins_cache_dir = cx.global::<AppServices>().paths.cache_dir.join("pins");
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);

        let weak = entity.downgrade();
        let timer = cx.spawn(async move |cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;

            let Some(entity) = weak.upgrade() else {
                return;
            };
            cx.update(|cx| {
                entity.update(cx, |this, _| {
                    if let Some(task) = this.backup_timer.take() {
                        task.detach();
                    }
                })
            });
            // Re-check `auto_backup_pins` after the 500ms debounce in case the user just turned it off!
            let still_enabled = cx.update(|cx| {
                cx.global::<AppStore>()
                    .config
                    .read(cx)
                    .config
                    .pin
                    .auto_backup_pins
            });
            if !still_enabled {
                return;
            }

            // Sync live native window origins (captures user drags via `start_window_move`)
            // before serializing the backup manifest.
            let open_pairs: Option<Vec<(Entity<PinItem>, WindowHandle<PinWindowView>)>> = cx
                .update(|cx| {
                    let mgr = entity.read(cx);
                    if mgr.backup_generation != gen_id {
                        return None;
                    }
                    Some(
                        mgr.windows
                            .iter()
                            .filter_map(|(id, h)| Some((mgr.pins.get(id)?.clone(), *h)))
                            .collect(),
                    )
                });
            let Some(open_pairs) = open_pairs else {
                return;
            };
            for (pin_entity, handle) in open_pairs {
                let mut live_origin = None;
                gpui_compat::apply_native_window_op_async(handle.into(), cx, |raw| {
                    if let Ok(frame) = ext.window_frame_global(raw) {
                        live_origin = Some(LogicalPoint::new(frame.x, frame.y));
                    }
                });
                if let Some(origin) = live_origin {
                    cx.update(|cx| {
                        pin_entity.update(cx, |pin, _| pin.transform.origin = origin);
                    });
                }
            }

            let snapshot: Option<(PinGroupId, Vec<PinItem>)> = cx.update(|cx| {
                let mgr = entity.read(cx);
                if mgr.backup_generation != gen_id {
                    return None;
                }
                let mut sorted: Vec<PinItem> =
                    mgr.pins.values().map(|p| p.read(cx).clone()).collect();
                sorted.sort_by_key(|p| p.id.0);
                Some((mgr.active_group, sorted))
            });
            let Some((active_group, items)) = snapshot else {
                return;
            };

            // A large image may take longer than the debounce interval to encode.
            // Serialize writes so an older snapshot cannot overwrite a newer one.
            let previous = cx.update(|cx| entity.update(cx, |this, _| this.backup_write.take()));
            let write = cx.background_executor()
                .spawn(async move {
                    if let Some(task) = previous {
                        task.await;
                    }
                    let _ = std::fs::create_dir_all(&pins_cache_dir);
                    let mut manifest = PinBackupManifest {
                        active_group,
                        ..PinBackupManifest::default()
                    };
                    let mut referenced_cache_files: HashSet<PathBuf> = HashSet::new();
                    for item in items {
                        let payload = match &item.content {
                            PinContent::Image {
                                source: ImageStorage::InMemory(frame),
                                width,
                                height,
                                source_scale,
                                ..
                            } => {
                                let img_path = pins_cache_dir
                                    .join(format!("pin_{}_{}.png", item.created_at_ms, item.id.0));
                                if !img_path.exists() {
                                    let tmp = img_path.with_extension("png.tmp");
                                    let result = encode_frame(frame, OutputImageFormat::Png, 92)
                                        .map_err(std::io::Error::other)
                                        .and_then(|png| std::fs::write(&tmp, png))
                                        .and_then(|()| std::fs::rename(&tmp, &img_path));
                                    if let Err(err) = result {
                                        let _ = std::fs::remove_file(tmp);
                                        tracing::warn!(%err, "keeping previous pin backup after cache write failure");
                                        return;
                                    }
                                }
                                referenced_cache_files.insert(img_path.clone());
                                PersistedPinPayload::CachedImage {
                                    path: img_path,
                                    width: *width,
                                    height: *height,
                                    source_scale: *source_scale,
                                }
                            }
                            PinContent::Image {
                                source: ImageStorage::DiskBacked { cache_path },
                                width,
                                height,
                                source_scale,
                                ..
                            } => {
                                referenced_cache_files.insert(cache_path.clone());
                                PersistedPinPayload::CachedImage {
                                    path: cache_path.clone(),
                                    width: *width,
                                    height: *height,
                                    source_scale: *source_scale,
                                }
                            }
                            PinContent::PlainText { text, font_size } => {
                                PersistedPinPayload::PlainText {
                                    text: text.clone(),
                                    font_size: *font_size,
                                }
                            }
                            PinContent::RichHtml { raw_html, .. } => {
                                PersistedPinPayload::RichHtml {
                                    raw_html: raw_html.clone(),
                                }
                            }
                            PinContent::ColorSwatch { color, source_text } => {
                                PersistedPinPayload::ColorSwatch {
                                    color: *color,
                                    source_text: source_text.clone(),
                                }
                            }
                            #[cfg(feature = "mas")]
                            PinContent::ImageFile {
                                source: ImageStorage::InMemory(frame),
                                width,
                                height,
                                source_scale,
                                ..
                            } => {
                                let img_path = pins_cache_dir
                                    .join(format!("pin_{}_{}.png", item.created_at_ms, item.id.0));
                                if !img_path.exists() {
                                    let tmp = img_path.with_extension("png.tmp");
                                    let result = encode_frame(frame, OutputImageFormat::Png, 92)
                                        .map_err(std::io::Error::other)
                                        .and_then(|png| std::fs::write(&tmp, png))
                                        .and_then(|()| std::fs::rename(&tmp, &img_path));
                                    if let Err(err) = result {
                                        let _ = std::fs::remove_file(tmp);
                                        tracing::warn!(%err, "keeping previous pin backup after cache write failure");
                                        return;
                                    }
                                }
                                referenced_cache_files.insert(img_path.clone());
                                PersistedPinPayload::CachedImage {
                                    path: img_path,
                                    width: *width,
                                    height: *height,
                                    source_scale: *source_scale,
                                }
                            }
                            #[cfg(feature = "mas")]
                            PinContent::ImageFile {
                                source: ImageStorage::DiskBacked { cache_path },
                                width,
                                height,
                                source_scale,
                                ..
                            } => {
                                referenced_cache_files.insert(cache_path.clone());
                                PersistedPinPayload::CachedImage {
                                    path: cache_path.clone(),
                                    width: *width,
                                    height: *height,
                                    source_scale: *source_scale,
                                }
                            }
                            #[cfg(not(feature = "mas"))]
                            PinContent::ImageFile {
                                path, source_scale, ..
                            } => PersistedPinPayload::ImageFile {
                                path: path.clone(),
                                source_scale: *source_scale,
                            },
                        };
                        manifest.pins.push(PersistedPinRecord {
                            id: item.id,
                            group_id: item.group_id,
                            transform: item.transform,
                            opacity: item.opacity,
                            visible: item.visible,
                            thumbnail_mode: item.thumbnail_mode,
                            created_at_ms: item.created_at_ms,
                            payload,
                            annotations: item.annotations.items.clone(),
                        });
                    }
                    let old = PinBackupManifest::load_or_default(&backup_file);
                    if let Err(err) = manifest.save_atomic(&backup_file) {
                        tracing::warn!(%err, "failed to persist pin backup manifest");
                    } else {
                        saved.store(gen_id,std::sync::atomic::Ordering::Release);
                        // Only evict files owned by the previous manifest.
                        for record in old.pins {
                            if let PersistedPinPayload::CachedImage { path, .. } = record.payload
                                && path.parent() == Some(pins_cache_dir.as_path())
                                && !referenced_cache_files.contains(&path)
                            {
                                let _ = std::fs::remove_file(&path);
                            }
                        }
                    }
                });
            cx.update(|cx| entity.update(cx, |this, _| this.backup_write = Some(write)));
        });
        entity.update(cx, |this, _| this.backup_timer = Some(timer));
    }

    /// Restore previously backed-up pins on app launch — preserving ALL groups and hidden pins
    /// in memory (reusing their `(created_at_ms, id)` cache filenames without duplicate re-encoding)
    /// while opening live GPU windows ONLY for visible pins in `active_group` (capped to `max_live_gpu_windows`).
    pub fn restore_from_backup(entity: Entity<Self>, cx: &mut App) {
        let backup_file = cx.global::<AppServices>().paths.pin_backup_file.clone();
        if !backup_file.exists() {
            return;
        }
        let max_live = cx
            .global::<AppStore>()
            .config
            .read(cx)
            .config
            .pin
            .max_live_gpu_windows
            .max(1);

        let busy = crate::updates::activity();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let _busy = busy;
            let restored = cx
                .background_executor()
                .spawn(async move {
                    let manifest = PinBackupManifest::load_or_default(&backup_file);
                    let is_v1 = manifest.schema_version < 2;
                    let mut items = Vec::with_capacity(manifest.pins.len());
                    for rec in manifest.pins {
                        let content_opt = match rec.payload {
                            PersistedPinPayload::CachedImage {
                                path, source_scale, ..
                            } => decode_image_file(&path)
                                .ok()
                                .map(|frame| PinContent::Image {
                                    width: frame.width,
                                    height: frame.height,
                                    source_scale: source_scale.max(0.5),
                                    source: ImageStorage::InMemory(Arc::new(frame)),
                                    annotations: AnnotationLayer::default(),
                                }),
                            PersistedPinPayload::ImageFile { path, source_scale } => {
                                decode_image_file(&path)
                                    .ok()
                                    .map(|frame| PinContent::ImageFile {
                                        width: frame.width,
                                        height: frame.height,
                                        source_scale: source_scale.max(0.5),
                                        path,
                                        source: ImageStorage::InMemory(Arc::new(frame)),
                                    })
                            }
                            PersistedPinPayload::PlainText { text, font_size } => {
                                Some(PinContent::PlainText { text, font_size })
                            }
                            PersistedPinPayload::RichHtml { raw_html } => {
                                let document = RichDocument::from_html(&raw_html);
                                Some(PinContent::RichHtml { raw_html, document })
                            }
                            PersistedPinPayload::ColorSwatch { color, source_text } => {
                                Some(PinContent::ColorSwatch { color, source_text })
                            }
                        };
                        if let Some(content) = content_opt {
                            let mut layer = AnnotationLayer::default();
                            for item in rec.annotations {
                                layer.push_item(item);
                            }
                            let mut item = PinItem {
                                id: rec.id,
                                group_id: rec.group_id,
                                content,
                                transform: rec.transform,
                                opacity: rec.opacity.clamp(0.1, 1.0),
                                click_through: false,
                                visible: rec.visible,
                                thumbnail_mode: rec.thumbnail_mode,
                                color_picker_active: false,
                                color_format: ColorFormat::Hex,
                                annotations: layer,
                                created_at_ms: rec.created_at_ms,
                            };
                            if is_v1 {
                                item.upgrade_from_backup_v1();
                            }
                            items.push(item);
                        }
                    }
                    (manifest.active_group, items)
                })
                .await;

            let (active_group, mut items) = restored;
            items.sort_by_key(|p| p.id.0);

            // If more than `max_live` pins in `active_group` were marked visible, keep the newest
            // `max_live` open and gracefully park older ones hidden in memory.
            let active_visible_ids: Vec<PinId> = items
                .iter()
                .filter(|p| p.group_id == active_group && p.visible)
                .map(|p| p.id)
                .collect();
            let overflow = active_visible_ids.len().saturating_sub(max_live);
            let parked_ids: HashSet<PinId> =
                active_visible_ids.into_iter().take(overflow).collect();
            for item in &mut items {
                if parked_ids.contains(&item.id) {
                    item.visible = false;
                }
            }

            let to_open: Vec<(PinId, Entity<PinItem>)> = cx.update(|cx| {
                let mut open_list = Vec::new();
                entity.update(cx, |this, cx| {
                    this.active_group = active_group;
                    for mut item in items {
                        if item.id.0 == 0 || this.pins.contains_key(&item.id) {
                            this.next_pin_id += 1;
                            item.id = PinId(this.next_pin_id);
                        } else {
                            this.next_pin_id = this.next_pin_id.max(item.id.0);
                        }
                        let id = item.id;
                        let should_open = item.visible && item.group_id == active_group;
                        let pin_entity = cx.new(|_| item);
                        this.pins.insert(id, pin_entity.clone());
                        if should_open {
                            open_list.push((id, pin_entity));
                        }
                    }
                    cx.notify();
                });
                open_list
            });

            if !to_open.is_empty() {
                cx.update(|cx| {
                    Self::reopen_pin_entities(entity, to_open, cx);
                });
            }
        })
        .detach();
    }

    pub fn paste_from_clipboard(entity: Entity<Self>, cx: &mut App) {
        if crate::updates::committing(cx) {
            return;
        }
        let platform = Arc::clone(&cx.global::<AppServices>().platform);
        let cursor = platform.cursor_position();

        let busy = crate::updates::activity();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let _busy = busy;
            let platform_bg = Arc::clone(&platform);
            let read_res = cx
                .background_executor()
                .spawn(async move {
                    let monitors = platform_bg.capturer.list_monitors().unwrap_or_default();
                    let payload = platform_bg.clipboard.read_pinnable_content()?;
                    Ok::<_, pinpaste_platform::PlatformError>((monitors, payload))
                })
                .await;

            let Ok((monitors, Some(payload))) = read_res else {
                match read_res {
                    Err(err) => {
                        tracing::warn!(%err, "failed to read clipboard for pin");
                        cx.update(|cx| {
                            let t = cx
                                .global::<AppStore>()
                                .config
                                .read(cx)
                                .strings
                                .toast
                                .clone();
                            ToastManager::error(t.clipboard_empty, Some(err.to_string()), cx);
                        });
                    }
                    Ok((_, None)) => {
                        cx.update(|cx| {
                            let t = cx
                                .global::<AppStore>()
                                .config
                                .read(cx)
                                .strings
                                .toast
                                .clone();
                            ToastManager::warning(t.clipboard_empty, None, cx);
                        });
                    }
                    _ => {}
                }
                return;
            };

            let target_monitor = pick_monitor_for_point(&monitors, cursor);
            let target_scale = target_monitor
                .as_ref()
                .map_or(1.0, |m| m.scale_factor.max(1.0));

            let contents: Vec<PinContent> = cx
                .background_executor()
                .spawn(async move {
                    match payload {
                        ClipboardPayload::Image(frame) => {
                            let (w, h) = (frame.width, frame.height);
                            vec![PinContent::Image {
                                source: ImageStorage::InMemory(Arc::new(frame)),
                                width: w,
                                height: h,
                                source_scale: target_scale,
                                annotations: AnnotationLayer::default(),
                            }]
                        }
                        ClipboardPayload::ImageFiles(paths) => paths
                            .into_iter()
                            .take(8)
                            .filter_map(|path| {
                                let frame = decode_image_file(&path).ok()?;
                                let (w, h) = (frame.width, frame.height);
                                Some(PinContent::ImageFile {
                                    path,
                                    source: ImageStorage::InMemory(Arc::new(frame)),
                                    width: w,
                                    height: h,
                                    source_scale: target_scale,
                                })
                            })
                            .collect(),
                        ClipboardPayload::Color { color, source_text } => {
                            vec![PinContent::ColorSwatch { color, source_text }]
                        }
                        ClipboardPayload::Html { html, .. } => {
                            let document = RichDocument::from_html(&html);
                            vec![PinContent::RichHtml {
                                raw_html: html,
                                document,
                            }]
                        }
                        ClipboardPayload::PlainText(text) => vec![PinContent::PlainText {
                            text,
                            font_size: 14.0,
                        }],
                    }
                })
                .await;

            if contents.is_empty() {
                cx.update(|cx| {
                    let t = cx
                        .global::<AppStore>()
                        .config
                        .read(cx)
                        .strings
                        .toast
                        .clone();
                    ToastManager::warning(t.clipboard_empty, None, cx);
                });
                return;
            }
            let total_spawned = contents.len();
            for (idx, content) in contents.into_iter().enumerate() {
                let (base_w, base_h) = content.logical_base_size();
                let (w, h) = fit_within_monitor(base_w, base_h, target_monitor.as_ref());
                let stagger = idx as f32 * 28.0;
                let staggered_cursor =
                    cursor.map(|c| LogicalPoint::new(c.x + stagger, c.y + stagger));
                let bounds = place_near_cursor(w, h, staggered_cursor, target_monitor.as_ref());
                let pin_mgr = entity.clone();

                cx.update(|cx| {
                    Self::spawn_pin(pin_mgr, content, bounds, target_monitor.as_ref(), cx);
                });
            }
            if total_spawned > 1 {
                cx.update(|cx| {
                    let t = cx
                        .global::<AppStore>()
                        .config
                        .read(cx)
                        .strings
                        .toast
                        .clone();
                    ToastManager::success(
                        format!("{} ({total_spawned})", t.pins_batch_pasted),
                        None,
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    pub fn spawn_image_pin(
        entity: Entity<Self>,
        frame: BgraFrame,
        source_scale: f32,
        selection: LogicalRect,
        cx: &mut App,
    ) {
        let monitors = cx
            .global::<AppServices>()
            .platform
            .capturer
            .list_monitors()
            .unwrap_or_default();
        #[cfg(not(target_os = "windows"))]
        let target_monitor = {
            let center = LogicalPoint::new(
                selection.x + selection.width * 0.5,
                selection.y + selection.height * 0.5,
            );
            pick_monitor_for_point(&monitors, Some(center))
        };
        #[cfg(target_os = "windows")]
        let (target_monitor, selection, source_scale) =
            pinpaste_core::snip::windows_pin_placement(&monitors, selection, source_scale);

        let content = PinContent::Image {
            width: frame.width,
            height: frame.height,
            source_scale: source_scale.max(0.5),
            source: ImageStorage::InMemory(Arc::new(frame)),
            annotations: AnnotationLayer::default(),
        };
        Self::spawn_pin(entity, content, selection, target_monitor.as_ref(), cx);
    }

    pub fn spawn_pin(
        entity: Entity<Self>,
        content: PinContent,
        bounds: LogicalRect,
        monitor: Option<&MonitorInfo>,
        cx: &mut App,
    ) {
        let default_opacity = cx
            .global::<AppStore>()
            .config
            .read(cx)
            .config
            .pin
            .default_opacity;
        let (base_w, _) = content.logical_base_size();
        let transform = PinTransform {
            origin: LogicalPoint::new(bounds.x, bounds.y),
            scale: bounds.width / base_w,
            ..Default::default()
        };
        let active_group = entity.read(cx).active_group;
        Self::spawn_pin_with_state(
            entity,
            content,
            active_group,
            bounds,
            transform,
            default_opacity,
            false,
            AnnotationLayer::default(),
            monitor,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_pin_with_state(
        entity: Entity<Self>,
        content: PinContent,
        group_id: PinGroupId,
        bounds: LogicalRect,
        transform: PinTransform,
        opacity: f32,
        thumbnail_mode: bool,
        annotations: AnnotationLayer,
        monitor: Option<&MonitorInfo>,
        cx: &mut App,
    ) {
        // Respect `max_live_gpu_windows` cap synchronously (counting in-flight opens too!).
        let (max_live, shadow_enabled) = {
            let pin_cfg = &cx.global::<AppStore>().config.read(cx).config.pin;
            (pin_cfg.max_live_gpu_windows.max(1), pin_cfg.shadow_enabled)
        };
        let active_group = entity.read(cx).active_group;
        let open_now = group_id == active_group;
        if open_now {
            let evict_ids: Vec<PinId> = {
                let mgr = entity.read(cx);
                let live_total = mgr.windows.len() + mgr.pending_opens.len();
                if live_total >= max_live {
                    let mut candidates: Vec<PinId> = mgr
                        .windows
                        .keys()
                        .chain(mgr.pending_opens.iter())
                        .copied()
                        .collect();
                    candidates.sort_by_key(|id| id.0);
                    candidates.dedup();
                    candidates
                        .into_iter()
                        .take(live_total + 1 - max_live)
                        .collect()
                } else {
                    Vec::new()
                }
            };
            for evict_id in evict_ids {
                Self::hide_pin_internal(entity.clone(), evict_id, false, cx);
            }
        }

        let pin_id = entity.update(cx, |this, _| {
            this.next_pin_id += 1;
            PinId(this.next_pin_id)
        });

        let item = PinItem {
            id: pin_id,
            group_id,
            content,
            transform,
            opacity: opacity.clamp(0.1, 1.0),
            click_through: false,
            visible: true,
            thumbnail_mode,
            color_picker_active: false,
            color_format: ColorFormat::Hex,
            annotations,
            created_at_ms: unix_millis(),
        };

        let pin_entity = cx.new(|_| item);
        entity.update(cx, |this, cx| {
            this.pins.insert(pin_id, pin_entity.clone());
            if open_now {
                this.pending_opens.insert(pin_id);
            }
            cx.notify();
        });

        Self::schedule_backup(entity.clone(), cx);

        if !open_now {
            return;
        }

        let options = pin_window_options(bounds, monitor);
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        let pin_clone = pin_entity.clone();
        let mgr_weak = entity.downgrade();

        let open_task = cx.open_window(options, move |window, cx| {
            cx.new(|cx| PinWindowView::new(pin_clone, mgr_weak, window, cx))
        });

        cx.spawn(async move |cx: &mut AsyncApp| match open_task.await {
            Ok(handle) => {
                let should_show = cx.update(|cx| {
                    entity.update(cx, |this, cx| {
                        let still_pending = this.pending_opens.remove(&pin_id);
                        let pin_ok = this.pins.get(&pin_id).is_some_and(|p| {
                            let pr = p.read(cx);
                            pr.visible && pr.group_id == this.active_group
                        });
                        let ok = still_pending && pin_ok;
                        if ok {
                            this.windows.insert(pin_id, handle);
                            cx.notify();
                        }
                        ok
                    })
                });
                if !should_show {
                    let _ = cx.update_window(handle.into(), |_, window, _| window.remove_window());
                    return;
                }
                gpui_compat::apply_native_window_op_async(handle.into(), cx, move |raw| {
                    if let Err(err) = ext.configure_pin_window(raw, bounds) {
                        tracing::warn!(%err, "failed to configure native pin window");
                    }
                    let _ = ext.set_window_shadow(raw, shadow_enabled);
                    let _ = ext.set_window_opacity(raw, opacity);
                });
            }
            Err(err) => {
                cx.update(|cx| {
                    entity.update(cx, |this, _| {
                        this.pending_opens.remove(&pin_id);
                    });
                });
                tracing::error!(%err, "failed to open floating pin window");
            }
        })
        .detach();
    }

    pub fn hide_pin(entity: Entity<Self>, pin_id: PinId, cx: &mut App) {
        Self::hide_pin_internal(entity, pin_id, true, cx);
    }

    fn hide_pin_internal(entity: Entity<Self>, pin_id: PinId, show_toast: bool, cx: &mut App) {
        Self::close_pin_window_internal(entity, pin_id, true, show_toast, cx);
    }

    /// Close a pin's live GPU window. When `mark_hidden` is `true` (user pressed `Esc` / Hide),
    /// `pin.visible` becomes `false`; when `mark_hidden` is `false` (switching active pin group),
    /// `pin.visible` is preserved so switching back or restarting restores the pin faithfully!
    fn close_pin_window_internal(
        entity: Entity<Self>,
        pin_id: PinId,
        mark_hidden: bool,
        show_toast: bool,
        cx: &mut App,
    ) {
        Self::close_context_menu(entity.clone(), cx);
        let (pin_opt, handle_opt) = entity.update(cx, |this, cx| {
            this.pending_opens.remove(&pin_id);
            let handle = this.windows.remove(&pin_id);
            let pin = this.pins.get(&pin_id).cloned();
            cx.notify();
            (pin, handle)
        });

        if mark_hidden && let Some(pin_entity) = pin_opt.clone() {
            pin_entity.update(cx, |pin, cx| {
                pin.visible = false;
                cx.notify();
            });
        }
        Self::schedule_backup(entity, cx);
        if show_toast && handle_opt.is_some() {
            let title = cx
                .global::<AppStore>()
                .config
                .read(cx)
                .strings
                .toast
                .pin_hidden
                .clone();
            ToastManager::info(title, None, cx);
        }

        let Some(handle) = handle_opt else {
            return;
        };
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        cx.spawn(async move |cx: &mut AsyncApp| {
            let mut saved_origin = None;
            gpui_compat::apply_native_window_op_async(handle.into(), cx, |raw| {
                if let Ok(frame) = ext.window_frame_global(raw) {
                    saved_origin = Some(LogicalPoint::new(frame.x, frame.y));
                }
                let _ = ext.prepare_close(raw);
            });
            if let (Some(pin_entity), Some(origin)) = (pin_opt, saved_origin) {
                cx.update(|cx| {
                    pin_entity.update(cx, |pin, _| pin.transform.origin = origin);
                });
            }
            let _ = cx.update_window(handle.into(), |_, window, _| window.remove_window());
        })
        .detach();
    }

    /// Permanently destroy a pin and remove it from backup state.
    pub fn close_pin(entity: Entity<Self>, pin_id: PinId, cx: &mut App) {
        Self::close_pin_with_feedback(entity, pin_id, true, cx);
    }

    pub fn close_pin_with_feedback(
        entity: Entity<Self>,
        pin_id: PinId,
        show_toast: bool,
        cx: &mut App,
    ) {
        Self::close_context_menu(entity.clone(), cx);
        let (removed_pin, handle_opt) = entity.update(cx, |this, cx| {
            this.pending_opens.remove(&pin_id);
            let p = this.pins.remove(&pin_id);
            let h = this.windows.remove(&pin_id);
            cx.notify();
            (p, h)
        });
        if let Some(pin_entity) = removed_pin {
            let cache_path = {
                let pin = pin_entity.read(cx);
                let pins_cache_dir = cx.global::<AppServices>().paths.cache_dir.join("pins");
                pins_cache_dir.join(format!("pin_{}_{}.png", pin.created_at_ms, pin.id.0))
            };
            cx.background_executor()
                .spawn(async move {
                    let _ = std::fs::remove_file(cache_path);
                })
                .detach();
        }
        Self::schedule_backup(entity, cx);

        if let Some(handle) = handle_opt {
            gpui_compat::close_windows_deferred(vec![handle.into()], cx);
            if show_toast {
                let title = cx
                    .global::<AppStore>()
                    .config
                    .read(cx)
                    .strings
                    .toast
                    .pin_destroyed
                    .clone();
                ToastManager::info(title, None, cx);
            }
        }
    }

    pub fn set_pin_click_through(entity: Entity<Self>, pin_id: PinId, enabled: bool, cx: &mut App) {
        let (pin_opt, handle_opt) = {
            let guard = entity.read(cx);
            (
                guard.pins.get(&pin_id).cloned(),
                guard.windows.get(&pin_id).copied(),
            )
        };
        if let Some(pin_entity) = pin_opt {
            pin_entity.update(cx, |pin, cx| {
                pin.click_through = enabled;
                cx.notify();
            });
        }
        if let Some(handle) = handle_opt {
            let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
            gpui_compat::schedule_native_window_op(handle.into(), cx, move |raw| {
                let _ = ext.set_click_through(raw, enabled);
            });
            if enabled {
                let t = cx
                    .global::<AppStore>()
                    .config
                    .read(cx)
                    .strings
                    .toast
                    .clone();
                ToastManager::info(t.pin_click_through_on, Some(t.pin_click_through_hint), cx);
            }
        }
    }

    /// Move a pin into another group; parks its window if the target group is inactive (preserving
    /// `pin.visible = true` so switching to `group_id` reveals it!).
    pub fn set_pin_group(entity: Entity<Self>, pin_id: PinId, group_id: PinGroupId, cx: &mut App) {
        let active_group = entity.read(cx).active_group;
        let Some(pin_entity) = entity.read(cx).pins.get(&pin_id).cloned() else {
            return;
        };
        let is_visible = pin_entity.update(cx, |pin, cx| {
            pin.group_id = group_id;
            cx.notify();
            pin.visible
        });
        if group_id != active_group {
            Self::close_pin_window_internal(entity, pin_id, false, false, cx);
        } else {
            let already_open = {
                let mgr = entity.read(cx);
                mgr.windows.contains_key(&pin_id) || mgr.pending_opens.contains(&pin_id)
            };
            if is_visible && !already_open {
                Self::reopen_pin_entities(entity.clone(), vec![(pin_id, pin_entity)], cx);
            }
            Self::schedule_backup(entity, cx);
        }
        let (title, group_name) = {
            let s = &cx.global::<AppStore>().config.read(cx).strings;
            (s.toast.group_moved.clone(), group_display_name(s, group_id))
        };
        ToastManager::info(title, Some(group_name), cx);
    }

    /// Switch the active pin group, parking windows from other groups (without clobbering their
    /// `visible` state!) and opening `visible` pins in `group_id`.
    pub fn switch_active_group(entity: Entity<Self>, group_id: PinGroupId, cx: &mut App) {
        Self::close_context_menu(entity.clone(), cx);
        let prev = entity.update(cx, |this, cx| {
            let old = this.active_group;
            this.active_group = group_id;
            cx.notify();
            old
        });
        if prev == group_id {
            return;
        }

        // Park currently open/pending pins not in `group_id` while preserving `pin.visible = true`.
        let to_park: Vec<PinId> = {
            let mgr = entity.read(cx);
            mgr.windows
                .keys()
                .chain(mgr.pending_opens.iter())
                .copied()
                .filter(|id| {
                    mgr.pins
                        .get(id)
                        .is_some_and(|p| p.read(cx).group_id != group_id)
                })
                .collect()
        };
        for id in to_park {
            Self::close_pin_window_internal(entity.clone(), id, false, false, cx);
        }

        // Reveal pins belonging to `group_id` whose `visible` flag is `true`.
        let mut to_show: Vec<(PinId, Entity<PinItem>)> = {
            let mgr = entity.read(cx);
            mgr.pins
                .iter()
                .filter(|(id, p)| {
                    !mgr.windows.contains_key(id)
                        && !mgr.pending_opens.contains(id)
                        && p.read(cx).group_id == group_id
                        && p.read(cx).visible
                })
                .map(|(id, p)| (*id, p.clone()))
                .collect()
        };
        to_show.sort_by_key(|(id, _)| id.0);
        Self::reopen_pin_entities(entity.clone(), to_show, cx);
        Self::schedule_backup(entity, cx);
        let (title, group_name) = {
            let s = &cx.global::<AppStore>().config.read(cx).strings;
            (
                s.toast.group_switched.clone(),
                group_display_name(s, group_id),
            )
        };
        ToastManager::info(title, Some(group_name), cx);
    }

    /// Live-apply `config.pin.shadow_enabled` to all currently open floating pin windows.
    pub fn sync_shadow_for_all_open(entity: Entity<Self>, shadow_enabled: bool, cx: &mut App) {
        let handles: Vec<WindowHandle<PinWindowView>> =
            entity.read(cx).windows.values().copied().collect();
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        for handle in handles {
            let ext_clone = Arc::clone(&ext);
            gpui_compat::schedule_native_window_op(handle.into(), cx, move |raw| {
                let _ = ext_clone.set_window_shadow(raw, shadow_enabled);
            });
        }
    }

    fn reopen_pin_entities(
        entity: Entity<Self>,
        mut items: Vec<(PinId, Entity<PinItem>)>,
        cx: &mut App,
    ) {
        if items.is_empty() {
            return;
        }
        items.sort_by_key(|(id, _)| id.0);
        let (max_live, shadow_enabled) = {
            let pin_cfg = &cx.global::<AppStore>().config.read(cx).config.pin;
            (pin_cfg.max_live_gpu_windows.max(1), pin_cfg.shadow_enabled)
        };
        if items.len() > max_live {
            let overflow = items.len() - max_live;
            for (_, parked) in items.drain(..overflow) {
                parked.update(cx, |pin, _| pin.visible = false);
            }
        }
        let needed = items.len();
        let evict_ids: Vec<PinId> = {
            let mgr = entity.read(cx);
            let live_total = mgr.windows.len() + mgr.pending_opens.len();
            if live_total + needed > max_live {
                let mut candidates: Vec<PinId> = mgr
                    .windows
                    .keys()
                    .chain(mgr.pending_opens.iter())
                    .copied()
                    .collect();
                candidates.sort_by_key(|id| id.0);
                candidates.dedup();
                candidates
                    .into_iter()
                    .take((live_total + needed).saturating_sub(max_live))
                    .collect()
            } else {
                Vec::new()
            }
        };
        for evict_id in evict_ids {
            Self::hide_pin_internal(entity.clone(), evict_id, false, cx);
        }

        let monitors = cx
            .global::<AppServices>()
            .platform
            .capturer
            .list_monitors()
            .unwrap_or_default();
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);

        for (id, pin_entity) in items {
            entity.update(cx, |this, _| {
                this.pending_opens.insert(id);
            });
            let item = pin_entity.update(cx, |pin, cx| {
                pin.visible = true;
                cx.notify();
                pin.clone()
            });
            let (w, h) = item.target_logical_size();
            let bounds = LogicalRect::new(item.transform.origin.x, item.transform.origin.y, w, h);
            let mon = pick_monitor_for_point(
                &monitors,
                Some(LogicalPoint::new(
                    bounds.x + bounds.width * 0.5,
                    bounds.y + bounds.height * 0.5,
                )),
            );
            let options = pin_window_options(bounds, mon.as_ref());
            let ext_clone = Arc::clone(&ext);
            let pin_clone = pin_entity.clone();
            let mgr_weak = entity.downgrade();

            let open_task = cx.open_window(options, move |window, cx| {
                cx.new(|cx| PinWindowView::new(pin_clone, mgr_weak, window, cx))
            });
            let mgr = entity.clone();
            cx.spawn(async move |cx: &mut AsyncApp| match open_task.await {
                Ok(handle) => {
                    let should_show = cx.update(|cx| {
                        mgr.update(cx, |this, cx| {
                            let still_pending = this.pending_opens.remove(&id);
                            let pin_ok = this.pins.get(&id).is_some_and(|p| {
                                let pr = p.read(cx);
                                pr.visible && pr.group_id == this.active_group
                            });
                            let ok = still_pending && pin_ok;
                            if ok {
                                this.windows.insert(id, handle);
                                cx.notify();
                            }
                            ok
                        })
                    });
                    if !should_show {
                        let _ = cx.update_window(handle.into(), |_, window, _| {
                            window.remove_window();
                        });
                        return;
                    }
                    gpui_compat::apply_native_window_op_async(handle.into(), cx, move |raw| {
                        let _ = ext_clone.configure_pin_window(raw, bounds);
                        let _ = ext_clone.set_window_shadow(raw, shadow_enabled);
                        let _ = ext_clone.set_window_opacity(raw, item.opacity);
                        let _ = ext_clone.set_click_through(raw, item.click_through);
                    });
                }
                Err(_) => {
                    cx.update(|cx| {
                        mgr.update(cx, |this, _| {
                            this.pending_opens.remove(&id);
                        });
                    });
                }
            })
            .detach();
        }
    }

    pub fn toggle_all_visibility(entity: Entity<Self>, cx: &mut App) {
        Self::close_context_menu(entity.clone(), cx);
        let has_open_windows = {
            let mgr = entity.read(cx);
            !mgr.windows.is_empty() || !mgr.pending_opens.is_empty()
        };

        if has_open_windows {
            let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
            let pairs: Vec<(Entity<PinItem>, WindowHandle<PinWindowView>)> =
                entity.update(cx, |this, cx| {
                    let pending: Vec<PinId> = this.pending_opens.drain().collect();
                    for pid in pending {
                        if let Some(p) = this.pins.get(&pid) {
                            p.update(cx, |pin, _| pin.visible = false);
                        }
                    }
                    let drained: Vec<_> = this.windows.drain().collect();
                    cx.notify();
                    drained
                        .into_iter()
                        .filter_map(|(id, h)| Some((this.pins.get(&id)?.clone(), h)))
                        .collect()
                });
            let hidden_count = pairs.len();

            cx.spawn(async move |cx: &mut AsyncApp| {
                for (pin_entity, handle) in pairs {
                    let mut saved_origin = None;
                    gpui_compat::apply_native_window_op_async(handle.into(), cx, |raw| {
                        if let Ok(frame) = ext.window_frame_global(raw) {
                            saved_origin = Some(LogicalPoint::new(frame.x, frame.y));
                        }
                        let _ = ext.prepare_close(raw);
                    });
                    cx.update(|cx| {
                        pin_entity.update(cx, |pin, cx| {
                            if let Some(origin) = saved_origin {
                                pin.transform.origin = origin;
                            }
                            pin.visible = false;
                            cx.notify();
                        });
                    });
                    let _ = cx.update_window(handle.into(), |_, window, _| window.remove_window());
                }
            })
            .detach();
            let title = cx
                .global::<AppStore>()
                .config
                .read(cx)
                .strings
                .toast
                .pins_hidden
                .clone();
            ToastManager::info(format!("{title} ({hidden_count})"), None, cx);
        } else {
            let active_group = entity.read(cx).active_group;
            let items: Vec<(PinId, Entity<PinItem>)> = entity
                .read(cx)
                .pins
                .iter()
                .filter(|(_, p)| p.read(cx).group_id == active_group)
                .map(|(id, e)| (*id, e.clone()))
                .collect();
            let shown_count = items.len();
            let t = cx
                .global::<AppStore>()
                .config
                .read(cx)
                .strings
                .toast
                .clone();
            if shown_count == 0 {
                ToastManager::info(t.pins_none, None, cx);
            } else {
                Self::reopen_pin_entities(entity.clone(), items, cx);
                ToastManager::info(format!("{} ({shown_count})", t.pins_shown), None, cx);
            }
        }
        Self::schedule_backup(entity, cx);
    }

    /// Global escape hatch: disable click-through across all live pin windows so nothing is ever lost.
    pub fn disable_all_click_through(entity: Entity<Self>, cx: &mut App) {
        let ext = Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        let pairs: Vec<(Entity<PinItem>, WindowHandle<PinWindowView>)> = {
            let guard = entity.read(cx);
            guard
                .windows
                .iter()
                .filter_map(|(id, handle)| Some((guard.pins.get(id)?.clone(), *handle)))
                .collect()
        };

        let mut cleared_count = 0usize;
        for (pin_entity, handle) in pairs {
            let was_enabled = pin_entity.update(cx, |pin, cx| {
                let prev = pin.click_through;
                pin.click_through = false;
                cx.notify();
                prev
            });
            if was_enabled {
                cleared_count += 1;
            }
            let ext_clone = Arc::clone(&ext);
            gpui_compat::schedule_native_window_op(handle.into(), cx, move |raw| {
                let _ = ext_clone.set_click_through(raw, false);
            });
        }
        let t = cx
            .global::<AppStore>()
            .config
            .read(cx)
            .strings
            .toast
            .clone();
        if cleared_count > 0 {
            ToastManager::success(
                format!("{} ({cleared_count})", t.click_through_cleared),
                None,
                cx,
            );
        } else {
            ToastManager::info(t.click_through_none, None, cx);
        }
    }
}

fn group_display_name(strings: &Strings, gid: PinGroupId) -> String {
    match gid.0 {
        1 => strings.pin_menu.group_work.clone(),
        2 => strings.pin_menu.group_ref.clone(),
        _ => strings.pin_menu.group_default.clone(),
    }
}

fn pick_monitor_for_point(
    monitors: &[MonitorInfo],
    point: Option<LogicalPoint>,
) -> Option<MonitorInfo> {
    if let Some(pt) = point
        && let Some(found) = monitors.iter().find(|m| m.logical_bounds.contains(pt))
    {
        return Some(found.clone());
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
        .cloned()
}

/// Make a new pin small enough for its monitor, and one that would hardly be seen larger.
fn fit_within_monitor(w: f32, h: f32, monitor: Option<&MonitorInfo>) -> (f32, f32) {
    let (max_w, max_h) = monitor.map_or((960.0, 720.0), |monitor| {
        let bounds = monitor.logical_bounds;
        (
            (bounds.width * 0.8).max(160.0),
            (bounds.height * 0.8).max(120.0),
        )
    });
    let larger = (48.0 / w.max(h)).clamp(1.0, PinTransform::MAX_SCALE);
    let ratio = (max_w / w).min(max_h / h).min(larger);
    (w * ratio, h * ratio)
}

fn place_near_cursor(
    w: f32,
    h: f32,
    cursor: Option<LogicalPoint>,
    monitor: Option<&MonitorInfo>,
) -> LogicalRect {
    let raw = match cursor {
        Some(c) => LogicalRect::new(c.x - w * 0.5, c.y - h * 0.5, w, h),
        None => match monitor {
            Some(m) => LogicalRect::new(
                m.logical_bounds.x + (m.logical_bounds.width - w) * 0.5,
                m.logical_bounds.y + (m.logical_bounds.height - h) * 0.5,
                w,
                h,
            ),
            None => LogicalRect::new(160.0, 140.0, w, h),
        },
    };
    match monitor {
        Some(m) => raw.clamp_within(m.logical_bounds),
        None => raw,
    }
}

pub(crate) fn format_from_path(
    path: &std::path::Path,
    fallback: OutputImageFormat,
) -> OutputImageFormat {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => OutputImageFormat::Png,
        Some("jpg" | "jpeg") => OutputImageFormat::Jpeg,
        Some("webp") => OutputImageFormat::WebP,
        _ => fallback,
    }
}

fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(all(test, target_os = "macos", feature = "mas"))]
mod sandbox_save_tests {
    use super::*;

    #[test]
    fn quick_save_requires_user_selection_before_writing() {
        let dir = std::env::temp_dir();
        let mut output = pinpaste_core::config::OutputConfig {
            quick_save_dir: dir.clone(),
            ..Default::default()
        };
        let name = format!("pinpaste-no-consent-{}.png", std::process::id());
        for bookmark in ["", "invalid"] {
            output.quick_save_bookmark = bookmark.into();
            assert!(matches!(
                try_write_quick_save_file(&output, &name, b"test").unwrap(),
                QuickSaveTryOutcome::NeedsFolderAuthorization
            ));
            assert!(!dir.join(&name).exists());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_pins_fit_the_screen_and_keep_their_proportions() {
        let monitor = MonitorInfo {
            id: pinpaste_core::geometry::DisplayId(1),
            name: String::new(),
            is_primary: true,
            logical_bounds: LogicalRect::new(0.0, 0.0, 1500.0, 1000.0),
            physical_bounds: pinpaste_core::geometry::PhysicalRect::new(0, 0, 1500, 1000),
            scale_factor: 1.0,
        };
        let fit = |w, h| fit_within_monitor(w, h, Some(&monitor));
        assert_eq!(fit(640.0, 480.0), (640.0, 480.0));
        assert_eq!(fit(230.0, 21.0), (230.0, 21.0));
        assert_eq!(fit(2400.0, 300.0), (1200.0, 150.0));
        assert_eq!(fit(600.0, 8000.0), (60.0, 800.0));
        assert_eq!(fit(16.0, 8.0), (48.0, 24.0));
        assert_eq!(fit(1.0, 1.0), (10.0, 10.0));
        assert_eq!(fit_within_monitor(1920.0, 480.0, None), (960.0, 240.0));
    }
}
