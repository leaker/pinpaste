mod dialog;
#[cfg(all(target_os = "macos", not(feature = "mas")))]
mod mac;

use crate::{state::AppStore, toast::ToastManager};
use gpui::{App, AsyncApp, BorrowAppContext, Global};
use pinpaste_platform::updates::{self, Channel, Update};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Updater {
    pub checking: bool,
    sparkle: bool,
    native_version: Option<String>,
    #[cfg(all(target_os = "macos", not(feature = "mas")))]
    native_wait: Option<gpui::Task<()>>,
    manual_check: bool,
    check_failed: bool,
    dialog: Option<gpui::WindowHandle<dialog::UpdateDialog>>,
    opening_dialog: bool,
    last_check: Option<Instant>,
    pub installing: bool,
    pub waiting: bool,
    pub failed: bool,
    pub transfer: Option<updates::Transfer>,
    pub manual: bool,
    pub committing: bool,
    pub automatic: bool,
    pub ready_since: Option<Instant>,
    pub available: Option<Update>,
}
impl Global for Updater {}

impl Updater {
    fn start_check(&mut self, manual: bool) -> bool {
        // A tray click during a scheduled request claims its result without
        // starting a second request or automatically installing that result.
        if self.checking {
            self.manual_check |= manual;
            return false;
        }
        if self.installing || self.transfer.is_some() {
            return false;
        }
        if !manual
            && self
                .last_check
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        {
            return false;
        }
        self.last_check = Some(Instant::now());
        self.checking = true;
        self.manual_check = manual;
        self.check_failed = false;
        true
    }
}

fn enabled(cx: &App) -> bool {
    cx.global::<AppStore>()
        .config
        .read(cx)
        .config
        .general
        .auto_check_updates
}

pub fn sync_tray(cx: &mut App) {
    let Some(state) = cx.try_global::<Updater>() else {
        return;
    };
    let update = state
        .available
        .as_ref()
        .map(|u| u.version().to_string())
        .or_else(|| state.native_version.clone())
        .map(|version| pinpaste_platform::tray::UpdateMenu {
            native: state.sparkle,
            version,
            installing: state.installing,
            cancellable: state.transfer.is_some() && !state.committing,
            waiting: state.waiting,
            failed: state.failed,
        });
    cx.update_global::<crate::state::AppServices, _>(|svc, cx| {
        let cfg = cx.global::<AppStore>().config.read(cx);
        if let Some(tray) = svc.tray_guard.as_mut()
            && let Err(error) = tray.set_update(update, &cfg.strings, &cfg.config.hotkeys)
        {
            tracing::warn!(%error,"cannot refresh tray update");
        }
    });
}

pub fn start(cx: &mut App, healthy: bool) {
    cx.set_global(Updater::default());
    if !Channel::detect().direct() {
        return;
    }
    #[cfg(all(target_os = "macos", not(feature = "mas")))]
    let native = mac::start(cx);
    #[cfg(target_os = "windows")]
    if Channel::detect() == Channel::WindowsInstaller {
        start_windows(cx);
    }
    let pending = cx
        .global::<AppStore>()
        .config
        .read(cx)
        .config
        .general
        .pending_update
        .clone();
    let version = env!("CARGO_PKG_VERSION");
    let previous_failed = std::env::var_os("PINPASTE_UPDATE_FAILED").is_some()
        || (!pending.is_empty() && pending != version);
    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor().timer(Duration::from_secs(3)).await;
        cx.update(|cx| {
            let st = strings(cx);
            if previous_failed {
                config_change(cx, |c| {
                    let failed = std::env::var("PINPASTE_FAILED_VERSION")
                        .unwrap_or_else(|_| pending.clone());
                    if !failed.is_empty() {
                        c.failed_update = failed
                    } else {
                        c.auto_install_updates = false
                    }
                    c.pending_update.clear();
                });
                ToastManager::error(st.update_rollback, None, cx);
            } else if healthy {
                let acknowledged = confirm_launch();
                if acknowledged
                    || (pending == version && std::env::var_os("PINPASTE_UPDATE_READY").is_none())
                {
                    config_change(cx, |c| {
                        c.pending_update.clear();
                        c.failed_update.clear();
                    });
                    ToastManager::success(st.update_success, Some(format!("v{version}")), cx);
                }
            }
        });
        let automatic = healthy
            && cx
                .background_executor()
                .spawn(async { Channel::detect().can_auto_install() })
                .await;
        cx.update(|cx| {
            cx.global_mut::<Updater>().automatic = automatic;
            sync_preferences(cx);
            cx.refresh_windows();
        });
    })
    .detach();
    #[cfg(all(target_os = "macos", not(feature = "mas")))]
    if native {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut delay = Duration::from_secs(25);
        loop {
            cx.background_executor().timer(delay).await;
            cx.update(|cx| {
                if enabled(cx) {
                    check(cx, false)
                }
            });
            delay = Duration::from_secs(24 * 60 * 60);
        }
    })
    .detach();
}

