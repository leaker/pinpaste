use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};

#[derive(Default, Clone)]
pub struct Transfer {
    cancelled: Arc<AtomicBool>,
    percent: Arc<AtomicU64>,
}
impl Transfer {
    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed)
    }
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
    pub fn percent(&self) -> u64 {
        self.percent.load(Relaxed)
    }
    pub(super) fn check(&self) -> Result<()> {
        ensure!(!self.cancelled(), "cancelled");
        Ok(())
    }
}

struct Progress<'a, R> {
    input: R,
    total: u64,
    done: u64,
    transfer: &'a Transfer,
}
impl<R: Read> Read for Progress<'_, R> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        if self.transfer.cancelled() {
            return Err(std::io::Error::other("cancelled"));
        }
        let n = self.input.read(b)?;
        self.done += n as u64;
        self.transfer
            .percent
            .store((self.done * 100 / self.total).min(99), Relaxed);
        Ok(n)
    }
}

pub struct Prepared {
    update: Update,
    dir: tempfile::TempDir,
    file: PathBuf,
}
impl Prepared {
    pub fn apply(self) -> Result<()> {
        let channel = Channel::detect();
        ensure!(
            channel.filename(&self.update.version, std::env::consts::ARCH)? == self.update.name,
            "channel changed"
        );
        // Staging may last hours while the user works. Recheck before handing off.
        ensure!(!self.file.is_symlink(), "invalid staged file");
        if channel != Channel::Mac || !self.file.is_dir() {
            ensure!(
                self.file.is_file()
                    && self.file.metadata()?.len() == self.update.size
                    && digest(&self.file)? == self.update.digest,
                "staged update changed"
            );
        }
        install::apply(channel, &self.update, self.dir, &self.file)
    }
}

#[derive(Deserialize)]
struct Index {
    #[serde(default)]
    deltas: Vec<Patch>,
}
#[derive(Deserialize)]
struct Patch {
    target: String,
    filename: String,
    base_sha256: String,
    sha256: String,
    size_bytes: u64,
}
fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    let mut input = std::fs::File::open(path)?.take(MAX_SIZE + 1);
    let mut buf = [0u8; 32768];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    ensure!(input.limit() > 0, "oversized archive");
    Ok(hex::encode(hash.finalize()))
}

fn download(base: &str, u: &Update, transfer: &Transfer, dir: &Path) -> Result<PathBuf> {
    transfer.check()?;
    let mut response = agent(300).get(format!("{base}{}", u.name)).call()?;
    ensure!(response.status() == 200, "unexpected download response");
    let reader = Progress {
        input: response.body_mut().as_reader(),
        total: u.size,
        done: 0,
        transfer,
    };
    store(u, reader, dir)
}

fn from_patch(
    fetch: impl FnOnce(&Update, &Path) -> Result<PathBuf>,
    u: &Update,
    transfer: &Transfer,
    dir: &Path,
    cache: &Path,
    index: &Index,
) -> Result<PathBuf> {
    let current = env!("CARGO_PKG_VERSION");
    let name = format!("{}.from-{current}.delta", u.name);
    let patch = index
        .deltas
        .iter()
        .find(|d| {
            d.target == u.name && d.filename == name && d.size_bytes > 0 && d.size_bytes < u.size
        })
        .context("no smaller delta")?;
    ensure!(digest(cache)? == patch.base_sha256, "wrong base");
    let delta = Update {
        name,
        size: patch.size_bytes,
        digest: patch.sha256.clone(),
        ..u.clone()
    };
    // The Linux helper only removes its own files. Drop all patch intermediates
    // here, including partial output if the delta fails and a full download wins.
    let scratch = tempfile::tempdir_in(dir)?;
    let patch_path = fetch(&delta, scratch.path())?;
    transfer.check()?;
    let output = scratch.path().join("reconstructed");
    super::delta::apply(cache, &patch_path, &output, u.size)?;
    ensure!(
        output.metadata()?.len() == u.size && digest(&output)? == u.digest,
        "invalid reconstructed file"
    );
    mark_download(&output)?;
    let path = dir.join(&u.name);
    std::fs::rename(&output, &path)?;
    Ok(path)
}

