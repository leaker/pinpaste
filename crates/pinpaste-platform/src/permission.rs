use pinpaste_core::geometry::LogicalRect;

use crate::PlatformResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionKind {
    ScreenRecording,
    Accessibility,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionState {
    Granted,
    Denied,
    NotRequired,
}

pub trait PermissionManager: Send + Sync {
    fn check(&self, kind: PermissionKind) -> PermissionState;
    fn request_or_open_settings(&self, kind: PermissionKind) -> PlatformResult<()>;
    /// Must be called on the main thread.
    fn settings_window(&self) -> SettingsWindow {
        SettingsWindow::Closed
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SettingsWindow {
    /// System Settings is not running. It quits with its last window.
    Closed,
    /// Running, but minimized, hidden or on another Space.
    Hidden,
    Visible {
        frame: LogicalRect,
        /// Usable area of the display it is on, without the Dock and menu bar.
        screen: LogicalRect,
        /// Windows of other apps in front of it.
        above: Vec<LogicalRect>,
    },
}

const SETTINGS_SIDEBAR_WIDTH: f32 = 232.;
const GUIDE_GAP: f32 = 8.;

impl SettingsWindow {
    pub fn is_frontmost(&self) -> bool {
        matches!(self, Self::Visible { above, .. } if above.is_empty())
    }

    /// Frame for a guide directly below the app list, overlapping the window
    /// only when the screen has no room left. `None` while it should be hidden.
    pub fn guide_frame(&self, height: f32) -> Option<LogicalRect> {
        let Self::Visible {
            frame,
            screen,
            above,
        } = self
        else {
            return None;
        };
        let sidebar = SETTINGS_SIDEBAR_WIDTH.min(frame.width / 2.);
        let width = frame.width - sidebar - GUIDE_GAP;
        let guide = LogicalRect::new(
            (frame.x + sidebar)
                .min(screen.x + screen.width - width - GUIDE_GAP)
                .max(screen.x + GUIDE_GAP),
            (frame.y + frame.height + GUIDE_GAP).min(screen.y + screen.height - height - GUIDE_GAP),
            width,
            height,
        );
        let covered = above.iter().any(|w| {
            w.x < guide.x + guide.width
                && guide.x < w.x + w.width
                && w.y < guide.y + guide.height
                && guide.y < w.y + w.height
        });
        (!covered).then_some(guide)
    }
}

pub struct DefaultPermissionManager;

impl PermissionManager for DefaultPermissionManager {
    fn check(&self, kind: PermissionKind) -> PermissionState {
        #[cfg(target_os = "macos")]
        {
            crate::macos::check_permission(kind)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = kind;
            PermissionState::NotRequired
        }
    }

    fn request_or_open_settings(&self, kind: PermissionKind) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::open_permission_settings(kind)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = kind;
            Ok(())
        }
    }

    #[cfg(target_os = "macos")]
    fn settings_window(&self) -> SettingsWindow {
        crate::macos::system_settings_window()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(y: f32, height: f32, above: Vec<LogicalRect>) -> SettingsWindow {
        SettingsWindow::Visible {
            frame: LogicalRect::new(400., y, 740., height),
            screen: LogicalRect::new(0., 30., 1512., 870.),
            above,
        }
    }

    #[test]
    fn guide_sits_below_the_app_list_and_stays_on_screen() {
        let guide = settings(100., 600., vec![]).guide_frame(130.).unwrap();
        assert_eq!(guide, LogicalRect::new(632., 708., 500., 130.));
        // No room below: overlap the bottom of the window instead.
        let guide = settings(40., 850., vec![]).guide_frame(130.).unwrap();
        assert_eq!(guide.y + guide.height, 892.);
    }

    #[test]
    fn guide_hides_with_settings_or_beneath_another_window() {
        assert_eq!(SettingsWindow::Closed.guide_frame(130.), None);
        assert_eq!(SettingsWindow::Hidden.guide_frame(130.), None);
        let far = LogicalRect::new(0., 100., 300., 300.);
        assert!(settings(100., 600., vec![far]).guide_frame(130.).is_some());
        let over = LogicalRect::new(0., 100., 900., 700.);
        assert_eq!(settings(100., 600., vec![over]).guide_frame(130.), None);
        assert!(!settings(100., 600., vec![far]).is_frontmost());
        assert!(settings(100., 600., vec![]).is_frontmost());
    }
}