pub fn sync_preferences(_cx: &mut App) {
    #[cfg(all(target_os = "macos", not(feature = "mas")))]
    if _cx.global::<Updater>().sparkle {
        mac::configure(_cx);
    }
}

#[cfg(target_os = "windows")]
fn start_windows(cx: &mut App) {
    let files = match updates::winsparkle::start() {
        Ok(files) => files,
        Err(error) => {
            tracing::warn!(%error, "WinSparkle unavailable, using signed release updater");
            return;
        }
    };
    cx.on_app_quit(|_| async { updates::winsparkle::cleanup() })
        .detach();
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(file) = files.recv().await {
            // Obtain the expected package independently of the native dialog.
            // A new Latest release during download must never change the file we execute.
            let next = cx
                .background_executor()
                .spawn(async { updates::check() })
                .await;
            cx.update(|cx| {
                let state = cx.global_mut::<Updater>();
                if state.transfer.is_some() {
                    return;
                }
                let Ok(Some(update)) = next else {
                    ToastManager::error(strings(cx).update_failed, None, cx);
                    return;
                };
                state.available = Some(update);
                state.checking = false;
                begin(cx, true, Some(file));
            });
        }
    })
    .detach();
}

pub fn check(cx: &mut App, manual: bool) {
    #[cfg(target_os = "windows")]
    if manual && updates::winsparkle::show(false) {
        return;
    }
    #[cfg(all(target_os = "macos", not(feature = "mas")))]
    if cx.global::<Updater>().sparkle {
        if manual {
            pinpaste_platform::sparkle::check();
        } else {
            sync_preferences(cx);
        }
        return;
    }
    if !Channel::detect().direct() {
        return;
    }
    if manual {
        dialog::show(cx);
    } else if dialog::visible(cx) {
        return;
    }
    request_check(cx, manual);
}

fn request_check(cx: &mut App, manual: bool) {
    if !cx.default_global::<Updater>().start_check(manual) {
        return;
    }
    cx.refresh_windows();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let result = cx
            .background_executor()
            .spawn(async { updates::check() })
            .await;
        cx.update(|cx| {
            let state = cx.global_mut::<Updater>();
            if state.transfer.is_some() {
                return;
            }
            state.checking = false;
            let manual = std::mem::take(&mut state.manual_check);
            state.check_failed = result.is_err();
            cx.refresh_windows();
            if !manual && !enabled(cx) {
                return;
            }
            let st = cx
                .global::<AppStore>()
                .config
                .read(cx)
                .strings
                .settings
                .clone();
            match result {
                Ok(next) => {
                    let version = next.as_ref().map(|u| u.version().to_string());
                    let cfg = cx
                        .global::<AppStore>()
                        .config
                        .read(cx)
                        .config
                        .general
                        .clone();
                    if !manual && version.as_ref().is_some_and(|v| suppressed(&cfg, v, now())) {
                        return;
                    }
                    let state = cx.global_mut::<Updater>();
                    state.available = next;
                    state.failed = false;
                    let automatic = state.automatic
                        && !manual
                        && cfg.auto_install_updates
                        && version.as_ref().is_some_and(|v| v != &cfg.failed_update);
                    sync_tray(cx);
                    if let Some(v) = version {
                        if automatic {
                            begin(cx, false, None);
                        } else if !manual {
                            ToastManager::info(st.available_update, Some(v), cx);
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!("release check failed: {error}");
                }
            }
        });
    })
    .detach();
}

