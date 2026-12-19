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
}
