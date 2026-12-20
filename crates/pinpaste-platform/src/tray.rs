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
const MENU_QUIT: &str = "tray.quit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Snip,
    PastePin,
    ToggleAllPins,
    DisableAllClickThrough,
    OpenSettings,
    Quit,
}

/// Main-thread owner of the OS system tray icon & menu. Must remain alive while running.
pub struct TrayGuard {
    tray_icon: TrayIcon,
    menu: Menu,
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

fn build_tray_menu(strings: &Strings, hotkeys: &HotkeyConfig) -> PlatformResult<Menu> {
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
        &item_quit,
    ])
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
        let menu = build_tray_menu(strings, hotkeys)?;

        let menu_tx = event_tx.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let action = match event.id().0.as_str() {
                MENU_SNIP => Some(TrayAction::Snip),
                MENU_PASTE => Some(TrayAction::PastePin),
                MENU_TOGGLE_PINS => Some(TrayAction::ToggleAllPins),
                MENU_DISABLE_CLICK_THROUGH => Some(TrayAction::DisableAllClickThrough),
                MENU_SETTINGS => Some(TrayAction::OpenSettings),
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

        Ok(Self { tray_icon, menu })
    }

    /// Hot-reload the OS menu bar / taskbar tray menu labels immediately after a locale or hotkey change.
    pub fn update_menu(&mut self, strings: &Strings, hotkeys: &HotkeyConfig) -> PlatformResult<()> {
        let next_menu = build_tray_menu(strings, hotkeys)?;
        self.tray_icon.set_menu(Some(Box::new(next_menu.clone())));
        self.menu = next_menu;
        Ok(())
    }

    pub fn update_locale(&mut self, strings: &Strings) -> PlatformResult<()> {
        self.update_menu(strings, &HotkeyConfig::default())
    }
}

/// Generate a crisp 22x22 procedural tray icon (scissors/frame emblem) so Phase 0 starts
/// reliably with zero external image file dependency.
fn build_default_tray_icon() -> PlatformResult<Icon> {
    const SIZE: u32 = 22;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let on_outer_frame = ((x == 2 || x == 3 || x == SIZE - 4 || x == SIZE - 3)
                && (2..=SIZE - 3).contains(&y))
                || ((y == 2 || y == 3 || y == SIZE - 4 || y == SIZE - 3)
                    && (2..=SIZE - 3).contains(&x));
            let on_inner_pin = (8..=13).contains(&x) && (8..=13).contains(&y);
            if on_outer_frame || on_inner_pin {
                let idx = ((y * SIZE + x) * 4) as usize;
                // Monochrome opaque mask renders crisply as a macOS template icon and taskbar icon.
                rgba[idx] = 240;
                rgba[idx + 1] = 244;
                rgba[idx + 2] = 248;
                rgba[idx + 3] = 255;
            }
        }
    }

    Icon::from_rgba(rgba, SIZE, SIZE).map_err(|e| PlatformError::Tray(e.to_string()))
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
