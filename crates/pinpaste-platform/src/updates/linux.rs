//! Linux update installation for Debian (APT), AppImage, and portable tar.gz archives.
//! Only called with a publisher-authorized, Ed25519- and SHA-256-verified package.

use crate::updates::{Channel, Update};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::{Builder, NamedTempFile, TempDir};

const TAR_TIMEOUT: Duration = Duration::from_secs(60);
const DPKG_QUERY_TIMEOUT: Duration = Duration::from_secs(15);
const APT_INSTALL_TIMEOUT: Duration = Duration::from_secs(300);
const APPIMAGE_EXTRACT_TIMEOUT: Duration = Duration::from_secs(30);
const HELPER_ACK_TIMEOUT: Duration = Duration::from_secs(5);
const HELPER_REL_PATH: &str = "lib/pinpaste/pinpaste-update-helper";

pub(crate) fn apply(channel: Channel, update: &Update, dir: TempDir, file: &Path) -> Result<()> {
    // SAFETY: `geteuid` takes no arguments and is thread-safe.
    let euid = unsafe { libc::geteuid() };
    validate_private_temp_dir(dir.path(), euid)?;
    validate_downloaded_file(file, dir.path(), euid)?;

    match channel {
        Channel::Debian => apply_debian(update, dir, file, euid),
        Channel::LinuxArchive => apply_archive(update, dir, file, euid),
        Channel::AppImage => apply_appimage(update, dir, file, euid),
        _ => bail!("unsupported Linux update channel"),
    }
}

fn apply_debian(update: &Update, dir: TempDir, file: &Path, euid: u32) -> Result<()> {
    let exe = env::current_exe().context("cannot determine running executable")?;
    ensure!(
        exe == Path::new("/usr/bin/pinpaste"),
        "Debian updates require /usr/bin/pinpaste"
    );
    ensure!(
        file.extension() == Some(OsStr::new("deb")),
        "expected .deb package"
    );
    verify_deb_package(file, &update.version().to_string(), dir.path())?;

    let pkexec = Path::new("/usr/bin/pkexec");
    let apt_get = Path::new("/usr/bin/apt-get");
    let env_bin = Path::new("/usr/bin/env");
    ensure!(
        pkexec.is_file(),
        "graphical authorization agent (pkexec) unavailable"
    );
    ensure!(apt_get.is_file() && env_bin.is_file(), "APT is unavailable");

    // Resolve dependencies through system APT only after explicit Polkit authorization,
    // preserving the system's default APT sandbox for remote dependency downloads.
    let mut cmd = Command::new(pkexec);
    cmd.arg(env_bin)
        .arg("DEBIAN_FRONTEND=noninteractive")
        .arg(apt_get)
        .args([
            "-o",
            "DPkg::Lock::Timeout=60",
            "-o",
            "Acquire::Retries=2",
            "-o",
            "Acquire::http::Timeout=30",
            "-o",
            "Acquire::https::Timeout=30",
            "-o",
            "Dpkg::Options::=--force-confdef",
            "-o",
            "Dpkg::Options::=--force-confold",
            "install",
            "-y",
            "--",
        ])
        .arg(file)
        .current_dir("/");

    let status = run_with_timeout(&mut cmd, APT_INSTALL_TIMEOUT)
        .context("APT package installation failed")?;
    if matches!(status.code(), Some(126 | 127)) {
        bail!("package installation was not authorized");
    }
    ensure!(status.success(), "APT package installation failed");

    let _ = fs::remove_file(file);

    let helper = locate_installed_helper(&exe)?;
    verify_elf(&helper, false)?;

    spawn_and_confirm_helper(
        &helper,
        HelperLaunch {
            mode: "relaunch",
            target: &exe,
            staged: None,
            temp_dir: dir.path(),
            version: &update.version().to_string(),
            old_appdir: None,
        },
        euid,
        false,
    )?;
    let _ = dir.keep();
    Ok(())
}

