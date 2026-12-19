use gpui::Rgba;
use pinpaste_core::config::ThemeMode;

/// Centralized pro-studio neutral color tokens (zero blue/navy cast in Dark or Light mode).
/// Inspired by native macOS Sequoia dark charcoal (#1C1C1E), Linear, Raycast, and CleanShot X.
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub window_bg: Rgba,
    pub sidebar_bg: Rgba,
    pub panel_bg: Rgba,
    pub panel_border: Rgba,
    pub surface: Rgba,
    pub surface_hover: Rgba,
    pub surface_active: Rgba,
    pub surface_muted: Rgba,
    pub track_bg: Rgba,
    pub divider: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    /// Primary focal action / active icon pill (crisp monochrome inverted contrast).
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub accent_text: Rgba,
    /// Elevated neutral selected state for sidebar tabs, segmented pills, and menu rows.
    pub control_active: Rgba,
    pub control_active_border: Rgba,
    pub control_active_text: Rgba,
    /// Calm semantic switch ON state (studio emerald).
    pub toggle_on: Rgba,
    pub danger: Rgba,
    pub danger_hover: Rgba,
    pub danger_text: Rgba,
    pub success: Rgba,
    pub success_bg: Rgba,
    pub warning: Rgba,
    pub warning_bg: Rgba,
    pub toolbar_bg: Rgba,
    pub toolbar_border: Rgba,
    pub menu_bg: Rgba,
    pub menu_border: Rgba,
    pub menu_hover: Rgba,
    pub toast_bg: Rgba,
    pub toast_border: Rgba,
    pub code_bg: Rgba,
    pub pin_text_bg: Rgba,
    pub pin_border: Rgba,
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: f32::from(a) / 255.0,
    }
}

impl ThemePalette {
    pub fn resolve(mode: ThemeMode) -> Self {
        let dark = match mode {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => pinpaste_platform::system_prefers_dark_mode(),
        };
        if dark { Self::dark() } else { Self::light() }
    }

