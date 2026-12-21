use async_channel::Sender;
use global_hotkey::hotkey::HotKey;
use muda::accelerator::{Accelerator, CMD_OR_CTRL, Code, Modifiers};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use pinpaste_core::config::HotkeyConfig;
use pinpaste_core::i18n::Strings;
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::{PlatformError, PlatformResult, SystemEvent};

const MENU_SNIP: &str = "tray.snip";
const MENU_PASTE: &str = "tray.paste";
const MENU_TOGGLE_PINS: &str = "tray.toggle_pins";
const MENU_DISABLE_CLICK_THROUGH: &str = "tray.disable_click_through";
const MENU_SETTINGS: &str = "tray.settings";
const MENU_CANCEL: &str = "tray.cancel-update";
const MENU_LATER: &str = "tray.defer-update";
const MENU_SKIP: &str = "tray.skip-update";
const MENU_INSTALL: &str = "tray.install";
const MENU_UPDATE: &str = "tray.update";
const MENU_QUIT: &str = "tray.quit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Snip,
    PastePin,
    ToggleAllPins,
    DisableAllClickThrough,
    OpenSettings,
    CheckUpdates,
    InstallUpdate,
    CancelUpdate,
    DeferUpdate,
    SkipUpdate,
    Quit,
}

#[derive(Debug, PartialEq, Eq)]
pub struct UpdateMenu {
    pub native: bool,
    pub version: String,
    pub installing: bool,
    pub cancellable: bool,
    pub waiting: bool,
    pub failed: bool,
}

/// Main-thread owner of the OS system tray icon & menu. Must remain alive while running.
pub struct TrayGuard {
    tray_icon: TrayIcon,
    menu: Menu,
    update: Option<UpdateMenu>,
}

/// Replace any trailing `" (F1)"` / `" (F3)"` default hotkey suffix on a localized tray label
/// with the user's live configured hotkey binding.
pub fn format_tray_hotkey_label(template: &str, hotkey: &str) -> String {
    let base = match template.rsplit_once(" (") {
        Some((prefix, suffix)) if suffix.ends_with(')') => prefix.trim_end(),
        _ => template.trim_end(),
    };
    let hk = hotkey.trim();
    if hk.is_empty() {
        base.to_string()
    } else {
        format!("{base} ({hk})")
    }
}

fn configured_key(raw: &str) -> Option<Accelerator> {
    let key = raw.trim().parse::<HotKey>().ok()?;
    Some(Accelerator::new(key.mods, key.key))
}

impl TrayAction {
    /// Application shortcuts yield to any user-configured global binding.
    pub fn app_shortcut(self, keys: &HotkeyConfig) -> Option<Accelerator> {
        let shortcut = match self {
            Self::OpenSettings => Accelerator::new(CMD_OR_CTRL, Code::Comma),
            Self::CheckUpdates => Accelerator::new(CMD_OR_CTRL | Modifiers::SHIFT, Code::KeyU),
            Self::Quit => Accelerator::new(CMD_OR_CTRL, Code::KeyQ),
            _ => return None,
        };
        let taken = [
            keys.snip.as_str(),
            &keys.paste_pin,
            &keys.toggle_all_pins,
            &keys.toggle_click_through,
            keys.quick_snip_copy.as_deref().unwrap_or_default(),
            keys.replay_last_snip.as_deref().unwrap_or_default(),
        ]
        .into_iter()
        .filter_map(configured_key)
        .any(|key| key == shortcut);
        (!taken).then_some(shortcut)
    }
}

