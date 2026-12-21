use std::path::Path;
#[cfg(any(all(target_os = "macos", not(feature = "mas")), target_os = "linux"))]
use std::path::PathBuf;

#[cfg(not(all(target_os = "macos", feature = "mas")))]
use crate::PlatformError;
use crate::PlatformResult;

pub const MACOS_LAUNCH_AGENT_LABEL: &str = "dev.pinpaste.PinPaste";

fn macos_login_identity() -> (&'static str, &'static str) {
    #[cfg(target_os = "macos")]
    if objc2_foundation::NSBundle::mainBundle()
        .bundleIdentifier()
        .is_some_and(|id| id.to_string() == "top.pinpaste.app.dev")
    {
        return ("top.pinpaste.app.dev", "top.pinpaste.app.dev");
    }
    (MACOS_LAUNCH_AGENT_LABEL, "top.pinpaste.app")
}

/// Enable or disable launching PinPaste automatically when the user logs in.
pub fn set_launch_at_login(enabled: bool) -> PlatformResult<()> {
    #[cfg(all(target_os = "macos", feature = "mas"))]
    {
        crate::macos::set_smappservice_login_item(enabled)
    }
    #[cfg(all(target_os = "macos", not(feature = "mas")))]
    {
        set_macos_launch_agent(enabled)
    }
    #[cfg(target_os = "windows")]
    {
        if crate::updates::Channel::detect() == crate::updates::Channel::Store {
            return Err(PlatformError::Unsupported("MSIX startup task"));
        }
        set_windows_run_key(enabled)
    }
    #[cfg(target_os = "linux")]
    {
        set_linux_autostart_desktop(enabled)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = enabled;
        Err(PlatformError::Unsupported("launch_at_login"))
    }
}

/// Query whether PinPaste is currently registered to launch at login on this OS.
pub fn is_launch_at_login_enabled() -> bool {
    #[cfg(all(target_os = "macos", feature = "mas"))]
    {
        crate::macos::is_smappservice_login_item_enabled()
    }
    #[cfg(all(target_os = "macos", not(feature = "mas")))]
    {
        macos_launch_agent_path().is_some_and(|p| p.exists())
    }
    #[cfg(target_os = "windows")]
    {
        crate::updates::Channel::detect() != crate::updates::Channel::Store
            && is_windows_run_key_enabled()
    }
    #[cfg(target_os = "linux")]
    {
        linux_autostart_desktop_path().is_some_and(|p| p.exists())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Render a clean macOS LaunchAgent `.plist` pointing directly at `exe_path`.
pub fn render_macos_launch_agent_plist(exe_path: &Path) -> String {
    let (label, identifier) = macos_login_identity();
    let escaped_exe = xml_escape(&exe_path.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{label}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped_exe}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>AssociatedBundleIdentifiers</key>
    <array>
        <string>{identifier}</string>
    </array>
</dict>
</plist>
"#
    )
}

/// Render an XDG autostart `.desktop` entry for Linux desktop environments,
/// escaping shell-reserved characters inside `Exec="..."` and `%` field codes per XDG spec.
pub fn render_linux_desktop_entry(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy();
    let mut quoted = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '$' => quoted.push_str("\\$"),
            '`' => quoted.push_str("\\`"),
            '%' => quoted.push_str("%%"),
            other => quoted.push(other),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=PinPaste\nComment=Lightweight Screenshot, Annotation & Pin Tool\nExec=\"{quoted}\"\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(all(target_os = "macos", not(feature = "mas")))]
fn macos_launch_agent_path() -> Option<PathBuf> {
    let base = directories::BaseDirs::new()?;
    Some(
        base.home_dir()
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{}.plist", macos_login_identity().0)),
    )
}

#[cfg(all(target_os = "macos", not(feature = "mas")))]
fn set_macos_launch_agent(enabled: bool) -> PlatformResult<()> {
    let plist_path = macos_launch_agent_path().ok_or_else(|| {
        PlatformError::Permission("unable to resolve ~/Library/LaunchAgents".into())
    })?;
    if !enabled {
        if plist_path.exists() {
            std::fs::remove_file(&plist_path)
                .map_err(|e| PlatformError::Permission(format!("remove LaunchAgent plist: {e}")))?;
        }
        return Ok(());
    }
    let exe = std::env::current_exe()
        .map_err(|e| PlatformError::Permission(format!("resolve current_exe: {e}")))?;
    if let Some(parent) = plist_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| PlatformError::Permission(format!("create LaunchAgents dir: {e}")))?;
    }
    let content = render_macos_launch_agent_plist(&exe);
    let tmp = plist_path.with_extension("plist.tmp");
    std::fs::write(&tmp, content)
        .map_err(|e| PlatformError::Permission(format!("write LaunchAgent plist: {e}")))?;
    std::fs::rename(&tmp, &plist_path)
        .map_err(|e| PlatformError::Permission(format!("commit LaunchAgent plist: {e}")))?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_autostart_desktop_path() -> Option<PathBuf> {
    let base = directories::BaseDirs::new()?;
    Some(base.config_dir().join("autostart").join("pinpaste.desktop"))
}

#[cfg(target_os = "linux")]
fn set_linux_autostart_desktop(enabled: bool) -> PlatformResult<()> {
    let path = linux_autostart_desktop_path().ok_or_else(|| {
        PlatformError::Permission("unable to resolve XDG autostart directory".into())
    })?;
    if !enabled {
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|e| PlatformError::Permission(format!("remove autostart file: {e}")))?;
        }
        return Ok(());
    }
    let exe = std::env::current_exe()
        .map_err(|e| PlatformError::Permission(format!("resolve current_exe: {e}")))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| PlatformError::Permission(format!("create autostart dir: {e}")))?;
    }
    std::fs::write(&path, render_linux_desktop_entry(&exe))
        .map_err(|e| PlatformError::Permission(format!("write autostart file: {e}")))?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "windows")]
