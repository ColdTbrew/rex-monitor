//! Update only the local CLI. Remote probes are embedded in the executable.
use anyhow::{Context, Result, bail, ensure};
#[cfg(unix)]
use flate2::read::GzDecoder;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use tokio::sync::mpsc;

const DAY: Duration = Duration::from_secs(86400);
const API: &str = "https://api.github.com/repos/ColdTbrew/rex-monitor/releases/latest";
const DOWNLOAD: &str = "https://github.com/ColdTbrew/rex-monitor/releases/download";
const MAX_BINARY: u64 = 64 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
}

impl Release {
    fn newer(&self, current: &Version) -> Result<Option<Version>> {
        ensure!(!self.draft && !self.prerelease, "expected a stable release");
        let v = Version::parse(
            self.tag_name
                .strip_prefix('v')
                .context("invalid release tag")?,
        )?;
        ensure!(
            v.pre.is_empty() && v.build.is_empty(),
            "invalid stable version"
        );
        Ok(v.cmp_precedence(current).is_gt().then_some(v))
    }
}

fn target() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") if cfg!(target_env = "msvc") => Ok("x86_64-pc-windows-msvc"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("linux", "aarch64") if cfg!(target_env = "gnu") => Ok("aarch64-unknown-linux-gnu"),
        ("linux", "x86_64") if cfg!(target_env = "gnu") => Ok("x86_64-unknown-linux-gnu"),
        _ => bail!("no release binary for this target"),
    }
}

fn fetch(url: &str, limit: usize) -> Result<Vec<u8>> {
    #[cfg(unix)]
    let curl = PathBuf::from("curl");
    #[cfg(windows)]
    let curl = PathBuf::from(std::env::var_os("SystemRoot").context("missing SystemRoot")?)
        .join("System32")
        .join("curl.exe");
    let output = Command::new(curl)
        .args([
            "-q",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "5",
            "--max-time",
            "45",
            "--max-filesize",
        ])
        .arg(limit.to_string())
        .arg(url)
        .stdin(Stdio::null())
        .output()
        .context("curl is required to check for updates")?;
    ensure!(
        output.status.success(),
        "download failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    ensure!(output.stdout.len() <= limit, "download exceeds size limit");
    Ok(output.stdout)
}

fn latest() -> Result<Release> {
    Ok(serde_json::from_slice(&fetch(API, 1024 * 1024)?)?)
}

fn verify(data: &[u8], name: &str, digest: &str, checksum: &[u8]) -> Result<()> {
    let hash = format!("{:x}", Sha256::digest(data));
    ensure!(
        digest == format!("sha256:{hash}"),
        "GitHub asset digest mismatch"
    );
    let fields: Vec<_> = std::str::from_utf8(checksum)?.split_whitespace().collect();
    ensure!(fields == [hash.as_str(), name], "release checksum mismatch");
    Ok(())
}

#[cfg(windows)]
fn elevated() -> bool {
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TokenElevation};
    let mut status = TOKEN_ELEVATION::default();
    let mut len = 0;
    // GetCurrentProcessToken() is the pseudo-handle -4 and must not be closed.
    // The output buffer is exactly the TOKEN_ELEVATION struct requested.
    let ok = unsafe {
        GetTokenInformation(
            (-4isize) as _,
            TokenElevation,
            (&raw mut status).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    };
    ok == 0 || status.TokenIsElevated != 0
}

#[cfg(unix)]
fn elevated() -> bool {
    rustix::process::geteuid().is_root()
}

#[cfg(windows)]
fn extract_zip(data: &[u8], base: &str, dst: &mut File) -> Result<()> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data))?;
    // Never unpack paths from the archive. Stream only the expected file.
    let mut entry = archive.by_name(&format!("{base}/rex-monitor.exe"))?;
    let size = entry.size();
    ensure!(
        entry.is_file() && (1..=MAX_BINARY).contains(&size),
        "invalid executable entry"
    );
    let n = std::io::copy(&mut entry.by_ref().take(size + 1), dst)?;
    ensure!(n == size, "incomplete executable");
    Ok(())
}