fn apply_archive(update: &Update, dir: TempDir, file: &Path, euid: u32) -> Result<()> {
    let target = env::current_exe().context("cannot determine running executable")?;
    validate_replaceable_target(&target, euid)?;

    let root = update
        .filename()
        .strip_suffix(".tar.gz")
        .context("expected .tar.gz archive")?;
    ensure!(
        !root.is_empty()
            && root != "."
            && root != ".."
            && !root.contains('/')
            && !root.contains('\\'),
        "invalid archive root name"
    );

    let extract_dir = Builder::new()
        .prefix("extract-")
        .tempdir_in(dir.path())
        .context("cannot create extraction directory")?;
    let bin_member = format!("{root}/bin/pinpaste");
    let helper_member = format!("{root}/{HELPER_REL_PATH}");

    if !extract_tar_members(file, extract_dir.path(), &[&bin_member, &helper_member])? {
        ensure!(
            extract_tar_members(file, extract_dir.path(), &[&bin_member])?,
            "cannot extract executable from archive"
        );
    }

    let extracted_bin = extract_dir.path().join(&bin_member);
    verify_elf(&extracted_bin, false)?;

    let extracted_helper = extract_dir.path().join(&helper_member);
    let helper_src = if extracted_helper.is_file() {
        extracted_helper
    } else {
        locate_installed_helper(&target)?
    };
    verify_elf(&helper_src, false)?;

    let staged = stage_replacement(&target, &extracted_bin)?;
    refresh_adjacent_helper(&target, &helper_src, euid);

    // Stage the helper executable before dropping `extract_dir` and deleting `file`
    // so `dir` only contains files known to the helper's non-recursive cleanup.
    let helper_copy = copy_helper_to_temp(&helper_src, dir.path())?;
    drop(extract_dir);
    let _ = fs::remove_file(file);

    let version = update.version().to_string();
    if let Err(err) = spawn_and_confirm_helper(
        &helper_copy,
        HelperLaunch {
            mode: "replace",
            target: &target,
            staged: Some(&staged),
            temp_dir: dir.path(),
            version: &version,
            old_appdir: None,
        },
        euid,
        true,
    ) {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }

    let _ = dir.keep();
    Ok(())
}

fn apply_appimage(update: &Update, dir: TempDir, file: &Path, euid: u32) -> Result<()> {
    let appimage_env = env::var_os("APPIMAGE").context("APPIMAGE environment variable missing")?;
    let target = PathBuf::from(appimage_env);
    validate_replaceable_target(&target, euid)?;
    verify_elf(file, true)?;

    let extract_dir = Builder::new()
        .prefix("extract-")
        .tempdir_in(dir.path())
        .context("cannot create helper extraction directory")?;
    let helper_src = locate_appimage_helper(file, extract_dir.path())?;
    verify_elf(&helper_src, false)?;

    let helper_copy = copy_helper_to_temp(&helper_src, dir.path())?;
    drop(extract_dir);

    let staged = stage_replacement(&target, file)?;
    let _ = fs::remove_file(file);

    let old_appdir = env::var_os("APPDIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    let version = update.version().to_string();

    if let Err(err) = spawn_and_confirm_helper(
        &helper_copy,
        HelperLaunch {
            mode: "replace",
            target: &target,
            staged: Some(&staged),
            temp_dir: dir.path(),
            version: &version,
            old_appdir: old_appdir.as_deref(),
        },
        euid,
        true,
    ) {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }

    let _ = dir.keep();
    Ok(())
}

struct HelperLaunch<'a> {
    mode: &'a str,
    target: &'a Path,
    staged: Option<&'a Path>,
    temp_dir: &'a Path,
    version: &'a str,
    old_appdir: Option<&'a Path>,
}

