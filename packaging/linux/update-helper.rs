//! Standalone zero-dependency Linux update helper for PinPaste.
//!
//! Built with standalone `rustc` during Linux packaging so it carries no GUI or
//! FUSE library dependencies and can safely outlive an unmounted AppImage.
//! To prevent arbitrary-directory deletion vulnerabilities, this binary never
//! performs recursive directory removal (`remove_dir_all`): it only unlinks the
//! specific regular files it owns and calls non-recursive `rmdir` on its
//! validated `0700` private temporary directory.

use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

unsafe extern "C" {
    fn geteuid() -> u32;
    fn kill(pid: i32, sig: i32) -> i32;
}

const SIGTERM: i32 = 15;
const ESRCH: i32 = 3;
const DEFAULT_WAIT_OLD_MS: u64 = 30_000;
const DEFAULT_READY_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 300_000;
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Replace,
    Relaunch,
}

struct Config {
    mode: Mode,
    old_pid: i32,
    target: PathBuf,
    staged: Option<PathBuf>,
    temp_dir: PathBuf,
    version: String,
    old_appdir: Option<PathBuf>,
    self_cleanup: Option<PathBuf>,
    wait_old: Duration,
    ready_timeout: Duration,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "pinpaste-update-helper: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let cfg = parse_args()?;
    // SAFETY: `geteuid` takes no arguments and is thread-safe.
    let euid = unsafe { geteuid() };

    validate_config(&cfg, euid)?;

    let ready_path = cfg.temp_dir.join("ready");
    if fs::symlink_metadata(&ready_path).is_ok() {
        return Err("ready marker already exists before launch".into());
    }

    // Signal the parent process that validation succeeded and the helper is active.
    let ack_path = cfg.temp_dir.join("helper-ack");
    write_new_file(&ack_path, b"ok\n")?;

    if let Some(self_bin) = &cfg.self_cleanup {
        remove_owned_regular_file(self_bin, euid);
    }

    let result = match cfg.mode {
        Mode::Replace => run_replace(&cfg, &ready_path, euid),
        Mode::Relaunch => run_relaunch(&cfg),
    };

    cleanup_temp_dir(&cfg.temp_dir, euid);
    result
}

fn run_replace(cfg: &Config, ready_path: &Path, euid: u32) -> Result<(), String> {
    let staged = cfg
        .staged
        .as_ref()
        .ok_or_else(|| "missing --staged path".to_string())?;
    let target_dir = cfg
        .target
        .parent()
        .ok_or_else(|| "target has no parent directory".to_string())?;

    if !wait_for_pid_exit(cfg.old_pid, cfg.wait_old) {
        remove_owned_regular_file(staged, euid);
        return Err("timed out waiting for previous PinPaste process to exit".into());
    }

    if let Some(old_appdir) = &cfg.old_appdir {
        wait_for_path_unmount(old_appdir, Duration::from_secs(3));
    }

    let backup = unique_backup_path(target_dir)?;
    create_backup(&cfg.target, &backup)?;

    if let Err(err) = fs::rename(staged, &cfg.target) {
        remove_owned_regular_file(staged, euid);
        remove_owned_regular_file(&backup, euid);
        return Err(format!("failed to replace target executable: {err}"));
    }
    sync_directory(target_dir);

    let confirmed = match spawn_candidate(&cfg.target, ready_path, &cfg.version, cfg) {
        Ok(mut child) => {
            wait_for_confirmation(&mut child, ready_path, &cfg.version, cfg.ready_timeout)
        }
        Err(_) => false,
    };

    if confirmed {
        remove_owned_regular_file(&backup, euid);
        sync_directory(target_dir);
        return Ok(());
    }

    // Startup failed or timed out: atomically restore backup and relaunch with PINPASTE_UPDATE_FAILED=1.
    fs::rename(&backup, &cfg.target)
        .map_err(|err| format!("failed to restore previous executable during rollback: {err}"))?;
    sync_directory(target_dir);

    spawn_rollback(&cfg.target, cfg)
        .map_err(|err| format!("failed to launch rolled-back executable: {err}"))?;
    Ok(())
}

