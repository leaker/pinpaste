//! Direct distribution only. Network and file work runs on a background thread.
use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

mod delta;
mod install;
#[cfg(target_os = "linux")]
mod linux_fetch;
mod transfer;
#[cfg(target_os = "windows")]
pub mod winsparkle;
pub use transfer::{Prepared, Transfer, prepare};

const LATEST: &str = "https://api.github.com/repos/leaker/pinpaste/releases/latest";
const MAX_SIZE: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Store,
    WindowsInstaller,
    WindowsPortable,
    Mac,
    Debian,
    LinuxArchive,
    AppImage,
    Unsupported,
}

impl Channel {
    pub fn detect() -> Self {
        static CHANNEL: std::sync::OnceLock<Channel> = std::sync::OnceLock::new();
        *CHANNEL.get_or_init(Self::detect_once)
    }
    fn detect_once() -> Self {
        // A Store build must remain Store-managed even when launched from a test
        // harness without a sandbox, receipt or Resources directory.
        if cfg!(all(target_os = "macos", feature = "mas")) {
            return Self::Store;
        }
        let Ok(exe) = std::env::current_exe() else {
            return Self::Unsupported;
        };
        let Some(dir) = exe.parent() else {
            return Self::Unsupported;
        };
        match std::env::consts::OS {
            "macos"
                if dir.join("../Resources/store-managed").exists()
                    || dir.join("../_MASReceipt/receipt").exists()
                    || std::env::var_os("APP_SANDBOX_CONTAINER_ID").is_some() =>
            {
                Self::Store
            }
            "windows" if dir.join("AppxManifest.xml").exists() => Self::Store,
            _ if !matches!(std::env::consts::ARCH, "x86_64" | "aarch64") => Self::Unsupported,
            "windows" if dir.join(".pinpaste-installed").is_dir() => Self::WindowsInstaller,
            "windows" => Self::WindowsPortable,
            "macos" => Self::Mac,
            "linux"
                if exe == Path::new("/usr/bin/pinpaste")
                    && Path::new("/var/lib/dpkg/info/pinpaste.list").exists() =>
            {
                Self::Debian
            }
            "linux"
                if std::env::var_os("APPIMAGE").is_some()
                    && std::env::var_os("APPDIR").is_some() =>
            {
                Self::AppImage
            }
            "linux" => Self::LinuxArchive,
            _ => Self::Unsupported,
        }
    }

    pub fn direct(self) -> bool {
        !matches!(self, Self::Store | Self::Unsupported)
    }

    /// Only user-owned layouts that can be exchanged without prompting.
    pub fn supports_background_install(self) -> bool {
        matches!(
            self,
            Self::WindowsPortable | Self::LinuxArchive | Self::AppImage | Self::Mac
        )
    }

    pub fn can_auto_install(self) -> bool {
        if !self.supports_background_install() || cfg!(debug_assertions) {
            return false;
        }
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let target = match self {
            Self::Mac => {
                let Some(app) = exe.ancestors().nth(3) else {
                    return false;
                };
                if !app.ends_with("PinPaste.app")
                    || !(app.starts_with("/Applications")
                        || directories::BaseDirs::new()
                            .is_some_and(|d| app.starts_with(d.home_dir().join("Applications"))))
                {
                    return false;
                }
                app.to_owned()
            }
            Self::AppImage => match std::env::var_os("APPIMAGE") {
                Some(path) => PathBuf::from(path),
                None => return false,
            },
            Self::LinuxArchive => {
                let Some(prefix) = exe.parent().and_then(Path::parent) else {
                    return false;
                };
                if !prefix.join("lib/pinpaste/pinpaste-update-helper").is_file() {
                    return false;
                }
                exe
            }
            _ => exe,
        };
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            // Match the replacement helper's ownership and file-type requirements.
            // SAFETY: geteuid takes no arguments.
            let uid = unsafe { libc::geteuid() };
            if !target
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.uid() == uid)
            {
                return false;
            }
        }
        target.is_absolute()
            && !target.is_symlink()
            && !target.components().any(|p| p.as_os_str() == "target")
            && target
                .parent()
                .is_some_and(|dir| tempfile::tempdir_in(dir).is_ok())
    }

    fn filename(self, version: &Version, arch: &str) -> Result<String> {
        let cpu = match arch {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            _ => anyhow::bail!("unsupported CPU"),
        };
        Ok(match self {
            Self::Mac => format!("PinPaste-{version}-macos-{cpu}.app.zip"),
            Self::WindowsInstaller => format!("PinPaste-{version}-windows-{cpu}-setup.exe"),
            Self::WindowsPortable => format!("PinPaste-{version}-windows-{cpu}-portable.zip"),
            Self::AppImage => format!("PinPaste-{version}-linux-{cpu}.AppImage"),
            Self::LinuxArchive => format!("pinpaste-{version}-linux-{cpu}.tar.gz"),
            Self::Debian => format!(
                "pinpaste_{version}_{}.deb",
                if cpu == "x64" { "amd64" } else { cpu }
            ),
            _ => anyhow::bail!("externally managed"),
        })
    }
}