fn spawn_and_confirm_helper(
    helper_bin: &Path,
    launch: HelperLaunch<'_>,
    euid: u32,
    cleanup_helper_bin: bool,
) -> Result<()> {
    let ack_path = launch.temp_dir.join("helper-ack");
    let _ = fs::remove_file(&ack_path);

    let mut fallback_bin: Option<PathBuf> = None;
    let spawn_attempt = |exe: &Path, self_cleanup: Option<&Path>| -> std::io::Result<Child> {
        let mut cmd = Command::new(exe);
        cmd.arg("--mode")
            .arg(launch.mode)
            .arg("--old-pid")
            .arg(std::process::id().to_string())
            .arg("--target")
            .arg(launch.target)
            .arg("--temp-dir")
            .arg(launch.temp_dir)
            .arg("--version")
            .arg(launch.version);
        if let Some(staged) = launch.staged {
            cmd.arg("--staged").arg(staged);
        }
        if let Some(appdir) = launch.old_appdir {
            cmd.arg("--old-appdir").arg(appdir);
        }
        if let Some(clean) = self_cleanup {
            cmd.arg("--self-cleanup").arg(clean);
        }
        cmd.current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };

    let primary_cleanup = cleanup_helper_bin.then_some(helper_bin);
    let mut child = match spawn_attempt(helper_bin, primary_cleanup) {
        Ok(c) => c,
        Err(err) if cleanup_helper_bin && err.kind() == std::io::ErrorKind::PermissionDenied => {
            // `/tmp` may be mounted `noexec`; fall back to `target`'s directory, which is executable.
            let target_dir = launch
                .target
                .parent()
                .context("target has no parent directory")?;
            let alt = copy_helper_adjacent(helper_bin, target_dir)?;
            let _ = fs::remove_file(helper_bin);
            let res = spawn_attempt(&alt, Some(&alt));
            if res.is_err() {
                let _ = fs::remove_file(&alt);
            } else {
                fallback_bin = Some(alt);
            }
            res.context("failed to launch update helper")?
        }
        Err(err) => return Err(err).context("failed to launch update helper"),
    };

    let deadline = Instant::now() + HELPER_ACK_TIMEOUT;
    loop {
        if let Ok(meta) = fs::symlink_metadata(&ack_path)
            && meta.file_type().is_file()
            && meta.uid() == euid
        {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            if let Some(alt) = &fallback_bin {
                let _ = fs::remove_file(alt);
            }
            bail!("update helper exited prematurely ({status})");
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(alt) = &fallback_bin {
                let _ = fs::remove_file(alt);
            }
            bail!("update helper initialization timed out");
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn copy_helper_to_temp(src: &Path, temp_dir: &Path) -> Result<PathBuf> {
    let dst = temp_dir.join("pinpaste-update-helper");
    copy_executable_atomic(src, temp_dir, &dst, 0o700)?;
    Ok(dst)
}

fn copy_helper_adjacent(src: &Path, target_dir: &Path) -> Result<PathBuf> {
    let mut tmp = Builder::new()
        .prefix(".pinpaste-helper-")
        .tempfile_in(target_dir)
        .context("cannot stage helper next to executable")?;
    let mut reader = File::open(src).context("cannot open helper binary")?;
    std::io::copy(&mut reader, &mut tmp)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o700))?;
    tmp.as_file().sync_all()?;
    let (_, path) = tmp
        .keep()
        .map_err(|e| anyhow::anyhow!("cannot persist helper binary: {}", e.error))?;
    Ok(path)
}

fn stage_replacement(target: &Path, candidate_src: &Path) -> Result<PathBuf> {
    let target_dir = target
        .parent()
        .context("target executable has no parent directory")?;
    let target_mode = fs::symlink_metadata(target)?.permissions().mode() & 0o777;
    let staged_mode = (target_mode | 0o700) & 0o777;

    let mut tmp = Builder::new()
        .prefix(".pinpaste-stage-")
        .suffix(".new")
        .tempfile_in(target_dir)
        .context("target directory is not writable")?;
    let mut src = File::open(candidate_src).context("cannot read verified update payload")?;
    std::io::copy(&mut src, &mut tmp)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(staged_mode))?;
    tmp.as_file().sync_all()?;
    let (_, path) = tmp
        .keep()
        .map_err(|e| anyhow::anyhow!("cannot stage replacement executable: {}", e.error))?;
    if let Ok(dir_file) = File::open(target_dir) {
        let _ = dir_file.sync_all();
    }
    Ok(path)
}

fn copy_executable_atomic(src: &Path, dir: &Path, dst: &Path, mode: u32) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(dir)?;
    let mut input = File::open(src)?;
    std::io::copy(&mut input, &mut tmp)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(dst)
        .map_err(|e| anyhow::anyhow!("cannot persist {}: {}", dst.display(), e.error))?;
    Ok(())
}

fn refresh_adjacent_helper(target: &Path, helper_src: &Path, euid: u32) {
    let Some(bin_dir) = target.parent() else {
        return;
    };
    let Some(prefix_dir) = bin_dir.parent() else {
        return;
    };
    let helper_dir = prefix_dir.join("lib/pinpaste");
    let Ok(meta) = fs::symlink_metadata(&helper_dir) else {
        return;
    };
    if !meta.file_type().is_dir() || meta.uid() != euid {
        return;
    }
    let dst = helper_dir.join("pinpaste-update-helper");
    if let Ok(mut tmp) = NamedTempFile::new_in(&helper_dir)
        && let Ok(mut input) = File::open(helper_src)
        && std::io::copy(&mut input, &mut tmp).is_ok()
        && tmp
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))
            .is_ok()
        && tmp.as_file().sync_all().is_ok()
    {
        let _ = tmp.persist(&dst);
    }
}

