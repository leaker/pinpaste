#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use single_instance::SingleInstance;
use tracing_subscriber::EnvFilter;

fn main() {
    init_logging();

    let lock_id = single_instance_key();
    let instance = match SingleInstance::new(&lock_id) {
        Ok(guard) => guard,
        Err(err) => {
            tracing::error!(%err, lock_id = %lock_id, "failed to create single-instance lock");
            return;
        }
    };
    if !instance.is_single() {
        #[cfg(not(all(target_os = "macos", feature = "mas")))]
        if let Ok(paths) = pinpaste_core::config::AppPaths::resolve()
            && let Err(err) = pinpaste_platform::reopen::request(&paths)
        {
            tracing::warn!(%err, "cannot reopen settings in the running instance");
        }
        tracing::info!("another PinPaste instance is already running; exiting");
        return;
    }

    pinpaste_ui::run_app();
}

fn single_instance_key() -> String {
    let raw_user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "default".to_string());
    let user_slug: String = raw_user
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();

    #[cfg(target_os = "macos")]
    {
        // On macOS, `single-instance` opens a literal file path for `flock`.
        // Scope per-user in the system temp dir so `.app` launches (cwd `/`) succeed,
        // never pollute the working directory, and never collide across OS user accounts.
        std::env::temp_dir()
            .join(format!("dev.pinpaste.single-instance.{user_slug}.lock"))
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(not(target_os = "macos"))]
    {
        format!("dev.pinpaste.single-instance.{user_slug}")
    }
}

fn init_logging() {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,pinpaste=debug"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}