// Hold the original inode across checks. A second tab must never replace a
// newer executable that another updater installed while this one was running.
struct Installation {
    path: PathBuf,
    original: File,
    #[cfg(windows)]
    update_lock: File,
}

impl Installation {
    fn open(path: PathBuf) -> Result<Self> {
        let original = File::open(&path)?;
        #[cfg(unix)]
        let m = original.metadata()?;
        #[cfg(unix)]
        ensure!(
            m.is_file() && m.uid() == rustix::process::geteuid().as_raw() && m.mode() & 0o6000 == 0,
            "update through the installation owner or package manager"
        );
        #[cfg(windows)]
        let update_lock = {
            ensure!(
                fs::symlink_metadata(&path)?.is_file(),
                "expected a regular installation"
            );
            // Locking a Windows executable directly also prevents ordinary reads.
            let cache = crate::collector::state_dir();
            fs::create_dir_all(&cache)?;
            File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(cache.join("update.lock"))?
        };
        Ok(Self {
            path,
            original,
            #[cfg(windows)]
            update_lock,
        })
    }

    fn lock_file(&self) -> &File {
        #[cfg(windows)]
        return &self.update_lock;
        #[cfg(unix)]
        return &self.original;
    }

    fn stamp_id(&self) -> Result<u64> {
        #[cfg(windows)]
        {
            use std::hash::{Hash, Hasher};
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            same_file::Handle::from_file(self.original.try_clone()?)?.hash(&mut hash);
            Ok(hash.finish())
        }
        #[cfg(unix)]
        Ok(self.original.metadata()?.ino())
    }

    fn unchanged(&self) -> Result<()> {
        #[cfg(windows)]
        ensure!(
            fs::symlink_metadata(&self.path)?.is_file()
                && same_file::Handle::from_file(self.original.try_clone()?)?
                    == same_file::Handle::from_path(&self.path)?,
            "installation changed, restart rex-monitor"
        );
        #[cfg(unix)]
        {
            let a = self.original.metadata()?;
            let b = fs::symlink_metadata(&self.path)?;
            ensure!(
                (a.dev(), a.ino()) == (b.dev(), b.ino()),
                "installation changed, restart rex-monitor"
            );
        }
        Ok(())
    }

    fn install(&self, release: &Release, version: &Version) -> Result<()> {
        let base = format!("rex-monitor-v{version}-{}", target()?);
        let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
        let name = format!("{base}.{ext}");
        let digest = release
            .assets
            .iter()
            .find(|a| a.name == name)
            .and_then(|a| a.digest.as_deref())
            .context("missing platform archive or SHA-256 digest")?;
        let url = format!("{DOWNLOAD}/v{version}/{name}");
        let checksum = fetch(&format!("{url}.sha256"), 1024)?;
        let data = fetch(&url, 32 * 1024 * 1024)?;
        verify(&data, &name, digest, &checksum)?;
        self.replace(&data, &base, version)
    }

    fn replace(&self, data: &[u8], base: &str, version: &Version) -> Result<()> {
        let dir = self.path.parent().context("missing install directory")?;
        let mut tmp = tempfile::Builder::new()
            .prefix(".rex-monitor-")
            .suffix(std::env::consts::EXE_SUFFIX)
            .tempfile_in(dir)?;
        #[cfg(windows)]
        extract_zip(data, base, tmp.as_file_mut())?;
        #[cfg(unix)]
        {
            let expected = Path::new(base).join("rex-monitor");
            let mut archive =
                tar::Archive::new(GzDecoder::new(data).take(MAX_BINARY + 1024 * 1024));
            let mut found = false;
            for entry in archive.entries()? {
                let mut entry = entry?;
                if entry.path()?.as_ref() != expected {
                    continue;
                }
                ensure!(
                    !found
                        && entry.header().entry_type().is_file()
                        && (1..=MAX_BINARY).contains(&entry.size()),
                    "invalid executable entry"
                );
                let n = std::io::copy(&mut entry, &mut tmp)?;
                ensure!(n == entry.size(), "incomplete executable");
                found = true;
            }
            ensure!(found, "missing executable in release");
            tmp.as_file().set_permissions(fs::Permissions::from_mode(
                self.original.metadata()?.mode() & 0o755,
            ))?;
        }
        tmp.as_file().sync_all()?;
        let staged = tmp.into_temp_path();
        let check = Command::new(&staged)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .context("cannot run downloaded binary")?;
        ensure!(
            check.status.success()
                && String::from_utf8_lossy(&check.stdout).trim()
                    == format!("rex-monitor {version}"),
            "downloaded binary version check failed"
        );
        self.publish(staged)
    }