#[derive(Deserialize)]
struct Release {
    #[serde(default)]
    body: Option<String>,
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Update {
    pub notes: String,
    version: Version,
    name: String,
    size: u64,
    digest: String,
}
impl Update {
    pub fn version(&self) -> &Version {
        &self.version
    }
    pub fn filename(&self) -> &str {
        &self.name
    }
}

fn select(bytes: &[u8], current: &str, channel: Channel, arch: &str) -> Result<Option<Update>> {
    let release: Release = serde_json::from_slice(bytes)?;
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let version = Version::parse(
        release
            .tag_name
            .strip_prefix('v')
            .context("expected vX.Y.Z")?,
    )?;
    if !version.pre.is_empty() || !version.build.is_empty() || version <= Version::parse(current)? {
        return Ok(None);
    }
    let name = channel.filename(&version, arch)?;
    let asset = release
        .assets
        .into_iter()
        .find(|a| a.name == name)
        .context("missing platform package")?;
    ensure!((1..=MAX_SIZE).contains(&asset.size), "invalid package size");
    let digest = asset
        .digest
        .as_deref()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("missing SHA-256")?;
    ensure!(
        digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid SHA-256"
    );
    Ok(Some(Update {
        notes: release
            .body
            .unwrap_or_default()
            .trim()
            .chars()
            .take(12000)
            .collect(),
        version,
        name,
        size: asset.size,
        digest: digest.to_ascii_lowercase(),
    }))
}

fn agent(seconds: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .user_agent("PinPaste-Updater")
        .timeout_global(Some(Duration::from_secs(seconds)))
        .timeout_per_read(Some(Duration::from_secs(15)))
        .max_redirects(4)
        .build()
        .into()
}

pub fn check() -> Result<Option<Update>> {
    let channel = Channel::detect();
    ensure!(channel.direct(), "external updates disabled");
    let mut response = match agent(15).get(LATEST).call() {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(response.status() == 200, "unexpected response");
    let bytes = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()?;
    select(
        &bytes,
        env!("CARGO_PKG_VERSION"),
        channel,
        std::env::consts::ARCH,
    )
}

fn verify_manifest(update: &Update, bytes: &[u8], signature: &[u8], key: &[u8]) -> Result<()> {
    use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
    UnparsedPublicKey::new(&ED25519, key)
        .verify(bytes, signature)
        .map_err(|_| anyhow::anyhow!("invalid release signature"))?;
    #[derive(Deserialize)]
    struct Manifest {
        name: String,
        version: String,
        artifacts: Vec<File>,
    }
    #[derive(Deserialize)]
    struct File {
        filename: String,
        size_bytes: u64,
        sha256: String,
    }
    let manifest: Manifest = serde_json::from_slice(bytes)?;
    ensure!(
        manifest.name == "PinPaste"
            && manifest.version == update.version.to_string()
            && manifest.artifacts.iter().any(|a| a.filename == update.name
                && a.size_bytes == update.size
                && a.sha256 == update.digest),
        "package not authorized by publisher"
    );
    Ok(())
}

fn store(update: &Update, reader: impl Read, dir: &Path) -> Result<PathBuf> {
    let path = dir.join(&update.name);
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let mut digest = Sha256::new();
    let mut input = reader.take(update.size + 1);
    let mut buf = [0u8; 32 * 1024];
    let mut size = 0;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
        tmp.write_all(&buf[..n])?;
        size += n as u64;
    }
    ensure!(
        size == update.size && hex::encode(digest.finalize()) == update.digest,
        "package verification failed"
    );
    tmp.as_file().sync_all()?;
    mark_download(tmp.path())?;
    tmp.persist_noclobber(&path)?;
    Ok(path)
}

fn mark_download(_path: &Path) -> Result<()> {
    // Preserve the OS warning for files downloaded from the internet.
    #[cfg(target_os = "macos")]
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let status = std::process::Command::new("/usr/bin/xattr")
            .args([
                "-w",
                "com.apple.quarantine",
                &format!("0083;{now:x};PinPaste;"),
            ])
            .arg(_path)
            .status()?;
        ensure!(status.success(), "cannot mark downloaded file");
    }
    #[cfg(windows)]
    {
        let mut zone = _path.as_os_str().to_owned();
        zone.push(":Zone.Identifier");
        std::fs::write(zone, b"[ZoneTransfer]\r\nZoneId=3\r\n")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> serde_json::Value {
        serde_json::json!({"tag_name":tag,"draft":false,"prerelease":false,"assets":[{
        "name": "PinPaste-1.10.0-macos-arm64.app.zip", "size":3,
        "digest":format!("sha256:{}",hex::encode(Sha256::digest(b"abc")))}]})
    }

    #[test]
    fn signature_binds_product_version_and_file() {
        use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
        let pair = Ed25519KeyPair::generate().unwrap();
        let key = pair.public_key().as_ref();
        let mut u = select(
            release("v1.10.0").to_string().as_bytes(),
            "1.0.0",
            Channel::Mac,
            "aarch64",
        )
        .unwrap()
        .unwrap();
        let data = serde_json::json!({"name":"PinPaste","version":"1.10.0","artifacts":[{
            "filename":u.name,"size_bytes":u.size,"sha256":u.digest}]})
        .to_string();
        let sig = pair.sign(data.as_bytes());
        let verify = |u: &Update| verify_manifest(u, data.as_bytes(), sig.as_ref(), key);
        assert!(verify(&u).is_ok());
        assert!(verify_manifest(&u, b"changed", sig.as_ref(), key).is_err());
        assert!(verify_manifest(&u, data.as_bytes(), sig.as_ref(), &[0; 32]).is_err());
        u.version.patch += 1;
        assert!(verify(&u).is_err());
        u.version.patch -= 1;
        u.digest = "0".repeat(64);
        assert!(verify(&u).is_err());
    }

    #[cfg(all(target_os = "macos", feature = "mas"))]
    #[test]
    fn store_binary_blocks_direct_checks_without_bundle_markers() {
        assert_eq!(Channel::detect(), Channel::Store);
        assert!(!Channel::detect().can_auto_install());
        assert_eq!(
            check().unwrap_err().to_string(),
            "external updates disabled"
        );
    }

    #[test]
    fn channels_match_release_files() {
        let v = Version::parse("1.0.0").unwrap();
        for (channel, pattern) in [
            (
                Channel::WindowsInstaller,
                "PinPaste-1.0.0-windows-CPU-setup.exe",
            ),
            (
                Channel::WindowsPortable,
                "PinPaste-1.0.0-windows-CPU-portable.zip",
            ),
            (Channel::Mac, "PinPaste-1.0.0-macos-CPU.app.zip"),
            (Channel::AppImage, "PinPaste-1.0.0-linux-CPU.AppImage"),
            (Channel::LinuxArchive, "pinpaste-1.0.0-linux-CPU.tar.gz"),
            (Channel::Debian, "pinpaste_1.0.0_CPU.deb"),
        ] {
            for (arch, cpu) in [("x86_64", "x64"), ("aarch64", "arm64")] {
                let cpu = if channel == Channel::Debian && cpu == "x64" {
                    "amd64"
                } else {
                    cpu
                };
                assert_eq!(
                    channel.filename(&v, arch).unwrap(),
                    pattern.replace("CPU", cpu)
                );
            }
            assert!(channel.filename(&v, "x86").is_err());
        }
        assert!(!Channel::Store.direct());
        assert!(Channel::Store.filename(&v, "aarch64").is_err());
    }

    #[test]
    fn stable_only_and_fail_closed() {
        let parse = |json: serde_json::Value| {
            select(
                json.to_string().as_bytes(),
                "1.9.0",
                Channel::Mac,
                "aarch64",
            )
        };
        for tag in ["v1.8.0", "v1.9.0", "v1.10.0-beta.1", "v1.10.0+other"] {
            assert!(parse(release(tag)).unwrap().is_none());
        }
        assert!(parse(release("v1.10.0")).unwrap().is_some());
        for field in ["prerelease", "draft"] {
            let mut r = release("v1.10.0");
            r[field] = true.into();
            assert!(parse(r).unwrap().is_none());
        }
        for field in ["digest", "name", "size"] {
            let mut r = release("v1.10.0");
            r["assets"][0][field] = serde_json::Value::Null;
            assert!(parse(r).is_err());
        }
    }

    #[test]
    fn reject_corrupt_partial_oversized_and_existing_downloads() {
        let update = select(
            release("v1.10.0").to_string().as_bytes(),
            "1.0.0",
            Channel::Mac,
            "aarch64",
        )
        .unwrap()
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        for bytes in [b"ab".as_slice(), b"xyz", b"abcd"] {
            assert!(store(&update, bytes, dir.path()).is_err());
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
        let file = store(&update, b"abc".as_slice(), dir.path()).unwrap();
        std::fs::write(&file, b"user file").unwrap();
        assert!(store(&update, b"abc".as_slice(), dir.path()).is_err());
        assert_eq!(std::fs::read(file).unwrap(), b"user file");
    }

    #[test]
    #[ignore = "requires a local release directory with build-manifest.json"]
    fn verify_candidate_matrix() -> Result<()> {
        let root = PathBuf::from(std::env::var("PINPASTE_RELEASE_DIR")?);
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("build-manifest.json"))?)?;
        let assets: Vec<_> = manifest["artifacts"].as_array().unwrap().iter().map(|a| serde_json::json!({
            "name":a["filename"],"size":a["size_bytes"],"digest":format!("sha256:{}",a["sha256"].as_str().unwrap())
        })).collect();
        let release = serde_json::json!({"tag_name":format!("v{}",manifest["version"].as_str().unwrap()),"draft":false,"prerelease":false,"assets":assets}).to_string();
        let dir = tempfile::tempdir()?;
        for channel in [
            Channel::Mac,
            Channel::WindowsInstaller,
            Channel::WindowsPortable,
            Channel::Debian,
            Channel::LinuxArchive,
            Channel::AppImage,
        ] {
            for arch in ["aarch64", "x86_64"] {
                let update = select(release.as_bytes(), "0.0.0", channel, arch)?.unwrap();
                let path = store(
                    &update,
                    std::fs::File::open(root.join(update.filename()))?,
                    dir.path(),
                )?;
                assert_eq!(path.metadata()?.len(), update.size);
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "contacts the public GitHub Releases endpoint"]
    fn live_release_check() -> Result<()> {
        println!("{:?}", check()?);
        Ok(())
    }
}
