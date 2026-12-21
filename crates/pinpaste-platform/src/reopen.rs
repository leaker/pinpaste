//! A second launch requests Preferences even if the system tray is unavailable.
//! Endpoints carry no payload and never depend on the length of the cache path.
use std::{io, time::Duration};

use crate::SystemEvent;
use pinpaste_core::config::AppPaths;
use sha2::{Digest, Sha256};

fn name(paths: &AppPaths) -> String {
    let id = Sha256::digest(paths.cache_dir.as_os_str().as_encoded_bytes());
    format!("pinpaste-reopen-{}", hex::encode(&id[..16]))
}

pub fn request(paths: &AppPaths) -> io::Result<()> {
    let endpoint = name(paths);
    // The first process takes its single-instance lock before GPUI starts.
    // Only a second launch retries, and only until the receiver is ready.
    for delay in [20, 40, 80, 160, 320, 640] {
        match native::signal(&endpoint) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                std::thread::sleep(Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    native::signal(&endpoint)
}

#[cfg(target_os = "macos")]
pub fn cleanup(paths: &AppPaths) {
    let _ = std::fs::remove_file(std::env::temp_dir().join(name(paths)));
}

pub fn listen(paths: &AppPaths, events: async_channel::Sender<SystemEvent>) -> io::Result<()> {
    let wait = native::bind(&name(paths))?;
    std::thread::Builder::new()
        .name("pinpaste-reopen".into())
        .spawn(move || {
            loop {
                match wait() {
                    Ok(()) => {
                        if events.try_send(SystemEvent::Reopen).is_err() {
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

#[cfg(unix)]
mod native {
    use std::io;
    use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};

    #[cfg(target_os = "linux")]
    fn address(name: &str) -> io::Result<SocketAddr> {
        use std::os::linux::net::SocketAddrExt;
        SocketAddr::from_abstract_name(name)
    }

    #[cfg(target_os = "macos")]
    fn address(name: &str) -> io::Result<SocketAddr> {
        SocketAddr::from_pathname(std::env::temp_dir().join(name))
    }

    #[cfg(target_os = "macos")]
    fn same_user(stream: &UnixStream) -> bool {
        use std::os::fd::AsRawFd;
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: the accepted socket and both output pointers live through the call.
        unsafe {
            libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) == 0 && uid == libc::geteuid()
        }
    }

    #[cfg(target_os = "linux")]
    fn same_user(stream: &UnixStream) -> bool {
        use std::os::fd::AsRawFd;
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let mut len = size;
        // SAFETY: stream owns the descriptor and both output buffers are valid
        // for the duration of getsockopt. geteuid has no preconditions.
        unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                std::ptr::from_mut(&mut cred).cast(),
                &mut len,
            ) == 0
                && len == size
                && cred.uid == libc::geteuid()
        }
    }

    pub fn signal(name: &str) -> io::Result<()> {
        UnixStream::connect_addr(&address(name)?).map(drop)
    }

    pub fn bind(name: &str) -> io::Result<impl Fn() -> io::Result<()> + Send + 'static> {
        #[cfg(target_os = "macos")]
        {
            // The single-instance lock is already held. Clean up a crashed receiver.
            let path = std::env::temp_dir().join(name);
            if let Err(err) = std::fs::remove_file(path)
                && err.kind() != io::ErrorKind::NotFound
            {
                return Err(err);
            }
        }
        let listener = UnixListener::bind_addr(&address(name)?)?;
        Ok(move || {
            loop {
                let (stream, _) = listener.accept()?;
                // Linux abstract sockets have no filesystem permission checks.
                if !same_user(&stream) {
                    continue;
                }
                return Ok(());
            }
        })
    }
}

#[cfg(windows)]
mod native {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::{
        CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
    };

    fn event(name: &str, create: bool) -> io::Result<OwnedHandle> {
        let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
        // SAFETY: the name is NUL terminated. Use a session-local auto-reset
        // event so bursts coalesce, with no inherited handle or initial signal.
        let raw = unsafe {
            if create {
                CreateEventW(std::ptr::null(), 0, 0, wide.as_ptr())
            } else {
                OpenEventW(EVENT_MODIFY_STATE, 0, wide.as_ptr())
            }
        };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: both APIs transfer ownership of the valid handle to us.
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    pub fn signal(name: &str) -> io::Result<()> {
        let handle = event(name, false)?;
        // SAFETY: handle has EVENT_MODIFY_STATE and remains live during the call.
        if unsafe { SetEvent(handle.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn bind(name: &str) -> io::Result<impl Fn() -> io::Result<()> + Send + 'static> {
        let handle = event(name, true)?;
        Ok(move || {
            // SAFETY: the closure owns the event throughout the blocking wait.
            if unsafe { WaitForSingleObject(handle.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_launch_during_startup_with_long_cache_path() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = AppPaths::resolve().unwrap();
        paths.cache_dir = dir.path().join("x".repeat(120));
        let (tx, rx) = async_channel::unbounded();
        std::thread::scope(|scope| {
            let other = scope.spawn(|| request(&paths));
            std::thread::sleep(Duration::from_millis(60));
            listen(&paths, tx).unwrap();
            other.join().unwrap().unwrap();
        });
        for attempt in 0..2 {
            if attempt > 0 {
                request(&paths).unwrap();
            }
            for _ in 0..100 {
                if !rx.is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(matches!(rx.try_recv(), Ok(SystemEvent::Reopen)));
        }
        drop(rx);
        request(&paths).unwrap();
        #[cfg(target_os = "macos")]
        cleanup(&paths);
    }
}