fn locate_installed_helper(exe: &Path) -> Result<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = exe.parent() {
        if let Some(prefix) = dir.parent() {
            candidates.push(prefix.join(HELPER_REL_PATH));
        }
        candidates.push(dir.join("pinpaste-update-helper"));
    }
    candidates.push(PathBuf::from("/usr/lib/pinpaste/pinpaste-update-helper"));

    candidates
        .into_iter()
        .find(|p| fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_file()))
        .context("missing pinpaste-update-helper binary")
}

fn locate_appimage_helper(new_appimage: &Path, extract_dir: &Path) -> Result<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(appdir) = env::var_os("APPDIR") {
        candidates.push(PathBuf::from(appdir).join("usr").join(HELPER_REL_PATH));
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        if let Some(prefix) = dir.parent() {
            candidates.push(prefix.join(HELPER_REL_PATH));
        }
        candidates.push(dir.join("pinpaste-update-helper"));
    }
    if let Some(found) = candidates
        .into_iter()
        .find(|p| fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_file()))
    {
        return Ok(found);
    }

    // Userspace fallback: Type 2 AppImages extract embedded entries without FUSE.
    let mut work = extract_dir.to_path_buf();
    let rel_member = format!("usr/{HELPER_REL_PATH}");
    let temp_exec = extract_dir.join("candidate.AppImage");
    copy_executable_atomic(new_appimage, extract_dir, &temp_exec, 0o700)?;
    let mut cmd = Command::new(&temp_exec);
    cmd.arg("--appimage-extract")
        .arg(&rel_member)
        .current_dir(&work);
    let status = run_with_timeout(&mut cmd, APPIMAGE_EXTRACT_TIMEOUT)
        .context("cannot extract update helper from AppImage")?;
    let _ = fs::remove_file(&temp_exec);
    ensure!(status.success(), "AppImage helper extraction failed");
    work.push("squashfs-root");
    work.push(&rel_member);
    ensure!(
        fs::symlink_metadata(&work).is_ok_and(|m| m.file_type().is_file()),
        "extracted AppImage helper is invalid"
    );
    Ok(work)
}

fn extract_tar_members(archive: &Path, dest: &Path, members: &[&str]) -> Result<bool> {
    let mut cmd = Command::new("/usr/bin/tar");
    cmd.args(["--no-same-owner", "--no-same-permissions", "-xzf"])
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .arg("--");
    for member in members {
        cmd.arg(member);
    }
    cmd.current_dir("/");
    let status = run_with_timeout(&mut cmd, TAR_TIMEOUT)?;
    Ok(status.success())
}

fn verify_deb_package(file: &Path, expected_version: &str, temp_dir: &Path) -> Result<()> {
    let mut hdr = [0u8; 8];
    File::open(file)
        .and_then(|mut f| f.read_exact(&mut hdr))
        .context("cannot read Debian package header")?;
    ensure!(&hdr == b"!<arch>\n", "invalid Debian archive signature");

    let expected_arch = match env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => bail!("unsupported Linux architecture"),
    };

    for (field, expected) in [
        ("Package", "pinpaste"),
        ("Version", expected_version),
        ("Architecture", expected_arch),
    ] {
        let actual = query_deb_field(file, field, temp_dir)?;
        ensure!(
            actual.trim() == expected,
            "Debian package metadata mismatch for {field}"
        );
    }
    Ok(())
}

fn query_deb_field(file: &Path, field: &str, temp_dir: &Path) -> Result<String> {
    let out_file = NamedTempFile::new_in(temp_dir)?;
    let stdout_handle = out_file.reopen()?;
    let mut cmd = Command::new("/usr/bin/dpkg-deb");
    cmd.arg("--field")
        .arg(file)
        .arg(field)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_handle))
        .stderr(Stdio::null());
    let status =
        run_with_timeout_raw(&mut cmd, DPKG_QUERY_TIMEOUT).context("dpkg-deb inspection failed")?;
    ensure!(status.success(), "cannot inspect Debian package metadata");
    let bytes = fs::read(out_file.path())?;
    ensure!(bytes.len() <= 4096, "unexpected dpkg-deb field size");
    Ok(String::from_utf8(bytes)?)
}