fn build_tray_menu(
    strings: &Strings,
    hotkeys: &HotkeyConfig,
    update: Option<&UpdateMenu>,
) -> PlatformResult<Menu> {
    let menu = Menu::new();
    let append = |id: &str, label: &str, enabled: bool, shortcut| {
        menu.append(&MenuItem::with_id(id, label, enabled, shortcut))
            .map_err(|e| PlatformError::Tray(e.to_string()))
    };
    let global = |id: &str, label: &str, raw: &str| {
        let item = MenuItem::with_id(id, format_tray_hotkey_label(label, ""), true, None);
        menu.append(&item)
            .map_err(|e| PlatformError::Tray(e.to_string()))?;
        // AppIndicator hosts may drop GTK accelerators. Also keep the menu usable
        // if a registered key has no equivalent on the native menu backend.
        if let Some(key) = configured_key(raw)
            && (cfg!(target_os = "linux") || item.set_accelerator(Some(key)).is_err())
        {
            item.set_text(format_tray_hotkey_label(label, raw));
        }
        Ok::<_, PlatformError>(())
    };
    let separator = || {
        menu.append(&PredefinedMenuItem::separator())
            .map_err(|e| PlatformError::Tray(e.to_string()))
    };
    global(MENU_SNIP, &strings.tray.snip, &hotkeys.snip)?;
    global(MENU_PASTE, &strings.tray.paste, &hotkeys.paste_pin)?;
    separator()?;
    global(
        MENU_TOGGLE_PINS,
        &strings.tray.toggle_pins,
        &hotkeys.toggle_all_pins,
    )?;
    global(
        MENU_DISABLE_CLICK_THROUGH,
        &strings.tray.disable_click_through,
        &hotkeys.toggle_click_through,
    )?;
    separator()?;
    append(
        MENU_SETTINGS,
        &strings.tray.settings,
        true,
        TrayAction::OpenSettings.app_shortcut(hotkeys),
    )?;
    if crate::updates::Channel::detect().direct() {
        if let Some(state) = update {
            let st = &strings.settings;
            let label = match (state.installing, state.waiting, state.failed) {
                (true, true, _) => st.update_waiting.clone(),
                (true, _, _) => st.installing_update.clone(),
                (_, _, true) => format!("{} v{}", st.retry_update, state.version),
                _ => format!("{} v{}", st.install_update, state.version),
            };
            let add = |id, label: &str, enabled| append(id, label, enabled, None);
            add(MENU_INSTALL, &label, !state.installing)?;
            if state.cancellable {
                add(MENU_CANCEL, &st.cancel_update, true)?;
            }
            if !state.installing && !state.native {
                add(MENU_LATER, &st.later_update, true)?;
                add(MENU_SKIP, &st.skip_update, true)?;
            }
        }
        append(
            MENU_UPDATE,
            &strings.settings.check_update,
            !update.is_some_and(|state| state.installing),
            TrayAction::CheckUpdates.app_shortcut(hotkeys),
        )?;
    }
    append(
        MENU_QUIT,
        &strings.tray.quit,
        true,
        TrayAction::Quit.app_shortcut(hotkeys),
    )?;
    Ok(menu)
}

impl TrayGuard {
    pub fn init(strings: &Strings, event_tx: Sender<SystemEvent>) -> PlatformResult<Self> {
        Self::init_with_hotkeys(strings, &HotkeyConfig::default(), event_tx)
    }

