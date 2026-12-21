//! A second launch requests Preferences even if the system tray is unavailable.
//! Local connections carry no payload and cannot invoke arbitrary actions.
use std::io;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

use crate::{SystemEvent, tray::TrayAction};
use pinpaste_core::config::AppPaths;

const SOCKET: &str = "reopen.sock";

pub fn request(paths: &AppPaths) -> io::Result<()> {
    UnixStream::connect(paths.cache_dir.join(SOCKET)).map(drop)
}

pub fn listen(paths: &AppPaths, events: async_channel::Sender<SystemEvent>) -> io::Result<()> {
    std::fs::create_dir_all(&paths.cache_dir)?;
    let path = paths.cache_dir.join(SOCKET);
    // Only the single-instance lock owner binds. Remove the previous run's endpoint.
    if let Err(err) = std::fs::remove_file(&path)
        && err.kind() != io::ErrorKind::NotFound
    {
        return Err(err);
    }
    let listener = UnixListener::bind(path)?;
    std::thread::Builder::new()
        .name("pinpaste-reopen".into())
        .spawn(move || {
            loop {
                match listener.accept() {
                    Ok(_) => {
                        if events
                            .try_send(SystemEvent::Tray(TrayAction::OpenSettings))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => {
                        tracing::warn!(%err, "settings listener stopped");
                        break;
                    }
                }
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_launch_delivers_settings_request() {
        let mut paths = AppPaths::resolve().unwrap();
        paths.cache_dir = std::env::temp_dir().join(format!("pp-{}", std::process::id()));
        let (tx, rx) = async_channel::unbounded();
        listen(&paths, tx).unwrap();
        request(&paths).unwrap();
        for _ in 0..100 {
            if !rx.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(
            rx.try_recv(),
            Ok(SystemEvent::Tray(TrayAction::OpenSettings))
        ));
        drop(rx);
        request(&paths).unwrap();
        let _ = std::fs::remove_file(paths.cache_dir.join(SOCKET));
        let _ = std::fs::remove_dir(paths.cache_dir);
    }
}
