#![cfg_attr(windows, windows_subsystem = "windows")]

//! Standalone Windows update helper compiled by `build.rs` and embedded into `pinpaste-platform`.

#[allow(dead_code)]
#[path = "windows_common.rs"]
mod common;

#[cfg(not(windows))]
fn main() {
    eprintln!("pinpaste-update-helper is only supported on Windows");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    let code = match win_main::entry() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("pinpaste-update-helper error: {err}");
            1
        }
    };
    std::process::exit(code);
}

#[cfg(windows)]
mod win_main {
    use super::common::{
        self, BACKUP_DIR_PREFIX, CREATE_NO_WINDOW, ENV_FAILED_VERSION, ENV_UPDATE_FAILED,
        ENV_UPDATE_READY, ENV_UPDATE_VERSION, READY_DIR_PREFIX, WORK_DIR_PREFIX,
        win32::{
            ParentHandleState, copy_file_retry, create_private_dir_in, create_private_temp_dir,
            is_reparse_point, move_file_replace_retry, normalize_windows_path, open_parent_process,
            random_hex, system_root_dir, verify_publisher_consistency, wait_for_process_exit,
        },
    };
    use std::{
        env,
        ffi::OsString,
        fs::{self, File},
        io::Read,
        os::windows::process::CommandExt,
        path::{Path, PathBuf},
        process::{Child, Command, ExitStatus},
        thread,
        time::{Duration, Instant},
    };

    const EXIT_OK: i32 = 0;
    const EXIT_ROLLED_BACK: i32 = 2;

    const DEFAULT_PARENT_TIMEOUT_MS: u32 = 60_000;
    const DEFAULT_SETUP_TIMEOUT_MS: u64 = 180_000;
    const DEFAULT_ACK_TIMEOUT_MS: u64 = 30_000;

    const COMPANION_FILES: [&str; 4] =
        ["LICENSE", "README.md", "README.zh-CN.md", "LICENSE-OFL.txt"];

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Mode {
        Portable,
        Setup,
    }

    struct UpdateArgs {
        mode: Mode,
        pid: u32,
        ctime: Option<u64>,
        target: PathBuf,
        version: String,
        package: Option<PathBuf>,
        work_dir: Option<PathBuf>,
        candidate: Option<PathBuf>,
        stage_dir: Option<PathBuf>,
        init_ack: Option<PathBuf>,
        parent_timeout_ms: u32,
        setup_timeout_ms: u64,
        ack_timeout_ms: u64,
    }

    pub fn entry() -> Result<i32, String> {
        let args: Vec<OsString> = env::args_os().skip(1).collect();
        if args.is_empty() {
            return Err("missing arguments".into());
        }

        if let Some(flag) = args[0].to_str() {
            match flag {
                "--verify-publisher" | "--verify-installer-publisher" => {
                    if args.len() != 3 {
                        return Err("usage: --verify-publisher <live_exe> <candidate_exe>".into());
                    }
                    common::win32::verify_publisher(
                        Path::new(&args[1]),
                        Path::new(&args[2]),
                        flag == "--verify-installer-publisher",
                    )?;
                    return Ok(EXIT_OK);
                }
                "--extract-portable" => {
                    if args.len() != 3 {
                        return Err("usage: --extract-portable <archive.zip> <dest.exe>".into());
                    }
                    let bytes = common::extract_portable_exe(
                        Path::new(&args[1]),
                        common::expected_pe_machine(),
                    )?;
                    common::write_new_file_synced(Path::new(&args[2]), &bytes)?;
                    return Ok(EXIT_OK);
                }
                _ => {}
            }
        }

        let parsed = parse_update_args(&args)?;
        run_update(parsed)
    }