fn verify_elf(path: &Path, require_appimage_magic: bool) -> Result<()> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("missing {}", path.display()))?;
    ensure!(
        meta.file_type().is_file(),
        "expected regular executable file (not a symlink)"
    );
    let mut hdr = [0u8; 20];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut hdr))
        .context("executable is truncated")?;
    ensure!(&hdr[0..4] == b"\x7fELF", "invalid ELF signature");
    ensure!(
        hdr[4] == 2 && hdr[5] == 1,
        "expected 64-bit little-endian ELF"
    );
    if require_appimage_magic {
        ensure!(
            &hdr[8..11] == b"AI\x02",
            "missing Type 2 AppImage signature"
        );
    }
    let expected_machine: u16 = match env::consts::ARCH {
        "x86_64" => 62,
        "aarch64" => 183,
        _ => bail!("unsupported CPU architecture"),
    };
    let machine = u16::from_le_bytes([hdr[18], hdr[19]]);
    ensure!(
        machine == expected_machine,
        "ELF architecture mismatch (got {machine}, expected {expected_machine})"
    );
    Ok(())
}

fn validate_private_temp_dir(dir: &Path, euid: u32) -> Result<()> {
    ensure!(dir.is_absolute(), "temporary directory must be absolute");
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid temporary directory name")?;
    ensure!(
        name.starts_with("pinpaste-update-"),
        "unexpected update directory prefix"
    );
    let meta = fs::symlink_metadata(dir).context("cannot inspect temporary directory")?;
    ensure!(
        meta.file_type().is_dir(),
        "temporary path must be a real directory"
    );
    ensure!(
        meta.uid() == euid,
        "temporary directory is not owned by the current user"
    );
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn validate_downloaded_file(file: &Path, dir: &Path, euid: u32) -> Result<()> {
    ensure!(
        file.is_absolute() && file.parent() == Some(dir),
        "update package must reside inside private temporary directory"
    );
    let meta = fs::symlink_metadata(file).context("cannot inspect downloaded package")?;
    ensure!(
        meta.file_type().is_file() && meta.uid() == euid && meta.len() > 0,
        "downloaded package must be a non-empty regular file owned by current user"
    );
    Ok(())
}

fn validate_replaceable_target(target: &Path, euid: u32) -> Result<()> {
    ensure!(target.is_absolute(), "target executable must be absolute");
    let parent = target
        .parent()
        .context("target executable has no parent directory")?;
    let parent_meta =
        fs::symlink_metadata(parent).context("cannot inspect target parent directory")?;
    ensure!(
        parent_meta.file_type().is_dir(),
        "target parent must be a directory"
    );
    let meta = fs::symlink_metadata(target).context("cannot inspect target executable")?;
    ensure!(
        meta.file_type().is_file(),
        "refusing to replace symlink or non-regular target"
    );
    ensure!(
        meta.uid() == euid,
        "target executable is not owned by current user; reinstall with appropriate permissions"
    );
    Ok(())
}

fn run_with_timeout(cmd: &mut Command, timeout: Duration) -> Result<ExitStatus> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    run_with_timeout_raw(cmd, timeout)
}

fn run_with_timeout_raw(cmd: &mut Command, timeout: Duration) -> Result<ExitStatus> {
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let reap_until = Instant::now() + Duration::from_millis(500);
            while Instant::now() < reap_until {
                if child.try_wait()?.is_some() {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            bail!("command timed out after {}s", timeout.as_secs());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elf_validator_checks_magic_and_appimage_header() -> Result<()> {
        let dir = Builder::new().prefix("pinpaste-update-").tempdir()?;
        let machine: u16 = match env::consts::ARCH {
            "x86_64" => 62,
            "aarch64" => 183,
            _ => return Ok(()),
        };
        let mut hdr = [0u8; 32];
        hdr[0..4].copy_from_slice(b"\x7fELF");
        hdr[4] = 2;
        hdr[5] = 1;
        hdr[18..20].copy_from_slice(&machine.to_le_bytes());

        let plain = dir.path().join("plain");
        fs::write(&plain, hdr)?;
        assert!(verify_elf(&plain, false).is_ok());
        assert!(verify_elf(&plain, true).is_err());

        hdr[8..11].copy_from_slice(b"AI\x02");
        let appimage = dir.path().join("app.AppImage");
        fs::write(&appimage, hdr)?;
        assert!(verify_elf(&appimage, false).is_ok());
        assert!(verify_elf(&appimage, true).is_ok());

        let link = dir.path().join("link.AppImage");
        std::os::unix::fs::symlink(&appimage, &link)?;
        assert!(verify_elf(&link, true).is_err());
        Ok(())
    }

    #[test]
    fn command_timeout_terminates_hung_child() {
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("10");
        let err = run_with_timeout(&mut cmd, Duration::from_millis(150)).unwrap_err();
        assert!(err.to_string().contains("timed out"));
    }
}