fn set_windows_run_key(enabled: bool) -> PlatformResult<()> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
        RegOpenKeyExW, RegSetValueExW,
    };

    let subkey = wide_null(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let value_name = wide_null("PinPaste");
    let mut hkey: HKEY = std::ptr::null_mut();

    // SAFETY: valid null-terminated UTF-16 registry subkey and output handle.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status != 0 {
        return Err(PlatformError::Permission(format!(
            "RegOpenKeyExW failed with status {status}"
        )));
    }

    let result = if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| PlatformError::Permission(format!("resolve current_exe: {e}")))?;
        let data = wide_null(&format!("\"{}\"", exe.to_string_lossy()));
        let byte_len = (data.len() * std::mem::size_of::<u16>()) as u32;
        // SAFETY: `hkey` is open for KEY_SET_VALUE and `data` is a null-terminated UTF-16 string.
        let set_status = unsafe {
            RegSetValueExW(
                hkey,
                value_name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                byte_len,
            )
        };
        if set_status == 0 {
            Ok(())
        } else {
            Err(PlatformError::Permission(format!(
                "RegSetValueExW failed with status {set_status}"
            )))
        }
    } else {
        // SAFETY: `hkey` is open for KEY_SET_VALUE; missing value (ERROR_FILE_NOT_FOUND = 2) is fine.
        let del_status = unsafe { RegDeleteValueW(hkey, value_name.as_ptr()) };
        if del_status == 0 || del_status == 2 {
            Ok(())
        } else {
            Err(PlatformError::Permission(format!(
                "RegDeleteValueW failed with status {del_status}"
            )))
        }
    };

    // SAFETY: close opened registry key handle.
    unsafe {
        RegCloseKey(hkey);
    }
    result
}

#[cfg(target_os = "windows")]
fn is_windows_run_key_enabled() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};

    let subkey = wide_null(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let value_name = wide_null("PinPaste");
    let mut size: u32 = 0;
    // SAFETY: querying value presence only (null buffer pointer).
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value_name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        ) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_escaped_macos_launch_agent_plist() {
        let plist = render_macos_launch_agent_plist(Path::new(
            "/Applications/Pin&Paste <App>/Contents/MacOS/pinpaste",
        ));
        assert!(plist.contains("<string>dev.pinpaste.PinPaste</string>"));
        assert!(plist.contains("<string>top.pinpaste.app</string>"));
        assert!(plist.contains("<true/>"));
        assert!(plist.contains("/Applications/Pin&amp;Paste &lt;App&gt;/Contents/MacOS/pinpaste"));
    }

    #[test]
    fn renders_linux_xdg_desktop_entry() {
        let entry = render_linux_desktop_entry(Path::new("/usr/local/bin/pin$paste%1"));
        assert!(entry.contains("Name=PinPaste"));
        assert!(entry.contains("Exec=\"/usr/local/bin/pin\\$paste%%1\""));
        assert!(entry.contains("X-GNOME-Autostart-enabled=true"));
    }
}