    fn parse_update_args(args: &[OsString]) -> Result<UpdateArgs, String> {
        let mut mode = None;
        let mut pid = None;
        let mut ctime = None;
        let mut target = None;
        let mut version = None;
        let mut package = None;
        let mut work_dir = None;
        let mut candidate = None;
        let mut stage_dir = None;
        let mut init_ack = None;
        let mut parent_timeout_ms = DEFAULT_PARENT_TIMEOUT_MS;
        let mut setup_timeout_ms = DEFAULT_SETUP_TIMEOUT_MS;
        let mut ack_timeout_ms = DEFAULT_ACK_TIMEOUT_MS;

        let mut i = 0;
        while i < args.len() {
            let key = args[i]
                .to_str()
                .ok_or_else(|| "non-UTF-8 flag name".to_string())?;
            let val = args
                .get(i + 1)
                .ok_or_else(|| format!("missing value for {key}"))?;
            match key {
                "--mode" => {
                    mode = match val.to_str() {
                        Some("portable") => Some(Mode::Portable),
                        Some("setup") => Some(Mode::Setup),
                        _ => return Err("unsupported --mode (expected portable or setup)".into()),
                    };
                }
                "--pid" => {
                    pid = Some(
                        val.to_str()
                            .ok_or("invalid --pid")?
                            .parse::<u32>()
                            .map_err(|_| "invalid --pid integer")?,
                    );
                }
                "--ctime" => {
                    ctime = Some(
                        val.to_str()
                            .ok_or("invalid --ctime")?
                            .parse::<u64>()
                            .map_err(|_| "invalid --ctime integer")?,
                    );
                }
                "--target" => target = Some(PathBuf::from(val)),
                "--version" => {
                    let v = val
                        .to_str()
                        .ok_or_else(|| "non-UTF-8 --version".to_string())?
                        .to_string();
                    if v.is_empty()
                        || v.starts_with('v')
                        || v.bytes().any(|b| b.is_ascii_whitespace() || b == 0)
                    {
                        return Err("invalid pure --version value".into());
                    }
                    version = Some(v);
                }
                "--package" => package = Some(PathBuf::from(val)),
                "--work-dir" => work_dir = Some(PathBuf::from(val)),
                "--candidate" => candidate = Some(PathBuf::from(val)),
                "--stage-dir" => stage_dir = Some(PathBuf::from(val)),
                "--init-ack" => init_ack = Some(PathBuf::from(val)),
                "--parent-timeout-ms" => {
                    parent_timeout_ms = val
                        .to_str()
                        .ok_or("invalid --parent-timeout-ms")?
                        .parse::<u32>()
                        .map_err(|_| "invalid --parent-timeout-ms integer")?;
                }
                "--setup-timeout-ms" => {
                    setup_timeout_ms = val
                        .to_str()
                        .ok_or("invalid --setup-timeout-ms")?
                        .parse::<u64>()
                        .map_err(|_| "invalid --setup-timeout-ms integer")?;
                }
                "--ack-timeout-ms" => {
                    ack_timeout_ms = val
                        .to_str()
                        .ok_or("invalid --ack-timeout-ms")?
                        .parse::<u64>()
                        .map_err(|_| "invalid --ack-timeout-ms integer")?;
                }
                other => return Err(format!("unknown argument {other}")),
            }
            i += 2;
        }

        Ok(UpdateArgs {
            mode: mode.ok_or("missing --mode")?,
            pid: pid.ok_or("missing --pid")?,
            ctime,
            target: target.ok_or("missing --target")?,
            version: version.ok_or("missing --version")?,
            package,
            work_dir,
            candidate,
            stage_dir,
            init_ack,
            parent_timeout_ms,
            setup_timeout_ms,
            ack_timeout_ms,
        })
    }

    fn run_update(args: UpdateArgs) -> Result<i32, String> {
        let sys_root = system_root_dir()?;
        let _ = env::set_current_dir(&sys_root);

        let target = normalize_windows_path(&args.target)?;
        if !target.is_file() || is_reparse_point(&target)? {
            return Err(format!("invalid target executable {}", target.display()));
        }
        let install_root = target
            .parent()
            .ok_or_else(|| "target executable has no parent directory".to_string())?
            .to_path_buf();
        if !install_root.is_dir() || is_reparse_point(&install_root)? {
            return Err("target directory is missing or a reparse point".into());
        }
        if args.mode == Mode::Setup {
            let valid_name = target
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("pinpaste.exe"));
            if !valid_name {
                return Err("installer mode requires pinpaste.exe target name".into());
            }
        }