use pinpaste_core::{config::GeneralConfig, i18n::SettingsStrings};
use std::sync::atomic::{AtomicUsize, Ordering};
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

pub struct Activity;
pub fn activity() -> Activity {
    ACTIVE.fetch_add(1, Ordering::Relaxed);
    Activity
}
impl Drop for Activity {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

fn confirm_launch() -> bool {
    use std::io::Write;
    let Some(path) = std::env::var_os("PINPASTE_UPDATE_READY") else {
        return false;
    };
    let version = env!("CARGO_PKG_VERSION");
    if std::env::var("PINPASTE_UPDATE_VERSION").as_deref() != Ok(version)
        || !std::path::Path::new(&path).is_absolute()
    {
        return false;
    }
    std::fs::File::create_new(path)
        .and_then(|mut f| f.write_all(version.as_bytes()))
        .is_ok()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn suppressed(cfg: &GeneralConfig, v: &str, t: u64) -> bool {
    cfg.skipped_update == v || t < cfg.remind_update_after
}
fn strings(cx: &App) -> SettingsStrings {
    cx.global::<AppStore>()
        .config
        .read(cx)
        .strings
        .settings
        .clone()
}
fn config_change(cx: &mut App, change: impl FnOnce(&mut GeneralConfig)) {
    cx.global::<AppStore>()
        .config
        .clone()
        .update(cx, |store, cx| {
            change(&mut store.config.general);
            store.save();
            cx.notify();
        });
}
pub fn committing(cx: &App) -> bool {
    cx.try_global::<Updater>().is_some_and(|u| u.committing)
}

pub fn defer(cx: &mut App, skip: bool) {
    let state = cx.global_mut::<Updater>();
    if state.committing {
        return;
    }
    if let Some(t) = &state.transfer {
        t.cancel();
    }
    let Some(u) = state.available.take() else {
        return;
    };
    config_change(cx, |cfg| {
        if skip {
            cfg.skipped_update = u.version().to_string()
        } else {
            cfg.remind_update_after = now() + 86400
        }
    });
    if let Some(dialog) = cx.global::<Updater>().dialog {
        let _ = dialog.update(cx, |_, window, _| window.remove_window());
    }
    sync_tray(cx);
    cx.refresh_windows();
}
pub fn stop_automatic(cx: &mut App) {
    sync_preferences(cx);
    if !cx.global::<Updater>().manual {
        cancel(cx);
    }
}
pub fn cancel(cx: &mut App) {
    if let Some(t) = &cx.global::<Updater>().transfer {
        t.cancel();
    }
}

pub fn install(cx: &mut App) {
    #[cfg(all(target_os = "macos", not(feature = "mas")))]
    if cx.global::<Updater>().sparkle {
        pinpaste_platform::sparkle::check();
        return;
    }
    let state = cx.global_mut::<Updater>();
    if state.transfer.is_some() {
        state.manual = true;
        state.installing = true;
        state.ready_since = None;
        sync_tray(cx);
        cx.refresh_windows();
        return;
    }
    #[cfg(target_os = "windows")]
    if updates::winsparkle::show(true) {
        return;
    }
    begin(cx, true, None);
}

#[derive(PartialEq, Debug)]
enum Gate {
    Ready,
    Wait,
    Unsafe,
    Cancel,
}
#[derive(Default)]
struct Session {
    cancelled: bool,
    active: bool,
    settings: bool,
    grace: bool,
    pins: bool,
    unsafe_backup: bool,
}
impl Session {
    fn decision(&self, manual: bool) -> Gate {
        if self.cancelled {
            Gate::Cancel
        } else if self.active || (!manual && (self.settings || self.pins || self.grace)) {
            Gate::Wait
        } else if self.unsafe_backup {
            Gate::Unsafe
        } else {
            Gate::Ready
        }
    }
}
fn gate(cx: &App) -> Gate {
    let state = cx.global::<Updater>();
    let cfg = &cx.global::<AppStore>().config.read(cx).config.general;
    let cancelled = state.transfer.as_ref().is_none_or(|t| t.cancelled())
        || (!state.manual && (!cfg.auto_check_updates || !cfg.auto_install_updates));
    session(cx, cancelled).decision(state.manual)
}

fn session(cx: &App, cancelled: bool) -> Session {
    let state = cx.global::<Updater>();
    let store = cx.global::<AppStore>();
    let cfg = &store.config.read(cx).config;
    let pins = store.pins.read(cx);
    Session {
        cancelled,
        active: ACTIVE.load(Ordering::Relaxed) > 0
            || store.snip.read(cx).update_busy()
            || pins.update_busy(cx)
            || store.permission_window.is_some_and(|h| h.read(cx).is_ok()),
        settings: dialog::visible(cx) || store.settings_window.is_some_and(|h| h.read(cx).is_ok()),
        pins: pins.total_pin_count() > 0,
        grace: state
            .ready_since
            .is_some_and(|t| t.elapsed() < Duration::from_secs(30)),
        unsafe_backup: !pins.backup_current()
            || (pins.total_pin_count() > 0
                && !(cfg.pin.auto_backup_pins && cfg.pin.restore_pins_on_launch)),
    }
}

fn finish(cx: &mut App, failed: bool) {
    let state = cx.global_mut::<Updater>();
    state.installing = false;
    state.committing = false;
    state.waiting = false;
    state.failed = failed;
    state.transfer = None;
    state.ready_since = None;
    sync_tray(cx);
    cx.refresh_windows();
}

fn begin(cx: &mut App, manual: bool, installer: Option<std::fs::File>) {
    let state = cx.global_mut::<Updater>();
    if state.checking || state.transfer.is_some() {
        return;
    }
    let Some(update) = state.available.clone() else {
        return;
    };
    state.failed = false;
    state.check_failed = false;
    state.manual = manual;
    state.installing = manual;
    let transfer = updates::Transfer::default();
    state.transfer = Some(transfer.clone());
    let cache = cx
        .global::<crate::state::AppServices>()
        .paths
        .cache_dir
        .clone();
    sync_tray(cx);
    cx.refresh_windows();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let task = cx
            .background_executor()
            .spawn(async move { updates::prepare(&update, &transfer, &cache, installer) });
        while !task.is_ready() {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            cx.update(|cx| {
                if cx.global::<AppStore>().settings_window.is_some() || dialog::visible(cx) {
                    cx.refresh_windows();
                }
            });
        }
        let result = task.await;
        let Ok(package) = result else {
            cx.update(|cx| {
                let cancelled = cx
                    .global::<Updater>()
                    .transfer
                    .as_ref()
                    .is_some_and(|t| t.cancelled());
                finish(cx, !cancelled);
                if !cancelled {
                    tracing::warn!("download failed: {:?}", result.err());
                    ToastManager::error(strings(cx).update_failed, None, cx);
                }
            });
            return;
        };
        cx.update(|cx| {
            let state = cx.global_mut::<Updater>();
            state.ready_since = Some(Instant::now());
            state.waiting = true;
            sync_tray(cx);
            cx.refresh_windows();
        });
        let mut announced = false;
        loop {
            let status = cx.update(|cx| {
                let status = gate(cx);
                match status {
                    Gate::Wait if !announced && cx.global::<Updater>().manual => {
                        ToastManager::info(strings(cx).update_waiting, None, cx);
                        announced = true;
                    }
                    Gate::Ready => {
                        let version = cx
                            .global::<Updater>()
                            .available
                            .as_ref()
                            .unwrap()
                            .version()
                            .to_string();
                        let saved =
                            cx.global::<AppStore>()
                                .config
                                .clone()
                                .update(cx, |store, _| {
                                    store.config.general.pending_update = version;
                                    if let Err(error) = store.config.save_atomic(&store.config_path)
                                    {
                                        store.config.general.pending_update.clear();
                                        tracing::warn!(%error,"could not checkpoint settings");
                                        return false;
                                    }
                                    true
                                });
                        if !saved {
                            finish(cx, true);
                            ToastManager::error(strings(cx).update_failed, None, cx);
                            return Gate::Cancel;
                        }
                        let state = cx.global_mut::<Updater>();
                        state.committing = true;
                        state.installing = true;
                        state.waiting = false;
                        sync_tray(cx);
                        cx.refresh_windows();
                    }
                    Gate::Unsafe => {
                        finish(cx, false);
                        ToastManager::warning(strings(cx).update_pins, None, cx);
                    }
                    Gate::Cancel => finish(cx, false),
                    _ => {}
                }
                status
            });
            match status {
                Gate::Ready => break,
                Gate::Wait => cx.background_executor().timer(Duration::from_secs(2)).await,
                _ => return,
            }
        }
        let result = cx
            .background_executor()
            .spawn(async move { package.apply() })
            .await;
        cx.update(|cx| match result {
            Ok(()) => cx.quit(),
            Err(error) => {
                tracing::warn!(%error,"update installation failed");
                config_change(cx, |cfg| cfg.pending_update.clear());
                finish(cx, true);
                ToastManager::error(strings(cx).update_failed, None, cx);
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_check_claims_background_request_without_duplicate_fetch() {
        let mut state = Updater::default();
        assert!(state.start_check(false));
        assert!(!state.manual_check);
        assert!(!state.start_check(true));
        assert!(!state.start_check(false));
        assert!(state.manual_check);
        state.checking = false;
        state.check_failed = true;
        assert!(!state.start_check(false));
        assert!(state.start_check(true));
        assert!(!state.check_failed);
    }

    #[test]
    fn manual_check_preserves_an_active_transfer() {
        let mut state = Updater {
            transfer: Some(updates::Transfer::default()),
            ..Default::default()
        };
        assert!(!state.start_check(true));
        assert!(!state.checking && !state.manual);
        assert!(!state.transfer.unwrap().cancelled());
    }

    #[test]
    fn active_work_and_failed_backups_block_both_install_modes() {
        for manual in [false, true] {
            assert_eq!(Session::default().decision(manual), Gate::Ready);
            assert_eq!(
                Session {
                    active: true,
                    ..Default::default()
                }
                .decision(manual),
                Gate::Wait
            );
            assert_eq!(
                Session {
                    cancelled: true,
                    active: true,
                    ..Default::default()
                }
                .decision(manual),
                Gate::Cancel
            );
            assert_eq!(
                Session {
                    unsafe_backup: true,
                    ..Default::default()
                }
                .decision(manual),
                Gate::Unsafe
            );
        }
        for session in [
            Session {
                settings: true,
                ..Default::default()
            },
            Session {
                grace: true,
                ..Default::default()
            },
            Session {
                pins: true,
                ..Default::default()
            },
        ] {
            assert_eq!(session.decision(false), Gate::Wait);
            assert_eq!(session.decision(true), Gate::Ready);
        }
    }

    #[test]
    fn automatic_defaults_and_reminders() {
        let mut cfg = GeneralConfig::default();
        assert!(cfg.auto_check_updates && cfg.auto_install_updates);
        cfg.skipped_update = "1.1.0".into();
        assert!(suppressed(&cfg, "1.1.0", 1));
        assert!(!suppressed(&cfg, "1.2.0", 1));
        cfg.remind_update_after = 100;
        assert!(suppressed(&cfg, "1.2.0", 99));
        assert!(!suppressed(&cfg, "1.2.0", 100));
        for c in [
            Channel::Store,
            Channel::Unsupported,
            Channel::Debian,
            Channel::WindowsInstaller,
        ] {
            assert!(!c.supports_background_install());
        }
    }
}
