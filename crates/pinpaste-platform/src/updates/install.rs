//! Only called with a publisher-authorized, hash-verified package.
#[cfg(target_os = "macos")]
use super::{Channel, Update};
#[cfg(target_os = "macos")]
use anyhow::{Context, Result, ensure};
#[cfg(target_os = "macos")]
use std::path::Path;
#[cfg(target_os = "macos")]
use std::process::Command;
#[cfg(target_os = "macos")]
use tempfile::TempDir;

#[cfg(target_os = "macos")]
fn swap(live: &Path, staged: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(live.as_os_str().as_bytes())?;
    let b = CString::new(staged.as_os_str().as_bytes())?;
    // SAFETY: both paths are NUL-terminated and remain alive for the call.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn prepare_mac(
    live: &Path,
    archive: &Path,
    version: &str,
    stage: &Path,
) -> Result<std::path::PathBuf> {
    let candidate = stage.join("PinPaste.app");
    if archive.is_dir() {
        ensure!(
            Command::new("/usr/bin/ditto")
                .arg(archive)
                .arg(&candidate)
                .status()?
                .success(),
            "cannot stage update"
        );
    } else {
        ensure!(
            Command::new("/usr/bin/ditto")
                .args(["-x", "-k", "--qtn"])
                .arg(archive)
                .arg(stage)
                .status()?
                .success(),
            "cannot extract update"
        );
    }
    validate_mac(live, &candidate, version)?;
    Ok(candidate)
}