pub fn prepare(
    update: &Update,
    transfer: &Transfer,
    cache_root: &Path,
    installer: Option<std::fs::File>,
) -> Result<Prepared> {
    let channel = Channel::detect();
    ensure!(
        channel.filename(&update.version, std::env::consts::ARCH)? == update.name,
        "channel changed"
    );
    let base = format!(
        "https://github.com/leaker/pinpaste/releases/download/v{}/",
        update.version
    );
    let fetch = |name: &str, limit: u64| -> Result<Vec<u8>> {
        transfer.check()?;
        let mut response = agent(30).get(format!("{base}{name}")).call()?;
        ensure!(response.status() == 200, "metadata unavailable");
        Ok(response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()?)
    };
    let manifest = fetch("build-manifest.json", 1024 * 1024)?;
    verify_manifest(
        update,
        &manifest,
        &fetch("build-manifest.json.sig", 65)?,
        &hex::decode(include_str!("../update-public.hex").trim())?,
    )?;
    let mut builder = tempfile::Builder::new();
    builder.prefix("pinpaste-update-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir()?;
    if let Some(installer) = installer {
        ensure!(channel == Channel::WindowsInstaller, "unexpected installer");
        let file = store(update, installer, dir.path())?;
        transfer.check()?;
        transfer.percent.store(100, Relaxed);
        return Ok(Prepared {
            update: update.clone(),
            dir,
            file,
        });
    }
    #[cfg(target_os = "linux")]
    if matches!(channel, Channel::AppImage | Channel::Debian) {
        match linux_fetch::fetch(channel, update, transfer, dir.path()) {
            Ok(file) => {
                transfer.check()?;
                transfer.percent.store(100, Relaxed);
                return Ok(Prepared {
                    update: update.clone(),
                    dir,
                    file,
                });
            }
            Err(error) => {
                transfer.check()?;
                tracing::debug!(%error, "native download unavailable, using signed release");
            }
        }
    }
    let cache = cache_root.join("updates");
    let index: Index = serde_json::from_slice(&manifest)?;
    #[cfg(target_os = "macos")]
    if let Ok(file) = install::sparkle_delta(update, &manifest, dir.path(), |u| {
        download(&base, u, transfer, dir.path())
    }) {
        transfer.check()?;
        transfer.percent.store(100, Relaxed);
        return Ok(Prepared {
            update: update.clone(),
            dir,
            file,
        });
    }
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let old = cache.join(channel.filename(&current, std::env::consts::ARCH)?);
    let file = from_patch(
        |u, path| download(&base, u, transfer, path),
        update,
        transfer,
        dir.path(),
        &old,
        &index,
    )
    .or_else(|_| download(&base, update, transfer, dir.path()))?;
    transfer.check()?;
    // Never trust a cached archive until the next signed delta validates its digest.
    if channel != Channel::Mac && std::fs::create_dir_all(&cache).is_ok() {
        let save = || -> Result<()> {
            let mut temp = tempfile::NamedTempFile::new_in(&cache)?;
            std::io::copy(&mut std::fs::File::open(&file)?, &mut temp)?;
            temp.persist(cache.join(&update.name))?;
            // Retain only this channel's base for the next release.
            for entry in std::fs::read_dir(&cache)?.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if name == update.filename() {
                    continue;
                }
                if name
                    .split(['-', '_'])
                    .filter_map(|part| Version::parse(part).ok())
                    .any(|version| {
                        channel
                            .filename(&version, std::env::consts::ARCH)
                            .is_ok_and(|expected| expected == name)
                    })
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
            Ok(())
        };
        if let Err(error) = save() {
            tracing::debug!(%error,"delta cache unavailable")
        }
    }
    transfer.check()?;
    transfer.percent.store(100, Relaxed);
    Ok(Prepared {
        update: update.clone(),
        dir,
        file,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_broken_patch_leaves_only_the_verified_full_download() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = tempfile::NamedTempFile::new()?;
        let payload = b"full package";
        let u = Update {
            notes: String::new(),
            name: "full.zip".to_string(),
            version: Version::new(2, 0, 0),
            size: payload.len() as u64,
            digest: hex::encode(Sha256::digest(payload)),
        };
        let index = Index {
            deltas: vec![Patch {
                target: u.name.clone(),
                filename: format!("{}.from-{}.delta", u.name, env!("CARGO_PKG_VERSION")),
                base_sha256: digest(base.path())?,
                sha256: hex::encode(Sha256::digest(b"bad")),
                size_bytes: 3,
            }],
        };
        let mut attempted = false;
        let result = from_patch(
            |d, path| {
                attempted = true;
                store(d, b"bad".as_slice(), path)
            },
            &u,
            &Transfer::default(),
            dir.path(),
            base.path(),
            &index,
        );
        assert!(attempted && result.is_err());
        let full = result.or_else(|_| store(&u, payload.as_slice(), dir.path()))?;
        assert_eq!(std::fs::read(full)?, payload);
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn cancellation_interrupts_reads_and_progress_waits_for_verification() {
        let t = Transfer::default();
        let mut r = Progress {
            input: &b"abcdef"[..],
            transfer: &t,
            total: 6,
            done: 0,
        };
        let mut b = [0; 3];
        r.read_exact(&mut b).unwrap();
        assert_eq!(t.percent(), 50);
        t.cancel();
        assert!(r.read(&mut b).is_err());
    }
}