    pub fn init_with_hotkeys(
        strings: &Strings,
        hotkeys: &HotkeyConfig,
        event_tx: Sender<SystemEvent>,
    ) -> PlatformResult<Self> {
        let menu = build_tray_menu(strings, hotkeys, None)?;

        let menu_tx = event_tx.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let action = match event.id().0.as_str() {
                MENU_SNIP => Some(TrayAction::Snip),
                MENU_PASTE => Some(TrayAction::PastePin),
                MENU_TOGGLE_PINS => Some(TrayAction::ToggleAllPins),
                MENU_DISABLE_CLICK_THROUGH => Some(TrayAction::DisableAllClickThrough),
                MENU_SETTINGS => Some(TrayAction::OpenSettings),
                MENU_CANCEL => Some(TrayAction::CancelUpdate),
                MENU_LATER => Some(TrayAction::DeferUpdate),
                MENU_SKIP => Some(TrayAction::SkipUpdate),
                MENU_INSTALL => Some(TrayAction::InstallUpdate),
                MENU_UPDATE => Some(TrayAction::CheckUpdates),
                MENU_QUIT => Some(TrayAction::Quit),
                _ => None,
            };
            if let Some(act) = action {
                let _ = menu_tx.try_send(SystemEvent::Tray(act));
            }
        }));

        TrayIconEvent::set_event_handler(Some(move |_event: TrayIconEvent| {
            // Left-click tray quick action can be bound here based on user config.
        }));

        let icon = build_default_tray_icon()?;
        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_tooltip(&strings.app_name);

        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(icon);

        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(icon);

        let tray_icon = builder
            .build()
            .map_err(|e| PlatformError::Tray(e.to_string()))?;

        Ok(Self {
            tray_icon,
            menu,
            update: None,
        })
    }

    /// Hot-reload the OS menu bar / taskbar tray menu labels immediately after a locale or hotkey change.
    pub fn update_menu(&mut self, strings: &Strings, hotkeys: &HotkeyConfig) -> PlatformResult<()> {
        let next_menu = build_tray_menu(strings, hotkeys, self.update.as_ref())?;
        self.tray_icon.set_menu(Some(Box::new(next_menu.clone())));
        self.menu = next_menu;
        Ok(())
    }

    pub fn set_update(
        &mut self,
        update: Option<UpdateMenu>,
        strings: &Strings,
        hotkeys: &HotkeyConfig,
    ) -> PlatformResult<()> {
        if self.update != update {
            self.update = update;
            self.update_menu(strings, hotkeys)?;
        }
        Ok(())
    }

    pub fn update_locale(&mut self, strings: &Strings) -> PlatformResult<()> {
        self.update_menu(strings, &HotkeyConfig::default())
    }
}

fn build_default_tray_icon() -> PlatformResult<Icon> {
    #[cfg(target_os = "macos")]
    let (size, rgba) = (44, include_bytes!("../../../assets/icons/tray-mac.rgba"));
    #[cfg(not(target_os = "macos"))]
    let (size, rgba) = (32, include_bytes!("../../../assets/icons/tray.rgba"));
    Icon::from_rgba(rgba.to_vec(), size, size).map_err(|e| PlatformError::Tray(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_keys_follow_live_bindings() {
        let mut keys = HotkeyConfig::default();
        assert_eq!(
            configured_key(&keys.snip),
            Some(Accelerator::new(Modifiers::empty(), Code::F1))
        );
        assert_eq!(
            configured_key(&keys.toggle_all_pins),
            Some(Accelerator::new(Modifiers::SHIFT, Code::F3))
        );
        assert_eq!(
            configured_key(&keys.toggle_click_through),
            Some(Accelerator::new(Modifiers::SHIFT, Code::F4))
        );
        assert_eq!(configured_key(" "), None);
        assert_eq!(configured_key("invalid"), None);
        assert!(TrayAction::Quit.app_shortcut(&keys).is_some());
        keys.quick_snip_copy = Some("CmdOrCtrl+Q".into());
        assert!(TrayAction::Quit.app_shortcut(&keys).is_none());
        assert!(TrayAction::OpenSettings.app_shortcut(&keys).is_some());
    }

    #[test]
    fn formats_tray_labels_with_custom_hotkeys_across_locales() {
        assert_eq!(
            format_tray_hotkey_label("截图 (F1)", "Cmd+Shift+A"),
            "截图 (Cmd+Shift+A)"
        );
        assert_eq!(
            format_tray_hotkey_label("Pin Clipboard (F3)", "Ctrl+Shift+V"),
            "Pin Clipboard (Ctrl+Shift+V)"
        );
        assert_eq!(
            format_tray_hotkey_label("スクリーンショット (F1)", ""),
            "スクリーンショット"
        );
    }
}
