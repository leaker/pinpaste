use crate::{state::AppStore, toast::ToastManager};
use gpui::{App, AsyncApp, BorrowAppContext, Global};
use pinpaste_platform::updates::{self, Channel, Update};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Updater {
    pub checking: bool,
    last_check: Option<Instant>,
    pub installing: bool,
    pub available: Option<Update>,
}
impl Global for Updater {}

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
        .map(|u| (u.version().to_string(), state.installing));
    cx.update_global::<crate::state::AppServices, _>(|svc, cx| {
        let cfg = cx.global::<AppStore>().config.read(cx);
        if let Some(tray) = svc.tray_guard.as_mut()
            && let Err(error) = tray.set_update(update, &cfg.strings, &cfg.config.hotkeys)
        {
            tracing::warn!(%error,"cannot refresh tray update");
        }
    });
}

pub fn start(cx: &mut App) {
    cx.set_global(Updater::default());
    if !Channel::detect().direct() {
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

pub fn check(cx: &mut App, manual: bool) {
    if !Channel::detect().direct() {
        return;
    }
    let state = cx.default_global::<Updater>();
    if state.checking || state.installing {
        return;
    }
    if !manual
        && state
            .last_check
            .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
    {
        return;
    }
    state.last_check = Some(Instant::now());
    state.checking = true;
    cx.refresh_windows();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let result = cx
            .background_executor()
            .spawn(async { updates::check() })
            .await;
        cx.update(|cx| {
            cx.global_mut::<Updater>().checking = false;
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
                    let state = cx.global_mut::<Updater>();
                    let version = next.as_ref().map(|u| u.version().to_string());
                    state.available = next;
                    sync_tray(cx);
                    if let Some(v) = version {
                        if manual {
                            AppStore::open_or_focus_settings(cx);
                            if let Some(handle) = cx.global::<AppStore>().settings_window {
                                let _ = handle.update(cx, |view, _, cx| {
                                    view.set_active_tab(
                                        crate::settings::settings_window::SettingsTab::General,
                                        cx,
                                    )
                                });
                            }
                        }
                        ToastManager::info(st.available_update, Some(v), cx);
                    } else if manual {
                        ToastManager::success(st.latest_update, None, cx);
                    }
                }
                Err(error) => {
                    tracing::warn!("release check failed: {error}");
                    if manual {
                        ToastManager::error(st.update_failed, None, cx);
                    }
                }
            }
        });
    })
    .detach();
}

pub fn install(cx: &mut App) {
    let state = cx.global_mut::<Updater>();
    if state.checking || state.installing {
        return;
    }
    let Some(update) = state.available.clone() else {
        return;
    };
    state.installing = true;
    sync_tray(cx);
    cx.refresh_windows();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let result = cx
            .background_executor()
            .spawn(async move { updates::install(&update) })
            .await;
        cx.update(|cx| {
            let st = cx
                .global::<AppStore>()
                .config
                .read(cx)
                .strings
                .settings
                .clone();
            let state = cx.global_mut::<Updater>();
            state.installing = false;
            match result {
                Ok(()) => cx.quit(),
                Err(error) => {
                    sync_tray(cx);
                    tracing::warn!("update installation failed: {error}");
                    ToastManager::error(st.update_failed, None, cx);
                }
            }
            cx.refresh_windows();
        });
    })
    .detach();
}
