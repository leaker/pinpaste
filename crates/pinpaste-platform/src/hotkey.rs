use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, RwLock};

use async_channel::Sender;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use pinpaste_core::config::HotkeyConfig;

use crate::{PlatformError, PlatformResult, SystemEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    Snip,
    PastePin,
    ToggleAllPins,
    ToggleClickThrough,
    QuickSnipCopy,
    ReplayLastSnip,
}

#[derive(Debug, Clone)]
pub struct HotkeyConflict {
    pub action: HotkeyAction,
    pub binding: String,
    pub reason: String,
}

/// Main-thread owner of OS global hotkey registrations. Must stay alive for the app lifetime.
pub struct HotkeyGuard {
    manager: GlobalHotKeyManager,
    registered: Vec<HotKey>,
    id_map: Arc<RwLock<HashMap<u32, HotkeyAction>>>,
}

impl HotkeyGuard {
    /// Initialize the OS global hotkey manager on the main thread and push pressed events
    /// directly into `event_tx` without polling.
    pub fn init(
        cfg: &HotkeyConfig,
        event_tx: Sender<SystemEvent>,
    ) -> PlatformResult<(Self, Vec<HotkeyConflict>)> {
        let manager =
            GlobalHotKeyManager::new().map_err(|e| PlatformError::Hotkey(e.to_string()))?;
        let id_map: Arc<RwLock<HashMap<u32, HotkeyAction>>> = Arc::new(RwLock::new(HashMap::new()));

        let callback_map = Arc::clone(&id_map);
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state != HotKeyState::Pressed {
                return;
            }
            if let Ok(guard) = callback_map.read()
                && let Some(&action) = guard.get(&event.id())
            {
                let _ = event_tx.try_send(SystemEvent::Hotkey(action));
            }
        }));

        let mut guard = Self {
            manager,
            registered: Vec::new(),
            id_map,
        };
        let conflicts = guard.apply_config(cfg)?;
        Ok((guard, conflicts))
    }

    pub fn apply_config(&mut self, cfg: &HotkeyConfig) -> PlatformResult<Vec<HotkeyConflict>> {
        if !self.registered.is_empty() {
            let _ = self.manager.unregister_all(&self.registered);
            self.registered.clear();
        }
        if let Ok(mut map) = self.id_map.write() {
            map.clear();
        }

        let mut bindings: Vec<(HotkeyAction, &str)> = vec![
            (HotkeyAction::Snip, cfg.snip.as_str()),
            (HotkeyAction::PastePin, cfg.paste_pin.as_str()),
            (HotkeyAction::ToggleAllPins, cfg.toggle_all_pins.as_str()),
            (
                HotkeyAction::ToggleClickThrough,
                cfg.toggle_click_through.as_str(),
            ),
        ];
        if let Some(ref s) = cfg.quick_snip_copy {
            bindings.push((HotkeyAction::QuickSnipCopy, s.as_str()));
        }
        if let Some(ref s) = cfg.replay_last_snip {
            bindings.push((HotkeyAction::ReplayLastSnip, s.as_str()));
        }

        let mut conflicts = Vec::new();
        for (action, raw) in bindings {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            match HotKey::from_str(trimmed) {
                Ok(hotkey) if self.registered.iter().any(|key| key.id() == hotkey.id()) => {
                    conflicts.push(HotkeyConflict {
                        action,
                        binding: trimmed.to_string(),
                        reason: "duplicate shortcut".into(),
                    });
                }
                Ok(hotkey) => match self.manager.register(hotkey) {
                    Ok(()) => {
                        if let Ok(mut map) = self.id_map.write() {
                            map.insert(hotkey.id(), action);
                        }
                        self.registered.push(hotkey);
                    }
                    Err(err) => {
                        tracing::warn!(?action, binding = trimmed, %err, "global hotkey registration conflict");
                        conflicts.push(HotkeyConflict {
                            action,
                            binding: trimmed.to_string(),
                            reason: err.to_string(),
                        });
                    }
                },
                Err(err) => {
                    tracing::warn!(?action, binding = trimmed, %err, "invalid hotkey expression");
                    conflicts.push(HotkeyConflict {
                        action,
                        binding: trimmed.to_string(),
                        reason: err.to_string(),
                    });
                }
            }
        }

        Ok(conflicts)
    }
}

impl Drop for HotkeyGuard {
    fn drop(&mut self) {
        if !self.registered.is_empty() {
            let _ = self.manager.unregister_all(&self.registered);
        }
    }
}