fn run_relaunch(cfg: &Config) -> Result<(), String> {
    if !wait_for_pid_exit(cfg.old_pid, cfg.wait_old) {
        return Err("timed out waiting for previous PinPaste process to exit".into());
    }
    let mut cmd = clean_command(&cfg.target, cfg);
    cmd.env_remove("PINPASTE_UPDATE_READY")
        .env_remove("PINPASTE_UPDATE_VERSION")
        .env_remove("PINPASTE_UPDATE_FAILED")
        .env_remove("PINPASTE_FAILED_VERSION");
    cmd.spawn()
        .map_err(|err| format!("failed to relaunch installed package: {err}"))?;
    Ok(())
}

fn wait_for_confirmation(
    child: &mut Child,
    ready_path: &Path,
    expected_version: &str,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match check_ready_marker(ready_path, expected_version) {
            ReadyState::Confirmed => {
                // Ensure the process did not immediately exit with an error code.
                if let Ok(Some(status)) = child.try_wait() {
                    return status.success();
                }
                return true;
            }
            ReadyState::Invalid => {
                terminate_child(child);
                return false;
            }
            ReadyState::Pending => {}
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success()
                    && matches!(
                        check_ready_marker(ready_path, expected_version),
                        ReadyState::Confirmed
                    )
                {
                    return true;
                }
                return false;
            }
            Ok(None) => {}
            Err(_) => {
                terminate_child(child);
                return false;
            }
        }

        if Instant::now() >= deadline {
            terminate_child(child);
            return false;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

enum ReadyState {
    Pending,
    Confirmed,
    Invalid,
}

fn check_ready_marker(ready_path: &Path, expected_version: &str) -> ReadyState {
    let Ok(meta) = fs::symlink_metadata(ready_path) else {
        return ReadyState::Pending;
    };
    if !meta.file_type().is_file() || meta.len() > 128 {
        return ReadyState::Invalid;
    }
    let Ok(mut file) = File::open(ready_path) else {
        return ReadyState::Invalid;
    };
    let mut buf = Vec::with_capacity(64);
    if file.read_to_end(&mut buf).is_err() {
        return ReadyState::Invalid;
    }
    let Ok(text) = std::str::from_utf8(&buf) else {
        return ReadyState::Invalid;
    };
    let trimmed = text.trim();
    if trimmed == expected_version {
        ReadyState::Confirmed
    } else if trimmed.is_empty() || expected_version.starts_with(trimmed) {
        // Allow brief partial-write window between create_new and write_all flush.
        ReadyState::Pending
    } else {
        ReadyState::Invalid
    }
}

fn terminate_child(child: &mut Child) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    let pid = child.id();
    if let Ok(pid_i32) = i32::try_from(pid) {
        // SAFETY: sending SIGTERM to our direct child process before reaping it.
        unsafe {
            let _ = kill(pid_i32, SIGTERM);
        }
    }
    let grace = Instant::now() + Duration::from_secs(2);
    while Instant::now() < grace {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        thread::sleep(POLL_INTERVAL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn spawn_candidate(
    target: &Path,
    ready_path: &Path,
    version: &str,
    cfg: &Config,
) -> std::io::Result<Child> {
    let mut cmd = clean_command(target, cfg);
    cmd.env("PINPASTE_UPDATE_READY", ready_path)
        .env("PINPASTE_UPDATE_VERSION", version)
        .env_remove("PINPASTE_UPDATE_FAILED")
        .env_remove("PINPASTE_FAILED_VERSION");
    cmd.spawn()
}

fn spawn_rollback(target: &Path, cfg: &Config) -> std::io::Result<Child> {
    let mut cmd = clean_command(target, cfg);
    cmd.env_remove("PINPASTE_UPDATE_READY")
        .env_remove("PINPASTE_UPDATE_VERSION")
        .env("PINPASTE_UPDATE_FAILED", "1")
        .env("PINPASTE_FAILED_VERSION", &cfg.version);
    let mut child = cmd.spawn()?;
    thread::sleep(Duration::from_millis(100));
    if let Some(status) = child.try_wait()?
        && !status.success()
    {
        return Err(std::io::Error::other(
            "rolled-back executable exited immediately with failure",
        ));
    }
    Ok(child)
}

fn clean_command(target: &Path, cfg: &Config) -> Command {
    let mut cmd = Command::new(target);
    cmd.current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_remove("APPIMAGE")
        .env_remove("APPDIR")
        .env_remove("ARGV0")
        .env_remove("OWD")
        .env_remove("APPIMAGE_UUID");

    if let Some(old_appdir) = &cfg.old_appdir {
        for key in ["PATH", "LD_LIBRARY_PATH", "XDG_DATA_DIRS"] {
            if let Some(val) = env::var_os(key) {
                let filtered = strip_prefix_entries(&val, old_appdir);
                if filtered.is_empty() {
                    cmd.env_remove(key);
                } else {
                    cmd.env(key, filtered);
                }
            }
        }
    }
    cmd
}

fn strip_prefix_entries(value: &OsStr, prefix: &Path) -> OsString {
    let kept: Vec<PathBuf> = env::split_paths(value)
        .filter(|entry| !entry.starts_with(prefix))
        .collect();
    env::join_paths(kept).unwrap_or_default()
}

fn create_backup(target: &Path, backup: &Path) -> Result<(), String> {
    if fs::hard_link(target, backup).is_ok() {
        return Ok(());
    }
    // Fall back to full copy on filesystems without hard-link support (e.g. exFAT/FAT32 USB drives).
    let perms = fs::symlink_metadata(target)
        .map_err(|e| format!("cannot stat target for backup: {e}"))?
        .permissions();
    let mut src = File::open(target).map_err(|e| format!("cannot open target for backup: {e}"))?;
    let mut dst = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(backup)
        .map_err(|e| format!("cannot create backup file: {e}"))?;
    if let Err(err) = std::io::copy(&mut src, &mut dst)
        .and_then(|_| dst.set_permissions(perms))
        .and_then(|_| dst.sync_all())
    {
        let _ = fs::remove_file(backup);
        return Err(format!("cannot write backup copy: {err}"));
    }
    Ok(())
}

fn unique_backup_path(dir: &Path) -> Result<PathBuf, String> {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for attempt in 0..32u32 {
        let candidate = dir.join(format!(".pinpaste-backup-{pid}-{nanos}-{attempt}.bak"));
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err("unable to allocate unique backup filename".into())
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .and_then(|_| file.write_all(bytes))
        .and_then(|_| file.sync_all())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn wait_for_pid_exit(pid: i32, timeout: Duration) -> bool {
    if pid <= 0 {
        return true;
    }
    let deadline = Instant::now() + timeout;
    while is_pid_alive(pid) {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(POLL_INTERVAL);
    }
    true
}

fn is_pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 checks process existence without delivering a signal.
    let rc = unsafe { kill(pid, 0) };
    if rc != 0 {
        let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if err == ESRCH {
            return false;
        }
    }
    if let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat"))
        && let Some(idx) = stat.rfind(')')
        && let Some(state) = stat.get(idx + 2..).and_then(|s| s.chars().next())
    {
        return !matches!(state, 'Z' | 'X');
    }
    rc == 0
}

fn wait_for_path_unmount(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while path.exists() && Instant::now() < deadline {
        thread::sleep(POLL_INTERVAL);
    }
}

fn sync_directory(dir: &Path) {
    if let Ok(f) = File::open(dir) {
        let _ = f.sync_all();
    }
}

fn remove_owned_regular_file(path: &Path, euid: u32) {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_file()
        && meta.uid() == euid
    {
        let _ = fs::remove_file(path);
    }
}

fn cleanup_temp_dir(temp_dir: &Path, euid: u32) {
    let Ok(dir_meta) = fs::symlink_metadata(temp_dir) else {
        return;
    };
    if !dir_meta.file_type().is_dir()
        || dir_meta.uid() != euid
        || (dir_meta.mode() & 0o777) != 0o700
    {
        return;
    }
    let Some(name) = temp_dir.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    if !name.starts_with("pinpaste-update-") {
        return;
    }
    for known in ["ready", "helper-ack", "pinpaste-update-helper"] {
        let file = temp_dir.join(known);
        if let Ok(meta) = fs::symlink_metadata(&file)
            && !meta.file_type().is_dir()
            && meta.uid() == euid
        {
            let _ = fs::remove_file(&file);
        }
    }
    // Non-recursive rmdir only: fails harmlessly if any unexpected entry exists.
    let _ = fs::remove_dir(temp_dir);
}

fn validate_config(cfg: &Config, euid: u32) -> Result<(), String> {
    if cfg.version.is_empty()
        || cfg.version.len() > 64
        || !cfg
            .version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return Err("invalid semantic version string".into());
    }

    if !cfg.temp_dir.is_absolute() {
        return Err("--temp-dir must be an absolute path".into());
    }
    let temp_name = cfg
        .temp_dir
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "--temp-dir missing valid directory name".to_string())?;
    if !temp_name.starts_with("pinpaste-update-") || temp_name.len() <= "pinpaste-update-".len() {
        return Err("--temp-dir must have prefix 'pinpaste-update-'".into());
    }
    let temp_meta = fs::symlink_metadata(&cfg.temp_dir)
        .map_err(|e| format!("cannot inspect --temp-dir: {e}"))?;
    if !temp_meta.file_type().is_dir() {
        return Err("--temp-dir must be a real directory (not a symlink)".into());
    }
    if temp_meta.uid() != euid {
        return Err("--temp-dir is not owned by the current user".into());
    }
    if (temp_meta.mode() & 0o777) != 0o700 {
        return Err("--temp-dir permissions must be 0700".into());
    }

    if !cfg.target.is_absolute() {
        return Err("--target must be an absolute path".into());
    }
    let target_parent = cfg
        .target
        .parent()
        .ok_or_else(|| "--target has no parent directory".to_string())?;
    let parent_meta = fs::symlink_metadata(target_parent)
        .map_err(|e| format!("cannot inspect target parent directory: {e}"))?;
    if !parent_meta.file_type().is_dir() {
        return Err("target parent must be a real directory".into());
    }
    let target_meta =
        fs::symlink_metadata(&cfg.target).map_err(|e| format!("cannot inspect --target: {e}"))?;
    if !target_meta.file_type().is_file() {
        return Err("--target must be a regular file (not a symlink)".into());
    }

    match cfg.mode {
        Mode::Replace => {
            if target_meta.uid() != euid {
                return Err("--target is not owned by the current user".into());
            }
            let staged = cfg
                .staged
                .as_ref()
                .ok_or_else(|| "--staged is required in replace mode".to_string())?;
            if !staged.is_absolute() || staged.parent() != Some(target_parent) {
                return Err("--staged must reside in the same directory as --target".into());
            }
            let staged_name = staged
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| "--staged filename is invalid".to_string())?;
            if !staged_name.starts_with(".pinpaste-") || !staged_name.ends_with(".new") {
                return Err("--staged filename must match '.pinpaste-*.new'".into());
            }
            let staged_meta = fs::symlink_metadata(staged)
                .map_err(|e| format!("cannot inspect --staged: {e}"))?;
            if !staged_meta.file_type().is_file() || staged_meta.uid() != euid {
                return Err("--staged must be a regular file owned by the current user".into());
            }
        }
        Mode::Relaunch => {
            if cfg.staged.is_some() {
                return Err("--staged is not allowed in relaunch mode".into());
            }
        }
    }

    if let Some(self_bin) = &cfg.self_cleanup {
        let in_temp = self_bin == &cfg.temp_dir.join("pinpaste-update-helper");
        let in_target_dir = self_bin.parent() == Some(target_parent)
            && self_bin
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.starts_with(".pinpaste-helper-"));
        if !in_temp && !in_target_dir {
            return Err("--self-cleanup path outside permitted helper locations".into());
        }
    }

    Ok(())
}

