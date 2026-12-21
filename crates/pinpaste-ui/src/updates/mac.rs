use super::*;
use pinpaste_platform::sparkle::{self, Event};

fn preferences(cx: &App) -> (bool, bool) {
    let cfg = &cx.global::<AppStore>().config.read(cx).config.general;
    (
        cfg.auto_check_updates,
        cfg.auto_install_updates && cx.global::<Updater>().automatic,
    )
}

pub(super) fn configure(cx: &mut App) {
    let (checks, downloads) = preferences(cx);
    sparkle::configure(checks, downloads);
    let state = cx.global_mut::<Updater>();
    if state.waiting && !state.installing && !state.committing {
        if !checks || !downloads {
            state.native_wait = None;
        } else if state.native_wait.is_none() {
            wait_for_idle(cx, false);
        }
    }
}

pub(super) fn start(cx: &mut App) -> bool {
    // Allow the existing launch acknowledgement and writability probe to
    // finish before enabling scheduled downloads.
    let events = match sparkle::start(false, false) {
        Ok(events) => events,
        Err(error) => {
            tracing::warn!(%error, "Sparkle unavailable, using legacy updater");
            return false;
        }
    };
    cx.global_mut::<Updater>().sparkle = true;
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(event) = events.recv().await {
            cx.update(|cx| {
                let state = cx.global_mut::<Updater>();
                match event {
                    Event::Available(version) => {
                        state.native_version = Some(version.clone());
                        ToastManager::info(
                            strings(cx).available_update,
                            Some(format!("v{version}")),
                            cx,
                        );
                    }
                    Event::Ready(version) => {
                        state.native_version = Some(version);
                        state.ready_since = Some(Instant::now());
                        wait_for_idle(cx, false);
                    }
                    Event::Manual => wait_for_idle(cx, true),
                    Event::Clear => {
                        state.native_wait = None;
                        state.native_version = None;
                        state.ready_since = None;
                        state.committing = false;
                        state.waiting = false;
                        state.installing = false;
                    }
                    Event::Installed => ToastManager::success(
                        strings(cx).update_success,
                        Some(format!("v{}", env!("CARGO_PKG_VERSION"))),
                        cx,
                    ),
                    Event::Failed => ToastManager::error(strings(cx).update_failed, None, cx),
                }
                sync_tray(cx);
                cx.refresh_windows();
            });
        }
    })
    .detach();
    true
}

fn wait_for_idle(cx: &mut App, manual: bool) {
    let task = cx.spawn(async move |cx: &mut AsyncApp| {
        let mut warned = false;
        loop {
            let done = cx.update(|cx| {
                let (checks, downloads) = preferences(cx);
                if !manual && !(checks && downloads) {
                    cx.global_mut::<Updater>().native_wait = None;
                    return true;
                }
                let activity = session(cx, false);
                match activity.decision(manual) {
                    Gate::Ready => {
                        cx.global_mut::<Updater>().committing = sparkle::resume();
                        true
                    }
                    Gate::Wait | Gate::Unsafe => {
                        if manual && !warned {
                            let st = strings(cx);
                            let msg = if activity.unsafe_backup {
                                st.update_pins
                            } else {
                                st.update_waiting
                            };
                            ToastManager::info(msg, None, cx);
                            warned = true;
                        }
                        false
                    }
                    Gate::Cancel => true,
                }
            });
            if done {
                break;
            }
            cx.background_executor().timer(Duration::from_secs(2)).await;
        }
    });
    let state = cx.global_mut::<Updater>();
    state.native_wait = Some(task);
    state.waiting = true;
    state.installing = manual;
}
