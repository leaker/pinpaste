//! Optional native downloaders. Neither tool receives the live installation as
//! an output path. The signed manifest remains authoritative for both channels.
use super::*;
use std::{
    fs,
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    time::Instant,
};

pub(super) fn fetch(
    channel: Channel,
    update: &Update,
    transfer: &Transfer,
    dir: &Path,
) -> Result<PathBuf> {
    let work = tempfile::tempdir_in(dir)?;
    let (mut cmd, candidate) = match channel {
        Channel::AppImage => {
            let bin = std::env::current_exe()?;
            let tool = bin
                .parent()
                .and_then(Path::parent)
                .context("invalid AppDir")?
                .join("lib/pinpaste/update/usr/bin/appimageupdatetool");
            ensure!(tool.is_file(), "AppImageUpdate unavailable");
            let live = PathBuf::from(std::env::var_os("APPIMAGE").context("missing AppImage")?);
            ensure!(
                live.is_absolute() && live.is_file() && !live.is_symlink(),
                "invalid AppImage"
            );
            let copy = work.path().join("seed.AppImage");
            fs::copy(live, &copy)?;
            let mut cmd = Command::new(tool);
            cmd.arg("--overwrite")
                .arg(&copy)
                .env_remove("APPIMAGE")
                .env_remove("APPDIR")
                .env_remove("LD_LIBRARY_PATH");
            (cmd, copy)
        }
        Channel::Debian => {
            let mut cmd = Command::new("/usr/bin/apt-get");
            cmd.args([
                "-o",
                "Acquire::Retries=1",
                "-o",
                "Acquire::https::Timeout=30",
                "download",
            ])
            .arg(format!("pinpaste={}", update.version));
            (cmd, work.path().join(&update.name))
        }
        _ => anyhow::bail!("no native downloader"),
    };
    transfer.check()?;
    let mut child = cmd
        .current_dir(work.path())
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "native fetch failed: {status}");
            break;
        }
        if transfer.cancelled() || start.elapsed() > Duration::from_secs(180) {
            // SAFETY: the unreaped child leads its own process group, including APT workers.
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
            anyhow::bail!("native fetch cancelled or timed out");
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    transfer.check()?;
    ensure!(
        candidate.symlink_metadata()?.is_file(),
        "invalid downloaded file"
    );
    store(update, fs::File::open(candidate)?, dir)
}