fn parse_args() -> Result<Config, String> {
    let mut args = env::args_os().skip(1);
    let mut mode = Mode::Replace;
    let mut old_pid: Option<i32> = None;
    let mut target: Option<PathBuf> = None;
    let mut staged: Option<PathBuf> = None;
    let mut temp_dir: Option<PathBuf> = None;
    let mut version: Option<String> = None;
    let mut old_appdir: Option<PathBuf> = None;
    let mut self_cleanup: Option<PathBuf> = None;
    let mut wait_old_ms = DEFAULT_WAIT_OLD_MS;
    let mut ready_timeout_ms = DEFAULT_READY_TIMEOUT_MS;

    while let Some(flag) = args.next() {
        let flag_str = flag
            .to_str()
            .ok_or_else(|| "non-UTF-8 flag argument".to_string())?;
        let next_val =
            |args: &mut std::iter::Skip<env::ArgsOs>, name: &str| -> Result<OsString, String> {
                args.next()
                    .ok_or_else(|| format!("missing value for {name}"))
            };
        match flag_str {
            "--mode" => {
                let v = next_val(&mut args, "--mode")?;
                mode = match v.to_str() {
                    Some("replace") => Mode::Replace,
                    Some("relaunch") => Mode::Relaunch,
                    _ => return Err("unsupported --mode (expected replace or relaunch)".into()),
                };
            }
            "--old-pid" => {
                let v = next_val(&mut args, "--old-pid")?;
                old_pid = Some(
                    v.to_str()
                        .ok_or_else(|| "invalid --old-pid".to_string())?
                        .parse::<i32>()
                        .map_err(|_| "invalid integer for --old-pid".to_string())?,
                );
            }
            "--target" => target = Some(PathBuf::from(next_val(&mut args, "--target")?)),
            "--staged" => staged = Some(PathBuf::from(next_val(&mut args, "--staged")?)),
            "--temp-dir" => temp_dir = Some(PathBuf::from(next_val(&mut args, "--temp-dir")?)),
            "--version" => {
                version = Some(
                    next_val(&mut args, "--version")?
                        .into_string()
                        .map_err(|_| "--version must be valid UTF-8".to_string())?,
                );
            }
            "--old-appdir" => {
                old_appdir = Some(PathBuf::from(next_val(&mut args, "--old-appdir")?));
            }
            "--self-cleanup" => {
                self_cleanup = Some(PathBuf::from(next_val(&mut args, "--self-cleanup")?));
            }
            "--wait-old-ms" => {
                let ms = next_val(&mut args, "--wait-old-ms")?
                    .to_str()
                    .ok_or_else(|| "invalid --wait-old-ms".to_string())?
                    .parse::<u64>()
                    .map_err(|_| "invalid integer for --wait-old-ms".to_string())?;
                if !(50..=MAX_TIMEOUT_MS).contains(&ms) {
                    return Err("--wait-old-ms out of range".into());
                }
                wait_old_ms = ms;
            }
            "--ready-timeout-ms" => {
                let ms = next_val(&mut args, "--ready-timeout-ms")?
                    .to_str()
                    .ok_or_else(|| "invalid --ready-timeout-ms".to_string())?
                    .parse::<u64>()
                    .map_err(|_| "invalid integer for --ready-timeout-ms".to_string())?;
                if !(50..=MAX_TIMEOUT_MS).contains(&ms) {
                    return Err("--ready-timeout-ms out of range".into());
                }
                ready_timeout_ms = ms;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(Config {
        mode,
        old_pid: old_pid.ok_or_else(|| "missing --old-pid".to_string())?,
        target: target.ok_or_else(|| "missing --target".to_string())?,
        staged,
        temp_dir: temp_dir.ok_or_else(|| "missing --temp-dir".to_string())?,
        version: version.ok_or_else(|| "missing --version".to_string())?,
        old_appdir,
        self_cleanup,
        wait_old: Duration::from_millis(wait_old_ms),
        ready_timeout: Duration::from_millis(ready_timeout_ms),
    })
}