#[cfg(target_os = "macos")]
fn validate_mac(live: &Path, candidate: &Path, version: &str) -> Result<()> {
    ensure!(
        !candidate.is_symlink() && candidate.join("Contents/MacOS/pinpaste").is_file(),
        "unexpected bundle"
    );
    let plist = candidate.join("Contents/Info.plist");
    for (key, value) in [
        ("CFBundleIdentifier", "top.pinpaste.app"),
        ("CFBundleShortVersionString", version),
        ("CFBundleExecutable", "pinpaste"),
    ] {
        let result = Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw"])
            .arg(&plist)
            .output()?;
        ensure!(
            result.status.success() && String::from_utf8(result.stdout)?.trim() == value,
            "incorrect bundle metadata"
        );
    }
    // A signed distribution must never downgrade to a different team or ad hoc code.
    let info = Command::new("/usr/bin/codesign")
        .args(["-dv", "--verbose=4"])
        .arg(live)
        .output()?;
    ensure!(info.status.success(), "cannot identify running bundle");
    let description = String::from_utf8(info.stderr)?;
    let team = description
        .lines()
        .find_map(|s| s.strip_prefix("TeamIdentifier="))
        .context("missing signing identity")?;
    let mut verify = Command::new("/usr/bin/codesign");
    verify.args(["--verify", "--deep", "--strict"]);
    if team != "not set" {
        ensure!(
            team.len() == 10 && team.bytes().all(|b| b.is_ascii_alphanumeric()),
            "invalid team"
        );
        verify.arg("-R").arg(format!(r#"=anchor apple generic and identifier "top.pinpaste.app" and certificate leaf[subject.OU] = "{team}" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"#));
    }
    ensure!(
        verify.arg(candidate).status()?.success(),
        "invalid bundle signature"
    );
    if team != "not set" {
        ensure!(
            Command::new("/usr/sbin/spctl")
                .args(["--assess", "--type", "execute"])
                .arg(candidate)
                .status()?
                .success(),
            "Gatekeeper rejected update"
        );
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn sparkle_delta(
    update: &Update,
    manifest: &[u8],
    dir: &Path,
    fetch: impl FnOnce(&Update) -> Result<std::path::PathBuf>,
) -> Result<std::path::PathBuf> {
    let name = format!("{}.from-{}.sparkle", update.name, env!("CARGO_PKG_VERSION"));
    let index: serde_json::Value = serde_json::from_slice(manifest)?;
    let entry = index["sparkle"]
        .as_array()
        .and_then(|v| v.iter().find(|e| e["filename"] == name))
        .context("no Sparkle delta")?;
    let size = entry["size_bytes"].as_u64().context("missing size")?;
    ensure!(size > 0 && size < update.size, "not a smaller patch");
    let exe = std::env::current_exe()?;
    let live = exe.ancestors().nth(3).context("not an app")?;
    let tool = live.join("Contents/Helpers/BinaryDelta");
    ensure!(tool.is_file(), "no Sparkle delta engine");
    let patch = fetch(&Update {
        name,
        size,
        digest: entry["sha256"]
            .as_str()
            .context("missing digest")?
            .to_owned(),
        ..update.clone()
    })?;
    let app = dir.join("PinPaste.app");
    ensure!(
        Command::new(tool)
            .arg("apply")
            .arg(live)
            .arg(&app)
            .arg(patch)
            .status()?
            .success(),
        "delta rejected"
    );
    validate_mac(live, &app, &update.version.to_string())?;
    Ok(app)
}

#[cfg(target_os = "macos")]
fn restart(target: &Path, backup: &Path, version: &str) -> Result<()> {
    let helper = backup.join("Contents/Helpers/PinPasteRelaunch");
    let helper = if helper.is_file() {
        helper
    } else {
        target.join("Contents/Helpers/PinPasteRelaunch")
    };
    Command::new(helper)
        .arg(std::process::id().to_string())
        .arg(target)
        .arg(backup)
        .arg(version)
        .current_dir("/")
        .spawn()?;
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn apply(channel: Channel, update: &Update, _dir: TempDir, file: &Path) -> Result<()> {
    let exe = std::env::current_exe()?;
    let live = exe.ancestors().nth(3).context("not an app bundle")?;
    ensure!(
        channel == Channel::Mac
            && live.extension().is_some_and(|e| e == "app")
            && live.join("Contents/MacOS/pinpaste") == exe
            && !live.starts_with("/Volumes")
            && !live
                .components()
                .any(|c| c.as_os_str() == "AppTranslocation"),
        "move PinPaste to Applications first"
    );
    use std::os::unix::fs::PermissionsExt;
    let stage = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .prefix(".pinpaste-")
        .tempdir_in(live.parent().context("no bundle parent")?)?;
    let next = prepare_mac(live, file, &update.version().to_string(), stage.path())?;
    swap(live, &next)?;
    // After the atomic swap the old app belongs to the helper, even on rollback failure.
    let _ = stage.keep();
    if let Err(e) = restart(live, &next, &update.version().to_string()) {
        swap(live, &next)?;
        std::fs::remove_dir_all(next.parent().unwrap())?;
        return Err(e);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod linux;
#[cfg(target_os = "linux")]
pub(super) use linux::apply;

#[cfg(windows)]
#[path = "windows.rs"]
mod windows;
#[cfg(windows)]
pub(super) use windows::apply;

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires Developer ID signed apps and ad hoc candidates"]
    fn developer_id_update_policy() -> Result<()> {
        let signed = std::path::PathBuf::from(std::env::var("PINPASTE_SIGNED_DIR")?);
        let candidates = std::path::PathBuf::from(std::env::var("PINPASTE_CANDIDATES_DIR")?);
        for cpu in ["arm64", "x64"] {
            let live = signed.join(cpu).join("PinPaste.app");
            let ad_hoc = candidates.join(cpu).join("PinPaste.app");
            let version = env!("CARGO_PKG_VERSION");
            // A pre-notarization bundle may still be rejected by Gatekeeper.
            // It must first pass the exact Developer ID requirement used at runtime.
            if let Err(e) = validate_mac(&live, &live, version) {
                assert_eq!(e.to_string(), "Gatekeeper rejected update");
            }
            let error = validate_mac(&live, &ad_hoc, version).unwrap_err();
            assert_eq!(error.to_string(), "incorrect bundle metadata");
            // Even a copy claiming the production ID must pass the team check.
            let tmp = tempfile::tempdir()?;
            let forged = tmp.path().join("PinPaste.app");
            ensure!(
                Command::new("ditto")
                    .arg(&ad_hoc)
                    .arg(&forged)
                    .status()?
                    .success()
            );
            ensure!(
                Command::new("plutil")
                    .args([
                        "-replace",
                        "CFBundleIdentifier",
                        "-string",
                        "top.pinpaste.app"
                    ])
                    .arg(forged.join("Contents/Info.plist"))
                    .status()?
                    .success()
            );
            ensure!(
                Command::new("codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(&forged)
                    .status()?
                    .success()
            );
            let error = validate_mac(&live, &forged, version).unwrap_err();
            assert_eq!(error.to_string(), "invalid bundle signature");
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the collected macOS app archives"]
    fn mac_bundle_replacement() -> Result<()> {
        let root = std::path::PathBuf::from(std::env::var("PINPASTE_RELEASE_DIR")?);
        let version = env!("CARGO_PKG_VERSION");
        for cpu in ["arm64", "x64"] {
            let archive = root.join(format!("PinPaste-{version}-macos-{cpu}.app.zip"));
            let tmp = tempfile::tempdir()?;
            let live = tmp.path().join("Previous name (test).app");
            ensure!(
                Command::new("/usr/bin/ditto")
                    .args(["-x", "-k"])
                    .arg(&archive)
                    .arg(tmp.path())
                    .status()?
                    .success()
            );
            std::fs::rename(tmp.path().join("PinPaste.app"), &live)?;
            let stage = tempfile::tempdir_in(tmp.path())?;
            let next = prepare_mac(&live, &archive, version, stage.path())?;
            use std::os::unix::fs::MetadataExt;
            let before = live.metadata()?.ino();
            let after = next.metadata()?.ino();
            swap(&live, &next)?;
            assert_eq!(live.metadata()?.ino(), after);
            assert_eq!(next.metadata()?.ino(), before);
            swap(&live, &next)?;
            assert_eq!(live.metadata()?.ino(), before);
            let invalid = tempfile::tempdir_in(tmp.path())?;
            assert!(prepare_mac(&live, &archive, "999.0.0", invalid.path()).is_err());
        }
        Ok(())
    }
}
