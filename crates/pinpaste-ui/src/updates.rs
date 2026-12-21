use crate::{state::AppStore, toast::ToastManager};
use gpui::{App, AsyncApp, Global};
use pinpaste_platform::updates::{self, Channel, Update};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Updater {
    pub checking: bool,
    last_check: Option<Instant>,
    pub downloading: bool,
    pub available: Option<Update>,
    pub saved: Option<PathBuf>,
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
    if state.checking || state.downloading {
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
                    if state.available.as_ref().map(Update::version)
                        != next.as_ref().map(Update::version)
                    {
                        state.saved = None;
                    }
                    let version = next.as_ref().map(|u| u.version().to_string());
                    state.available = next;
                    if let Some(v) = version {
                        if manual || state.saved.is_none() {
                            ToastManager::info(st.available_update, Some(v), cx);
                        }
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

pub fn download(cx: &mut App) {
    let state = cx.global_mut::<Updater>();
    if state.checking || state.downloading {
        return;
    }
    let Some(update) = state.available.clone() else {
        return;
    };
    if let Some(path) = state.saved.take()
        && path.is_file()
    {
        state.saved = Some(path.clone());
        cx.reveal_path(&path);
        return;
    }
    state.downloading = true;
    cx.refresh_windows();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let result = cx
            .background_executor()
            .spawn(async move { updates::download(&update) })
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
            state.downloading = false;
            match result {
                Ok(path) => {
                    state.saved = Some(path.clone());
                    cx.reveal_path(&path);
                    ToastManager::success(st.update_saved, None, cx);
                }
                Err(error) => {
                    tracing::warn!("package download failed: {error}");
                    ToastManager::error(st.update_failed, None, cx);
                }
            }
            cx.refresh_windows();
        });
    })
    .detach();
}