    fn publish(&self, staged: tempfile::TempPath) -> Result<()> {
        self.unchanged()?;
        #[cfg(unix)]
        staged.persist(&self.path).map_err(|e| e.error)?;
        #[cfg(windows)]
        {
            // A running image can be renamed but not overwritten. Reserve a
            // unique path per upgrade because a previous dashboard may still
            // be waiting on its replacement in the same terminal.
            let mut backup = tempfile::Builder::new()
                .prefix(".rex-monitor-")
                .suffix(".previous")
                .tempfile_in(self.path.parent().context("missing install directory")?)?
                .into_temp_path();
            fs::rename(&self.path, &backup).context("cannot move previous executable")?;
            if let Err(err) = staged.persist_noclobber(&self.path) {
                // Never let a failed rollback discard the only good copy.
                backup.disable_cleanup(true);
                if !self.path.try_exists()? {
                    fs::rename(&backup, &self.path)
                        .with_context(|| format!("restore {} manually", backup.display()))?;
                }
                return Err(err.error.into());
            }
            // TempPath removes the old file when possible. Windows can retain
            // it on disk while another process is still running that image.
        }
        Ok(())
    }
}

pub fn manual(install: bool) -> Result<()> {
    target()?;
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let installation = install
        .then(|| Installation::open(std::env::current_exe()?))
        .transpose()?;
    let release = latest()?;
    match release.newer(&current)? {
        None => println!("rex-monitor {current} is up to date"),
        Some(v) if !install => {
            println!("rex-monitor {current} -> {v} available. Run rex-monitor --update")
        }
        Some(v) => {
            let exe = installation.context("missing installation")?;
            exe.lock_file()
                .try_lock()
                .context("another update is in progress")?;
            exe.unchanged()?;
            exe.install(&release, &v)?;
            println!("Installed rex-monitor {v}. Restart running dashboards to use it.");
            // Only the newly installed executable contains the matching Lua module.
            let status = Command::new(&exe.path)
                .arg("sync-plugin")
                .stdin(Stdio::null())
                .status()
                .context("CLI updated, but could not start Rex plugin sync")?;
            ensure!(
                status.success(),
                "CLI updated, but Rex plugin sync failed. Run rex-monitor rex status"
            );
        }
    }
    Ok(())
}

fn check_once(exe: &Installation, force: bool) -> Result<(Option<Version>, Duration)> {
    let cache = crate::collector::state_dir();
    fs::create_dir_all(&cache)?;
    let stamp = cache.join(format!(
        "update-{}-{}",
        env!("CARGO_PKG_VERSION"),
        exe.stamp_id()?
    ));
    if !force
        && let Some(age) = stamp
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .filter(|age| *age < DAY)
    {
        return Ok((None, DAY - age));
    }
    let release = latest()?;
    let next = release.newer(&Version::parse(env!("CARGO_PKG_VERSION"))?)?;
    if let Some(v) = &next {
        exe.install(&release, v)?;
    }
    let _ = fs::write(stamp, release.tag_name);
    Ok((next, DAY))
}

pub struct Updates {
    pub ready: mpsc::UnboundedReceiver<PathBuf>,
    wake: std::sync::mpsc::SyncSender<()>,
}

