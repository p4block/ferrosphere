//! Fetch a single, known VisualizerService from Apple's Intel iTunes package.
//! Neither the compiler nor the link step ever reads Apple's files.
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const URL: &str = "https://secure-appldnld.apple.com/itunes12/091-87821-20180912-69177170-B085-11E8-B6AB-C1D03409AD2A/iTunes12.6.5.dmg";
const DMG_SIZE: u64 = 315_834_030;
const DMG_SHA256: &str = "7404f9b766075f45f8441cd0657f51ac227249cf205281212618dffa371c50f0";
const SERVICE_SHA256: &str = "e720694615a4d684c19bb424e7f8ad8ce07254333e72b8dc37104dc6deb918e0";
const SERVICE_SIZE: u64 = 1_591_968;
const SERVICE_PATH: &str = "./Applications/iTunes.app/Contents/XPCServices/VisualizerService.xpc/Contents/MacOS/VisualizerService";

pub struct Service(Vec<u8>);

impl Service {
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    fn verify(bytes: Vec<u8>) -> Result<Self> {
        ensure!(
            bytes.len() as u64 == SERVICE_SIZE
                && format!("{:x}", Sha256::digest(&bytes)) == SERVICE_SHA256,
            "VisualizerService does not match the pinned Apple iTunes 12.6.5 build"
        );
        Ok(Self(bytes))
    }

    fn read(path: &Path) -> Result<Self> {
        let mut bytes = vec![];
        File::open(path)?
            .take(SERVICE_SIZE + 1)
            .read_to_end(&mut bytes)?;
        Self::verify(bytes).with_context(|| format!("checking {}", path.display()))
    }
}

fn cache_dir() -> Result<PathBuf> {
    use std::env::var_os;
    if let Some(dir) = var_os("FERROSPHERE_CACHE_DIR").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(dir).join("12.6.5"));
    }
    let base = var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .context("set XDG_CACHE_HOME or use --service")?;
    Ok(base.join("ferrosphere/12.6.5"))
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn obtain(service: Option<&Path>, dmg: Option<&Path>, offline: bool) -> Result<Service> {
    if let Some(path) = service {
        return Service::read(path);
    }
    let dir = cache_dir()?;
    let dest = dir.join("VisualizerService");
    if dmg.is_none() && dest.try_exists()? {
        return Service::read(&dest)
            .with_context(|| format!("remove {} to fetch a fresh copy", dest.display()));
    }
    if offline && dmg.is_none() {
        bail!(
            "no cached service at {}. Use --dmg or --service, or run once without --offline",
            dest.display()
        );
    }
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let temp = dir.join(format!("tmp-{}-{timestamp}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&temp)?;
    let scratch = Temp(temp);
    let installer = scratch.0.join("iTunes.dmg");
    if let Some(local) = dmg {
        ensure!(
            local.metadata()?.len() == DMG_SIZE,
            "unexpected iTunes installer size"
        );
        fs::copy(local, &installer).context("copying the local iTunes .dmg")?;
    } else {
        eprintln!("Downloading iTunes 12.6.5 from Apple (301 MiB, once) …");
        let status = Command::new("curl")
            .args([
                "-q",
                "--fail",
                "--location",
                "--proto",
                "=https",
                "--retry",
                "2",
                "--connect-timeout",
                "15",
                "--max-time",
                "600",
                "--max-filesize",
                &DMG_SIZE.to_string(),
                "--progress-bar",
                "--output",
            ])
            .arg(&installer)
            .arg(URL)
            .status()
            .context("running curl")?;
        ensure!(
            status.success(),
            "download failed. You can also supply iTunes12.6.5.dmg with --dmg"
        );
    }
    let mut sha = Sha256::new();
    io::copy(&mut File::open(&installer)?, &mut sha)?;
    ensure!(
        format!("{:x}", sha.finalize()) == DMG_SHA256,
        "unexpected iTunes installer SHA-256"
    );
    eprintln!("Extracting and verifying the visualizer …");
    let service = extract(&installer)?;
    let path = scratch.0.join("VisualizerService");
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(service.bytes())?;
    file.sync_all()?;
    fs::rename(&path, &dest)?;
    eprintln!("Cached {}", dest.display());
    Ok(service)
}

// Stream both archive layers through pipes. No installer is launched and no
// paths or symbolic links from either archive are materialized on the host.
fn extract(installer: &Path) -> Result<Service> {
    let mut archive = Command::new("7z")
        .args(["e", "-so", "-bd"])
        .arg(installer)
        .arg("iTunes/Install iTunes.pkg")
        .stdout(Stdio::piped())
        .spawn()
        .context("running 7z")?;
    let mut payload = Command::new("bsdtar")
        .args(["-xOf", "-", "iTunesX.pkg/Payload"])
        .stdin(archive.stdout.take().unwrap())
        .stdout(Stdio::piped())
        .spawn()
        .context("reading iTunes package with bsdtar")?;
    let service = Command::new("bsdtar")
        .args(["-xOf", "-", SERVICE_PATH])
        .stdin(payload.stdout.take().unwrap())
        .output()
        .context("reading iTunes payload")?;
    let payload_status = payload.wait()?;
    let archive_status = archive.wait()?;
    ensure!(
        service.status.success() && payload_status.success() && archive_status.success(),
        "extracting iTunes.dmg failed. {}",
        String::from_utf8_lossy(&service.stderr)
    );
    Service::verify(service.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unknown_service() {
        assert!(Service::verify(vec![0; SERVICE_SIZE as usize]).is_err());
    }
}