        let stage_dir = match args.stage_dir.as_deref() {
            Some(p) => Some(normalize_windows_path(p)?),
            None => None,
        };

        let parent = open_parent_process(args.pid, args.ctime, args.init_ack.is_some())?;

        let ack_dir = create_private_temp_dir(READY_DIR_PREFIX)?;
        let ready_path = ack_dir.join(format!("ready-{}", random_hex()?));
        if !ready_path.is_absolute() || ready_path.exists() {
            let _ = fs::remove_dir_all(&ack_dir);
            return Err("failed to prepare isolated READY path".into());
        }

        // Pre-flight package preparation & Authenticode publisher consistency check.
        let mut created_work_dir: Option<PathBuf> = None;
        let preflight = (|| -> Result<PreparedUpdate, String> {
            match args.mode {
                Mode::Portable => {
                    let (work_dir, candidate) =
                        match (&args.work_dir, &args.candidate, &args.package) {
                            (Some(w), Some(c), _) => {
                                (normalize_windows_path(w)?, normalize_windows_path(c)?)
                            }
                            (None, None, Some(pkg)) => {
                                let pkg_abs = normalize_windows_path(pkg)?;
                                let exe_bytes = common::extract_portable_exe(
                                    &pkg_abs,
                                    common::expected_pe_machine(),
                                )?;
                                let w = create_private_dir_in(&install_root, WORK_DIR_PREFIX)?;
                                created_work_dir = Some(w.clone());
                                let cand = w.join("next.exe");
                                common::write_new_file_synced(&cand, &exe_bytes)?;
                                (w, cand)
                            }
                            _ => {
                                return Err(
                                "portable mode requires (--work-dir and --candidate) or --package"
                                    .into(),
                            );
                            }
                        };
                    if work_dir.parent() != Some(install_root.as_path())
                        || !work_dir
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with(WORK_DIR_PREFIX))
                        || is_reparse_point(&work_dir)?
                        || candidate != work_dir.join("next.exe")
                    {
                        return Err("invalid portable staging directory".into());
                    }
                    if !candidate.is_file() || is_reparse_point(&candidate)? {
                        return Err("portable candidate executable is missing or a symlink".into());
                    }
                    verify_publisher_consistency(&target, &candidate)?;
                    Ok(PreparedUpdate::Portable {
                        work_dir,
                        candidate,
                    })
                }
                Mode::Setup => {
                    let pkg = args
                        .package
                        .as_deref()
                        .ok_or_else(|| "setup mode requires --package".to_string())?;
                    let setup_exe = normalize_windows_path(pkg)?;
                    if !setup_exe.is_file() || is_reparse_point(&setup_exe)? {
                        return Err("installer executable is missing or a symlink".into());
                    }
                    common::win32::verify_publisher(&target, &setup_exe, true)?;
                    Ok(PreparedUpdate::Setup { setup_exe })
                }
            }
        })();

        let prepared = match preflight {
            Ok(p) => p,
            Err(err) => {
                if let Some(w) = created_work_dir {
                    let _ = fs::remove_dir_all(w);
                }
                let _ = fs::remove_dir_all(&ack_dir);
                return Err(err);
            }
        };

        if let Some(init_ack_raw) = args.init_ack.as_deref() {
            let init_ack = normalize_windows_path(init_ack_raw)?;
            if let Err(err) = common::write_new_file_synced(&init_ack, b"ok") {
                if let Some(w) = created_work_dir {
                    let _ = fs::remove_dir_all(w);
                }
                let _ = fs::remove_dir_all(&ack_dir);
                return Err(err);
            }
        }

        if let ParentHandleState::Alive(parent_handle) = parent {
            if let Err(err) = wait_for_process_exit(&parent_handle, args.parent_timeout_ms) {
                // Original process is still running; do not overwrite files or spawn another copy.
                match &prepared {
                    PreparedUpdate::Portable { work_dir, .. } => {
                        let _ = cleanup_work(work_dir);
                    }
                    PreparedUpdate::Setup { .. } => {}
                }
                let _ = fs::remove_dir_all(&ack_dir);
                cleanup_stage(stage_dir.as_deref());
                return Err(err);
            }
            drop(parent_handle);
        }

        match prepared {
            PreparedUpdate::Portable {
                work_dir,
                candidate,
            } => execute_portable_update(
                &target,
                &install_root,
                &work_dir,
                &candidate,
                &ready_path,
                &ack_dir,
                stage_dir.as_deref(),
                &args.version,
                Duration::from_millis(args.ack_timeout_ms),
            ),
            PreparedUpdate::Setup { setup_exe } => execute_setup_update(
                &target,
                &install_root,
                &sys_root,
                &setup_exe,
                &ready_path,
                &ack_dir,
                stage_dir.as_deref(),
                &args.version,
                Duration::from_millis(args.setup_timeout_ms),
                Duration::from_millis(args.ack_timeout_ms),
            ),
        }
    }

    enum PreparedUpdate {
        Portable {
            work_dir: PathBuf,
            candidate: PathBuf,
        },
        Setup {
            setup_exe: PathBuf,
        },
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_portable_update(
        target: &Path,
        install_root: &Path,
        work_dir: &Path,
        candidate: &Path,
        ready_path: &Path,
        ack_dir: &Path,
        stage_dir: Option<&Path>,
        version: &str,
        ack_timeout: Duration,
    ) -> Result<i32, String> {
        let backup_exe = work_dir.join("backup.exe");

        // Keep a valid launcher at its original path even if power is lost before replacement.
        if let Err(err) = copy_file_retry(target, &backup_exe, 30) {
            eprintln!("portable backup copy failed: {err}");
            let spawned = spawn_rolled_back(target, install_root, version).is_ok();
            let _ = cleanup_work(work_dir);
            let _ = fs::remove_dir_all(ack_dir);
            cleanup_stage(stage_dir);
            return if spawned {
                Ok(EXIT_ROLLED_BACK)
            } else {
                Err("failed to copy target to backup and failed to relaunch original".into())
            };
        }

        // Install candidate while keeping `backup_exe` completely intact in `work_dir`.
        let apply_and_verify = (|| -> Result<(), String> {
            move_file_replace_retry(candidate, target, 20)?;
            verify_publisher_consistency(&backup_exe, target)?;
            let mut child = spawn_updated(target, install_root, ready_path, version)?;
            if let Err(ack_err) = wait_for_health_ack(&mut child, ready_path, version, ack_timeout)
            {
                terminate_and_reap(&mut child);
                return Err(ack_err);
            }
            Ok(())
        })();

        match apply_and_verify {
            Ok(()) => {
                // Health ACK succeeded: safe to delete backup and staging artifacts.
                let _ = cleanup_work(work_dir);
                let _ = fs::remove_dir_all(ack_dir);
                cleanup_stage(stage_dir);
                Ok(EXIT_OK)
            }
            Err(err) => {
                eprintln!("portable update failed ({err}); rolling back");
                let restored = restore_executable(&backup_exe, target, install_root);
                let _ = fs::remove_dir_all(ack_dir);
                cleanup_stage(stage_dir);
                if let Err(restore_err) = restored {
                    // Never delete `work_dir` / `backup_exe` if restoring `target` failed.
                    return Err(format!(
                        "portable rollback restore failed ({restore_err}); backup preserved at {}",
                        backup_exe.display()
                    ));
                }
                let relaunch = spawn_rolled_back(target, install_root, version);
                if relaunch.is_ok() {
                    let _ = cleanup_work(work_dir);
                    Ok(EXIT_ROLLED_BACK)
                } else {
                    // Keep backup directory around for diagnostic safety even though target is restored.
                    Err("restored original portable executable, but failed to relaunch it".into())
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_setup_update(
        target: &Path,
        install_root: &Path,
        sys_root: &Path,
        setup_exe: &Path,
        ready_path: &Path,
        ack_dir: &Path,
        stage_dir: Option<&Path>,
        version: &str,
        setup_timeout: Duration,
        ack_timeout: Duration,
    ) -> Result<i32, String> {
        let backup_dir = create_private_dir_in(install_root, BACKUP_DIR_PREFIX)
            .or_else(|_| create_private_temp_dir("pinpaste-setup-backup-"))?;
        let backup_exe = backup_dir.join("pinpaste.exe.bak");
        let backup_files_dir = backup_dir.join("files");

        let backup_prep = (|| -> Result<(), String> {
            let orig_len = fs::metadata(target)
                .map_err(|e| format!("cannot stat original target: {e}"))?
                .len();
            if orig_len == 0 {
                return Err("original target executable is empty".into());
            }
            copy_file_retry(target, &backup_exe, 30)?;
            let bak_len = fs::metadata(&backup_exe)
                .map_err(|e| format!("cannot stat backup target: {e}"))?
                .len();
            if bak_len != orig_len {
                return Err("backup executable size mismatch".into());
            }
            fs::create_dir_all(&backup_files_dir)
                .map_err(|e| format!("cannot create companion backup dir: {e}"))?;
            for name in COMPANION_FILES {
                let src = install_root.join(name);
                if src.is_file() {
                    copy_file_retry(&src, &backup_files_dir.join(name), 5)?;
                }
            }
            Ok(())
        })();

        if let Err(err) = backup_prep {
            eprintln!("installer backup creation failed: {err}");
            let _ = fs::remove_dir_all(&backup_dir);
            let _ = fs::remove_dir_all(ack_dir);
            cleanup_stage(stage_dir);
            let spawned = spawn_rolled_back(target, install_root, version).is_ok();
            return if spawned {
                Ok(EXIT_ROLLED_BACK)
            } else {
                Err("failed to create installer backup and failed to relaunch original".into())
            };
        }

        let install_and_verify = (|| -> Result<(), String> {
            run_inno_setup(setup_exe, install_root, sys_root, setup_timeout)?;
            if !target.is_file() || is_reparse_point(target)? {
                return Err("Inno Setup did not produce a valid pinpaste.exe".into());
            }
            if !install_root.join(".pinpaste-installed").is_dir() {
                return Err("Inno Setup did not preserve .pinpaste-installed marker".into());
            }
            verify_publisher_consistency(&backup_exe, target)?;
            let mut child = spawn_updated(target, install_root, ready_path, version)?;
            if let Err(ack_err) = wait_for_health_ack(&mut child, ready_path, version, ack_timeout)
            {
                terminate_and_reap(&mut child);
                return Err(ack_err);
            }
            Ok(())
        })();

        match install_and_verify {
            Ok(()) => {
                // Health ACK succeeded: safe to delete backup and staging artifacts.
                let _ = fs::remove_dir_all(&backup_dir);
                let _ = fs::remove_dir_all(ack_dir);
                cleanup_stage(stage_dir);
                Ok(EXIT_OK)
            }
            Err(err) => {
                eprintln!("installer update failed ({err}); rolling back");
                let restored = restore_executable(&backup_exe, target, install_root);
                if restored.is_ok() {
                    let _ = fs::create_dir_all(install_root.join(".pinpaste-installed"));
                    for name in COMPANION_FILES {
                        let bak = backup_files_dir.join(name);
                        if bak.is_file() {
                            let _ = copy_file_retry(&bak, &install_root.join(name), 5);
                        }
                    }
                }
                let _ = fs::remove_dir_all(ack_dir);
                cleanup_stage(stage_dir);
                if let Err(restore_err) = restored {
                    // Never delete `backup_dir` if restoring `target` failed.
                    return Err(format!(
                        "installer rollback restore failed ({restore_err}); backup preserved at {}",
                        backup_exe.display()
                    ));
                }
                let relaunch = spawn_rolled_back(target, install_root, version);
                if relaunch.is_ok() {
                    let _ = fs::remove_dir_all(&backup_dir);
                    Ok(EXIT_ROLLED_BACK)
                } else {
                    Err("restored original installed executable, but failed to relaunch it".into())
                }
            }
        }
    }

    fn run_inno_setup(
        setup_exe: &Path,
        install_root: &Path,
        sys_root: &Path,
        timeout: Duration,
    ) -> Result<(), String> {
        let mut root_os = install_root.as_os_str().to_owned();
        let root_lossy = install_root.to_string_lossy();
        if root_lossy.contains('"') {
            return Err("install root contains illegal quote character".into());
        }
        if root_lossy.ends_with('\\') {
            if root_lossy.len() <= 3 {
                root_os.push(".");
            } else {
                let trimmed = root_lossy.trim_end_matches('\\');
                root_os = OsString::from(trimmed);
            }
        }

        let mut dir_arg = OsString::from("/DIR=\"");
        dir_arg.push(&root_os);
        dir_arg.push("\"");

        let mut cmd = Command::new(setup_exe);
        cmd.creation_flags(CREATE_NO_WINDOW)
            .current_dir(sys_root)
            .env_remove(ENV_UPDATE_READY)
            .env_remove(ENV_UPDATE_VERSION)
            .env_remove(ENV_UPDATE_FAILED)
            .env_remove(ENV_FAILED_VERSION)
            .args([
                "/SP-",
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/NOCLOSEAPPLICATIONS",
            ])
            .raw_arg(dir_arg);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to launch Inno Setup installer: {e}"))?;

        let status = wait_child_timeout(&mut child, timeout)?;
        if !status.success() {
            return Err(format!("Inno Setup failed with status {status}"));
        }
        Ok(())
    }

    fn wait_child_timeout(child: &mut Child, timeout: Duration) -> Result<ExitStatus, String> {
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        terminate_and_reap(child);
                        return Err("installer timed out".into());
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                Err(e) => {
                    terminate_and_reap(child);
                    return Err(format!("failed waiting on child process: {e}"));
                }
            }
        }
    }

    fn spawn_updated(
        target: &Path,
        install_root: &Path,
        ready_path: &Path,
        version: &str,
    ) -> Result<Child, String> {
        Command::new(target)
            .current_dir(install_root)
            .env_remove(ENV_UPDATE_FAILED)
            .env_remove(ENV_FAILED_VERSION)
            .env(ENV_UPDATE_READY, ready_path)
            .env(ENV_UPDATE_VERSION, version)
            .spawn()
            .map_err(|e| format!("failed to launch updated executable: {e}"))
    }

    fn spawn_rolled_back(
        target: &Path,
        install_root: &Path,
        failed_version: &str,
    ) -> Result<(), String> {
        Command::new(target)
            .current_dir(install_root)
            .env_remove(ENV_UPDATE_READY)
            .env_remove(ENV_UPDATE_VERSION)
            .env(ENV_UPDATE_FAILED, "1")
            .env(ENV_FAILED_VERSION, failed_version)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("failed to relaunch rolled-back executable: {e}"))
    }

    fn terminate_and_reap(child: &mut Child) {
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Restore `target` from `backup_exe` without deleting or consuming `backup_exe`.
    fn restore_executable(
        backup_exe: &Path,
        target: &Path,
        install_root: &Path,
    ) -> Result<(), String> {
        let expected_len = fs::metadata(backup_exe)
            .map_err(|e| format!("backup executable is unavailable: {e}"))?
            .len();
        if expected_len == 0 {
            return Err("backup executable is 0 bytes".into());
        }

        let staged_restore = (|| -> Result<(), String> {
            let stage_file = install_root.join(format!(".pinpaste-restore-{}.exe", random_hex()?));
            copy_file_retry(backup_exe, &stage_file, 10)?;
            if let Err(err) = move_file_replace_retry(&stage_file, target, 40) {
                let _ = fs::remove_file(&stage_file);
                return Err(err);
            }
            Ok(())
        })();

        if staged_restore.is_err() {
            copy_file_retry(backup_exe, target, 40)?;
        }

        let restored_meta = fs::symlink_metadata(target)
            .map_err(|e| format!("cannot stat restored target: {e}"))?;
        if restored_meta.file_type().is_symlink()
            || !restored_meta.is_file()
            || restored_meta.len() != expected_len
        {
            return Err("restored executable verification failed".into());
        }
        Ok(())
    }

    enum ReadyProbe {
        Pending,
        Matched,
        Invalid(String),
    }

    fn inspect_ready_file(
        ready_path: &Path,
        expected_version: &str,
        allow_prefix_settle: bool,
    ) -> ReadyProbe {
        let meta = match fs::symlink_metadata(ready_path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ReadyProbe::Pending,
            Err(_) => return ReadyProbe::Pending,
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return ReadyProbe::Invalid("READY path is not a regular file".into());
        }

        let mut buf = Vec::with_capacity(64);
        match File::open(ready_path).and_then(|f| f.take(129).read_to_end(&mut buf)) {
            Ok(_) => {}
            Err(e) => {
                // Transient sharing violation while the child finishes write_all + close.
                if matches!(e.raw_os_error(), Some(5 | 32)) {
                    return ReadyProbe::Pending;
                }
                return ReadyProbe::Invalid(format!("cannot read READY file: {e}"));
            }
        }

        if buf.is_empty() {
            return if allow_prefix_settle {
                ReadyProbe::Pending
            } else {
                ReadyProbe::Invalid("READY file is empty".into())
            };
        }
        if buf.len() > 128 {
            return ReadyProbe::Invalid("READY file exceeds maximum length".into());
        }
        if common::ack_matches_version(&buf, expected_version) {
            return ReadyProbe::Matched;
        }
        if allow_prefix_settle
            && let Ok(partial) = std::str::from_utf8(&buf)
            && expected_version.starts_with(partial)
        {
            return ReadyProbe::Pending;
        }
        ReadyProbe::Invalid("READY file version does not match expected update version".into())
    }

    fn wait_for_health_ack(
        child: &mut Child,
        ready_path: &Path,
        expected_version: &str,
        timeout: Duration,
    ) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        let mut saw_partial = false;

        loop {
            let allow_settle = !saw_partial && Instant::now() < deadline;
            match inspect_ready_file(ready_path, expected_version, allow_settle) {
                ReadyProbe::Matched => match child.try_wait() {
                    Ok(Some(status)) if !status.success() => {
                        return Err(format!(
                            "updated process exited with error ({status}) after writing READY"
                        ));
                    }
                    Ok(_) => return Ok(()),
                    Err(e) => return Err(format!("failed checking updated process state: {e}")),
                },
                ReadyProbe::Invalid(reason) => return Err(reason),
                ReadyProbe::Pending => {
                    if fs::symlink_metadata(ready_path).is_ok() {
                        saw_partial = true;
                    }
                }
            }

            match child.try_wait() {
                Ok(Some(status)) => {
                    thread::sleep(Duration::from_millis(25));
                    if status.success()
                        && matches!(
                            inspect_ready_file(ready_path, expected_version, false),
                            ReadyProbe::Matched
                        )
                    {
                        return Ok(());
                    }
                    return Err(format!(
                        "updated process exited ({status}) without acknowledging readiness"
                    ));
                }
                Ok(None) => {}
                Err(e) => return Err(format!("failed polling updated process: {e}")),
            }

            if Instant::now() >= deadline {
                return Err("timed out waiting for updated process readiness ACK".into());
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn cleanup_work(dir: &Path) -> std::io::Result<()> {
        if !is_reparse_point(dir).unwrap_or(true) {
            for file in ["next.exe", "backup.exe"] {
                let _ = fs::remove_file(dir.join(file));
            }
        }
        fs::remove_dir(dir)
    }

    fn cleanup_stage(stage_dir: Option<&Path>) {
        if let Some(dir) = stage_dir
            && dir.is_dir()
            && !is_reparse_point(dir).unwrap_or(true)
        {
            // A caller-supplied path must never authorize recursive deletion.
            if !dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("pinpaste-update-"))
            {
                return;
            }
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    if name.to_str().is_some_and(|s| {
                        s.starts_with("PinPaste-")
                            && (s.ends_with("-setup.exe") || s.ends_with("-portable.zip"))
                    }) {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
            let _ = fs::remove_dir(dir);
        }
    }
}
