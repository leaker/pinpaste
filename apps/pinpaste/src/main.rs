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
        tracing::info!("another PinPaste instance is already running; exiting");
        return;
    }

    pinpaste_ui::run_app();
}

fn single_instance_key() -> String {
    #[cfg(target_os = "macos")]
    {
        // On macOS, `single-instance` opens a literal file path for `flock`.
        // Always place it in the system temp dir so `.app` launches (cwd `/`) succeed
        // and never pollute the current working directory.
        std::env::temp_dir()
            .join("dev.pinpaste.single-instance.lock")
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(not(target_os = "macos"))]
    {
        "dev.pinpaste.single-instance".to_string()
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