    /// True neutral studio graphite / charcoal dark palette — zero cold navy tint.
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            window_bg: rgba(28, 28, 30, 255), // #1C1C1E macOS neutral charcoal
            sidebar_bg: rgba(22, 22, 24, 255), // #161618 deep neutral obsidian
            panel_bg: rgba(36, 36, 38, 255),  // #242426 elevated neutral panel
            panel_border: rgba(58, 58, 62, 255), // #3A3A3E hairline border
            surface: rgba(42, 42, 46, 255),   // #2A2A2E idle button/chip
            surface_hover: rgba(56, 56, 61, 255), // #38383D crisp hover
            surface_active: rgba(62, 62, 68, 255), // #3E3E44 active neutral well
            surface_muted: rgba(34, 34, 37, 255), // #222225 subtle info well
            track_bg: rgba(20, 20, 22, 255),  // #141416 recessed segmented track
            divider: rgba(46, 46, 50, 230),   // #2E2E32 whisper-thin divider
            text_primary: rgba(244, 244, 245, 255), // #F4F4F5 studio off-white
            text_secondary: rgba(204, 204, 210, 255), // #CCCCD2 refined secondary
            text_muted: rgba(142, 142, 147, 255), // #8E8E93 Apple secondary gray
            accent: rgba(244, 244, 245, 255), // #F4F4F5 inverted studio white
            accent_hover: rgba(224, 224, 228, 255), // #E0E0E4 subtle hover dim
            accent_text: rgba(20, 20, 22, 255), // #141416 crisp dark ink on white
            control_active: rgba(60, 60, 66, 255), // #3C3C42 elevated graphite pill
            control_active_border: rgba(88, 88, 96, 255), // #585860 crisp rim highlight
            control_active_text: rgba(255, 255, 255, 255),
            toggle_on: rgba(40, 167, 102, 255), // #28A766 refined studio emerald
            danger: rgba(127, 29, 29, 235),
            danger_hover: rgba(185, 28, 28, 255),
            danger_text: rgba(254, 202, 202, 255),
            success: rgba(40, 167, 102, 255), // #28A766
            success_bg: rgba(20, 83, 45, 255),
            warning: rgba(234, 179, 8, 255), // #EAB308
            warning_bg: rgba(113, 63, 18, 255),
            toolbar_bg: rgba(24, 24, 27, 245), // #18181BF5 frosted carbon glass
            toolbar_border: rgba(68, 68, 74, 230), // #44444AE6 crisp silver-dark rim
            menu_bg: rgba(28, 28, 30, 248),    // #1C1C1EF8 native macOS dark menu
            menu_border: rgba(66, 66, 72, 235),
            menu_hover: rgba(54, 54, 60, 240), // #36363CF0 refined neutral hover
            toast_bg: rgba(26, 26, 29, 246),
            toast_border: rgba(66, 66, 72, 230),
            code_bg: rgba(18, 18, 20, 255),
            pin_text_bg: rgba(26, 26, 28, 248),
            pin_border: rgba(88, 88, 96, 220), // #585860 subtle architectural frame
        }
    }

    /// True neutral Apple-grade studio light palette — crisp white + neutral stone grays.
    pub fn light() -> Self {
        Self {
            is_dark: false,
            window_bg: rgba(255, 255, 255, 255), // #FFFFFF pure canvas
            sidebar_bg: rgba(245, 245, 247, 255), // #F5F5F7 macOS light sidebar
            panel_bg: rgba(255, 255, 255, 255),
            panel_border: rgba(216, 216, 221, 255), // #D8D8DD crisp neutral rim
            surface: rgba(236, 236, 240, 255),      // #ECECF0 idle pill
            surface_hover: rgba(224, 224, 230, 255), // #E0E0E6 hover
            surface_active: rgba(24, 24, 27, 255),
            surface_muted: rgba(245, 245, 247, 255),
            track_bg: rgba(236, 236, 240, 255), // #ECECF0 recessed light track
            divider: rgba(229, 229, 234, 255),  // #E5E5EA
            text_primary: rgba(24, 24, 27, 255), // #18181B neutral ink
            text_secondary: rgba(63, 63, 70, 255), // #3F3F46
            text_muted: rgba(113, 113, 122, 255), // #71717A
            accent: rgba(24, 24, 27, 255),      // #18181B high-contrast studio ink
            accent_hover: rgba(39, 39, 42, 255),
            accent_text: rgba(255, 255, 255, 255),
            control_active: rgba(255, 255, 255, 255), // elevated white pill on light track
            control_active_border: rgba(204, 204, 212, 255),
            control_active_text: rgba(24, 24, 27, 255),
            toggle_on: rgba(34, 154, 91, 255), // #229A5B refined studio emerald
            danger: rgba(254, 226, 226, 255),
            danger_hover: rgba(254, 202, 202, 255),
            danger_text: rgba(185, 28, 28, 255),
            success: rgba(34, 154, 91, 255),
            success_bg: rgba(220, 252, 231, 255),
            warning: rgba(202, 138, 4, 255),
            warning_bg: rgba(254, 243, 199, 255),
            toolbar_bg: rgba(252, 252, 253, 246),
            toolbar_border: rgba(212, 212, 218, 245),
            menu_bg: rgba(252, 252, 253, 248),
            menu_border: rgba(212, 212, 218, 245),
            menu_hover: rgba(236, 236, 240, 245),
            toast_bg: rgba(252, 252, 253, 248),
            toast_border: rgba(212, 212, 218, 245),
            code_bg: rgba(244, 244, 246, 255),
            pin_text_bg: rgba(252, 252, 253, 248),
            pin_border: rgba(196, 196, 204, 240),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_dark_and_light_palettes() {
        assert!(ThemePalette::resolve(ThemeMode::Dark).is_dark);
        assert!(!ThemePalette::resolve(ThemeMode::Light).is_dark);
        let _ = ThemePalette::resolve(ThemeMode::System);
    }
}
