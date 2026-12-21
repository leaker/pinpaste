use async_channel::Sender;
use muda::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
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

fn build_tray_menu(
    strings: &Strings,
    hotkeys: &HotkeyConfig,
    update: Option<&UpdateMenu>,
) -> PlatformResult<Menu> {
    let menu = Menu::new();
    let snip_label = format_tray_hotkey_label(&strings.tray.snip, &hotkeys.snip);
    let paste_label = format_tray_hotkey_label(&strings.tray.paste, &hotkeys.paste_pin);
    let item_snip = MenuItem::with_id(MenuId::new(MENU_SNIP), &snip_label, true, None);
    let item_paste = MenuItem::with_id(MenuId::new(MENU_PASTE), &paste_label, true, None);
    let item_toggle = MenuItem::with_id(
        MenuId::new(MENU_TOGGLE_PINS),
        &strings.tray.toggle_pins,
        true,
        None,
    );
    let item_escape = MenuItem::with_id(
        MenuId::new(MENU_DISABLE_CLICK_THROUGH),
        &strings.tray.disable_click_through,
        true,
        None,
    );
    let item_settings = MenuItem::with_id(
        MenuId::new(MENU_SETTINGS),
        &strings.tray.settings,
        true,
        None,
    );
    let item_quit = MenuItem::with_id(MenuId::new(MENU_QUIT), &strings.tray.quit, true, None);

    menu.append_items(&[
        &item_snip,
        &item_paste,
        &PredefinedMenuItem::separator(),
        &item_toggle,
        &item_escape,
        &PredefinedMenuItem::separator(),
        &item_settings,
    ])
    .map_err(|e| PlatformError::Tray(e.to_string()))?;
    if crate::updates::Channel::detect().direct() {
        if let Some(state) = update {
            let st = &strings.settings;
            let label = match (state.installing, state.waiting, state.failed) {
                (true, true, _) => st.update_waiting.clone(),
                (true, _, _) => st.installing_update.clone(),
                (_, _, true) => format!("{} v{}", st.retry_update, state.version),
                _ => format!("{} v{}", st.install_update, state.version),
            };
            let add = |id: &'static str, label: &str, enabled: bool| {
                menu.append(&MenuItem::with_id(MenuId::new(id), label, enabled, None))
                    .map_err(|e| PlatformError::Tray(e.to_string()))
            };
            add(MENU_INSTALL, &label, !state.installing)?;
            if state.cancellable {
                add(MENU_CANCEL, &st.cancel_update, true)?;
            }
            if !state.installing && !state.native {
                add(MENU_LATER, &st.later_update, true)?;
                add(MENU_SKIP, &st.skip_update, true)?;
            }
        }
        menu.append(&MenuItem::with_id(
            MenuId::new(MENU_UPDATE),
            &strings.settings.check_update,
            !update.is_some_and(|state| state.installing),
            None,
        ))
        .map_err(|e| PlatformError::Tray(e.to_string()))?;
    }
    menu.append(&item_quit)
        .map_err(|e| PlatformError::Tray(e.to_string()))?;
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
