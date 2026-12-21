//! Windows update preparation, Authenticode publisher consistency check, and standalone Rust
//! helper handoff.

#[allow(dead_code)]
#[path = "windows_common.rs"]
mod common;

use crate::updates::{Channel, Update};
use anyhow::{Context, Result, bail, ensure};
use common::{
    CREATE_NO_WINDOW, ENV_FAILED_VERSION, ENV_UPDATE_FAILED, ENV_UPDATE_READY, ENV_UPDATE_VERSION,
    HELPER_DIR_PREFIX, WORK_DIR_PREFIX,
    win32::{
        create_private_dir_in, create_private_temp_dir, current_pid_and_ctime, is_reparse_point,
        normalize_windows_path, sweep_stale_helper_dirs, system_root_dir,
        verify_publisher_consistency,
    },
};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};
use tempfile::TempDir;

const HELPER_EXE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pinpaste-update-helper.exe"));

struct PreflightCleanup {
    paths: Vec<PathBuf>,
    armed: bool,
}

impl PreflightCleanup {
    fn new() -> Self {
        Self {
            paths: Vec::new(),
            armed: true,
        }
    }

    fn track(&mut self, path: PathBuf) {
        self.paths.push(path);
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PreflightCleanup {
    fn drop(&mut self) {
        if self.armed {
            for path in self.paths.iter().rev() {
                let _ = fs::remove_dir_all(path);
            }
        }
    }
}

pub(crate) fn apply(channel: Channel, update: &Update, dir: TempDir, file: &Path) -> Result<()> {
    let mode = match channel {
        Channel::WindowsInstaller => "setup",
        Channel::WindowsPortable => "portable",
        _ => bail!("unsupported Windows update channel"),
    };

    let version = update.version().to_string();
    ensure!(
        !version.is_empty()
            && !version.starts_with('v')
            && !version.bytes().any(|b| b.is_ascii_whitespace() || b == 0),
        "invalid update version string"
    );

    let exe = normalize_windows_path(&std::env::current_exe()?).map_err(anyhow::Error::msg)?;
    ensure!(
        exe.is_file() && !is_reparse_point(&exe).map_err(anyhow::Error::msg)?,
        "running executable is missing or a reparse point"
    );
    let install_root = exe
        .parent()
        .context("running executable has no parent directory")?;
    ensure!(
        install_root.is_dir() && !is_reparse_point(install_root).map_err(anyhow::Error::msg)?,
        "installation directory is missing or a reparse point"
    );

    match channel {
        Channel::WindowsInstaller => {
            ensure!(
                install_root.join(".pinpaste-installed").is_dir(),
                "missing installer marker directory"
            );
            ensure!(
                exe.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case("pinpaste.exe")),
                "installed channel requires pinpaste.exe target name"
            );
        }
        Channel::WindowsPortable => {
            ensure!(
                !install_root.join("AppxManifest.xml").exists(),
                "externally managed store package"
            );
        }
        _ => unreachable!(),
    }

    let package_file = normalize_windows_path(file).map_err(anyhow::Error::msg)?;
    ensure!(
        package_file.is_file() && !is_reparse_point(&package_file).map_err(anyhow::Error::msg)?,
        "downloaded update package is missing or a reparse point"
    );

    sweep_stale_helper_dirs();

    let mut cleanup = PreflightCleanup::new();

    let portable_staged = if channel == Channel::WindowsPortable {
        let exe_bytes = common::extract_portable_exe(&package_file, common::expected_pe_machine())
            .map_err(anyhow::Error::msg)?;
        let work_dir =
            create_private_dir_in(install_root, WORK_DIR_PREFIX).map_err(anyhow::Error::msg)?;
        cleanup.track(work_dir.clone());
        let candidate = work_dir.join("next.exe");
        common::write_new_file_synced(&candidate, &exe_bytes).map_err(anyhow::Error::msg)?;
        verify_publisher_consistency(&exe, &candidate).map_err(anyhow::Error::msg)?;
        Some((work_dir, candidate))
    } else {
        common::win32::verify_publisher(&exe, &package_file, true).map_err(anyhow::Error::msg)?;
        None
    };

    let helper_dir = create_private_temp_dir(HELPER_DIR_PREFIX).map_err(anyhow::Error::msg)?;
    cleanup.track(helper_dir.clone());
    let helper_exe = helper_dir.join("pinpaste-update-helper.exe");
    common::write_new_file_synced(&helper_exe, HELPER_EXE).map_err(anyhow::Error::msg)?;
    let init_ack = helper_dir.join("init.ack");

    let (pid, ctime) = current_pid_and_ctime().map_err(anyhow::Error::msg)?;
    let sys_root = system_root_dir().map_err(anyhow::Error::msg)?;
    let stage_path = normalize_windows_path(dir.path()).map_err(anyhow::Error::msg)?;

    let mut cmd = Command::new(&helper_exe);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .current_dir(&sys_root)
        .env_remove(ENV_UPDATE_READY)
        .env_remove(ENV_UPDATE_VERSION)
        .env_remove(ENV_UPDATE_FAILED)
        .env_remove(ENV_FAILED_VERSION)
        .arg("--mode")
        .arg(mode)
        .arg("--pid")
        .arg(pid.to_string())
        .arg("--ctime")
        .arg(ctime.to_string())
        .arg("--target")
        .arg(&exe)
        .arg("--version")
        .arg(&version)
        .arg("--stage-dir")
        .arg(&stage_path)
        .arg("--init-ack")
        .arg(&init_ack);

    if let Some((ref work_dir, ref candidate)) = portable_staged {
        cmd.arg("--work-dir")
            .arg(work_dir)
            .arg("--candidate")
            .arg(candidate);
    } else {
        cmd.arg("--package").arg(&package_file);
    }

    let mut child = cmd.spawn().context("failed to launch update helper")?;

    for _ in 0..300 {
        if fs::read(&init_ack).is_ok_and(|bytes| bytes == b"ok") {
            let _ = fs::remove_file(&init_ack);
            cleanup.disarm();
            let _ = dir.keep();
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            bail!("update helper exited during initialization ({status})");
        }
        thread::sleep(Duration::from_millis(100));
    }

    let _ = child.kill();
    let _ = child.wait();
    bail!("update helper timed out during initialization")
}