impl Updates {
    pub fn request(&self) {
        let _ = self.wake.try_send(());
    }
}

pub fn background(disabled: bool) -> Updates {
    let (tx, ready) = mpsc::unbounded_channel();
    let (wake, requests) = std::sync::mpsc::sync_channel(1);
    let updates = Updates { ready, wake };
    if disabled
        || target().is_err()
        || cfg!(debug_assertions)
        || std::env::var_os("REX_MONITOR_NO_AUTO_UPDATE").is_some()
        || elevated()
    {
        return updates;
    }
    let (Ok(path), Some(home)) = (std::env::current_exe(), dirs::home_dir()) else {
        return updates;
    };
    if !path.starts_with(home)
        || path
            .file_name()
            .is_none_or(|n| n != format!("rex-monitor{}", std::env::consts::EXE_SUFFIX).as_str())
        || path.components().any(|c| c.as_os_str() == "target")
    {
        return updates;
    }
    let _ = std::thread::Builder::new()
        .name("update".into())
        .spawn(move || {
            use std::time::Instant;
            let Ok(exe) = Installation::open(path) else {
                return;
            };
            let mut due = Instant::now();
            let mut retry = due;
            let mut force = false;
            while !tx.is_closed() {
                // A sibling dashboard or --update can replace this same executable.
                if exe.unchanged().is_err() {
                    if newer_installation(&exe.path) {
                        let _ = tx.send(exe.path);
                    }
                    break;
                }
                if Instant::now() >= due || (force && Instant::now() >= retry) {
                    if exe.lock_file().try_lock().is_ok() {
                        let result = check_once(&exe, force);
                        let _ = exe.lock_file().unlock();
                        force = false;
                        let delay = match result {
                            Ok((Some(_), _)) => {
                                let _ = tx.send(exe.path);
                                break;
                            }
                            Ok((None, wait)) => wait,
                            Err(_) => Duration::from_secs(3600),
                        };
                        due = Instant::now() + delay;
                        retry = Instant::now() + Duration::from_secs(60);
                    } else {
                        due = Instant::now() + Duration::from_secs(5);
                    }
                }
                match requests.recv_timeout(Duration::from_secs(5)) {
                    Ok(()) => force = true,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(_) => {}
                }
            }
        });
    updates
}

fn newer_installation(path: &Path) -> bool {
    let Ok(exe) = Installation::open(path.to_owned()) else {
        return false;
    };
    if exe.unchanged().is_err() {
        return false;
    }
    let Ok(output) = Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let Some(version) = text.trim().strip_prefix("rex-monitor ") else {
        return false;
    };
    output.status.success()
        && Version::parse(version).is_ok_and(|v| {
            v.pre.is_empty()
                && v.cmp_precedence(&Version::parse(env!("CARGO_PKG_VERSION")).unwrap())
                    .is_gt()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use flate2::{Compression, write::GzEncoder};

    fn release(tag: &str) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: vec![],
        }
    }

    #[test]
    fn stable_versions_only_and_no_downgrades() {
        let current = Version::new(0, 9, 0);
        assert_eq!(
            release("v0.10.0").newer(&current).unwrap(),
            Some(Version::new(0, 10, 0))
        );
        for tag in ["v0.8.0", "v0.9.0"] {
            assert_eq!(release(tag).newer(&current).unwrap(), None);
        }
        for tag in ["v1.0.0-beta.1", "../v1.0.0", "v1.0.0+test"] {
            assert!(release(tag).newer(&current).is_err());
        }
        let mut r = release("v1.0.0");
        r.prerelease = true;
        assert!(r.newer(&current).is_err());
        r.prerelease = false;
        r.draft = true;
        assert!(r.newer(&current).is_err());
    }

    #[test]
    fn checks_both_digests_and_filename() {
        let bytes = b"archive";
        let hash = format!("{:x}", Sha256::digest(bytes));
        let digest = format!("sha256:{hash}");
        let checksum = format!("{hash}  release.tar.gz\n");
        assert!(verify(bytes, "release.tar.gz", &digest, checksum.as_bytes()).is_ok());
        assert!(verify(b"tampered", "release.tar.gz", &digest, checksum.as_bytes()).is_err());
        assert!(verify(bytes, "release.tar.gz", &digest, b"bad").is_err());
        assert!(verify(bytes, "other.tar.gz", &digest, checksum.as_bytes()).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn zip_only_streams_the_expected_binary() {
        use std::io::{Cursor, Write};
        use zip::{ZipWriter, write::SimpleFileOptions};
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for name in ["other/rex-monitor.exe", "package/rex-monitor.exe"] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(name.as_bytes()).unwrap();
        }
        let data = zip.finish().unwrap().into_inner();
        let mut output = tempfile::NamedTempFile::new().unwrap();
        assert!(extract_zip(&data, "missing", output.as_file_mut()).is_err());
        assert!(extract_zip(&data[..5], "package", output.as_file_mut()).is_err());
        extract_zip(&data, "package", output.as_file_mut()).unwrap();
        assert_eq!(fs::read(output.path()).unwrap(), b"package/rex-monitor.exe");
    }

    #[cfg(windows)]
    #[test]
    fn update_running_windows_binary() {
        const CHILD: &str = "REX_MONITOR_TEST_UPDATE_CHILD";
        if let Some(expected) = std::env::var_os(CHILD) {
            // This is a disposable copy of the test harness, running from the
            // same directory as both the staged executable and its backup.
            let path = std::env::current_exe().unwrap();
            assert_eq!(path.file_name().unwrap(), "rex-monitor.exe");
            assert!(same_file::is_same_file(&path, expected).unwrap());
            let dir = path.parent().unwrap();
            let exe = Installation::open(path.clone()).unwrap();
            let other = Installation::open(path.clone()).unwrap();
            exe.lock_file().try_lock().unwrap();
            assert!(other.lock_file().try_lock().is_err());
            let missing = tempfile::NamedTempFile::new_in(dir)
                .unwrap()
                .into_temp_path();
            fs::remove_file(&missing).unwrap();
            assert!(exe.publish(missing).is_err());
            exe.unchanged().unwrap();
            for n in 1..=2 {
                let staged = tempfile::NamedTempFile::new_in(dir)
                    .unwrap()
                    .into_temp_path();
                fs::write(&staged, [n]).unwrap();
                Installation::open(path.clone())
                    .unwrap()
                    .publish(staged)
                    .unwrap();
                assert_eq!(fs::read(&path).unwrap(), [n]);
            }
            assert!(other.unchanged().is_err());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("rex-monitor.exe");
        fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let output = Command::new(&exe)
            .env(CHILD, &exe)
            .args(["--exact", "update::tests::update_running_windows_binary"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(fs::read(exe).unwrap(), [2]);
    }

    #[cfg(unix)]
    fn archive(path: &str) -> Vec<u8> {
        let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let data = b"#!/bin/sh\necho rex-monitor 0.3.0\n";
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, path, &data[..]).unwrap();
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn only_replace_valid_binary_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rex-monitor");
        fs::write(&path, b"original").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let exe = Installation::open(path.clone()).unwrap();
        let second = Installation::open(path.clone()).unwrap();
        exe.lock_file().try_lock().unwrap();
        assert!(second.original.try_lock().is_err());
        let data = archive("package/rex-monitor");
        let next = Version::new(0, 3, 0);
        assert!(exe.replace(&data, "wrong", &next).is_err());
        assert!(
            exe.replace(&data, "package", &Version::new(0, 4, 0))
                .is_err()
        );
        assert!(exe.replace(b"truncated", "package", &next).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"original");
        exe.replace(&data, "package", &next).unwrap();
        assert!(second.unchanged().is_err());
        assert_eq!(
            Command::new(&path).output().unwrap().stdout,
            b"rex-monitor 0.3.0\n"
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
