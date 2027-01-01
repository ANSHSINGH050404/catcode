//! Stage and probe the replacement before touching the running executable.
//! Only the binary changes. Live chats continue on the version they started.
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use tokio::{process::Command, time::timeout};

use super::{MAX_BINARY, VERSION, checksum, save_json};

const BIN: &str = if cfg!(windows) { "cat.exe" } else { "cat" };

#[derive(Serialize, Deserialize)]
struct Previous {
    version: String,
    sha256: String,
}

fn read_exe(path: &Path) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    fs::File::open(path)?
        .take(MAX_BINARY + 1)
        .read_to_end(&mut data)?;
    ensure!(
        !data.is_empty() && data.len() as u64 <= MAX_BINARY,
        "Invalid binary size"
    );
    Ok(data)
}

// Key the backup by the binary it can undo. Another installation or an
// interrupted download cannot accidentally select an unrelated previous build.
fn backup_dir(root: &Path, installed: &[u8]) -> PathBuf {
    root.join("backups").join(checksum(installed))
}

fn backup(dir: &Path, old: &[u8], version: &str) -> Result<()> {
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(old)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(BIN))?;
    save_json(
        &dir.join("previous.json"),
        &Previous {
            version: version.into(),
            sha256: checksum(old),
        },
    )
}

fn previous(dir: &Path) -> Result<(Version, Vec<u8>)> {
    let meta = fs::File::open(dir.join("previous.json"))
        .context("No rollback backup found for this cat executable")?;
    let info: Previous = serde_json::from_reader(meta.take(4096))?;
    let bytes = read_exe(&dir.join(BIN))?;
    ensure!(
        checksum(&bytes) == info.sha256,
        "Rollback backup checksum mismatch"
    );
    Ok((Version::parse(&info.version)?, bytes))
}

async fn probe(path: &Path, expected: &Version) -> Result<()> {
    let mut child = Command::new(path);
    child
        .arg("--version")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let result = timeout(Duration::from_secs(15), child.output())
        .await
        .context("New cat binary did not respond")??;
    ensure!(
        result.status.success()
            && std::str::from_utf8(&result.stdout)?.trim() == format!("cat {expected}"),
        "Expected a working cat v{expected} executable"
    );
    Ok(())
}

async fn replace(
    exe: &Path,
    old: &[u8],
    bytes: &[u8],
    version: &Version,
    save: Option<&Path>,
) -> Result<()> {
    let parent = exe.parent().context("Invalid executable path")?;
    let stage =
        tempfile::tempdir_in(parent).context("Cannot write to the cat installation directory")?;
    let candidate = stage.path().join(BIN);
    fs::write(&candidate, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o755))?;
    }
    probe(&candidate, version).await?;
    if let Some(dir) = save {
        backup(dir, old, VERSION).context("Could not save the previous cat binary")?;
    }
    if let Err(err) = self_replace::self_replace(&candidate) {
        // Windows may already have relocated the running executable on failure.
        // Never overwrite another file if its original path is still occupied.
        if !exe.try_exists()? {
            let mut file = fs::File::create_new(exe)?;
            file.write_all(old)?;
            file.sync_all()?;
        }
        return Err(err).context("Could not replace the cat executable");
    }
    Ok(())
}

pub(super) async fn upgrade(root: &Path, bytes: &[u8], version: &Version) -> Result<()> {
    let exe = env::current_exe()?;
    let old = read_exe(&exe)?;
    ensure!(old != bytes, "cat was already updated by another process");
    replace(&exe, &old, bytes, version, Some(&backup_dir(root, bytes))).await
}

pub(super) async fn rollback(root: &Path) -> Result<Version> {
    let exe = env::current_exe()?;
    let current = read_exe(&exe)?;
    let (version, bytes) = previous(&backup_dir(root, &current))?;
    ensure!(
        version < Version::parse(VERSION)?,
        "Backup is not an earlier version"
    );
    replace(&exe, &current, &bytes, &version, None).await?;
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_requires_the_matching_backup_and_rejects_tampering() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = backup_dir(root.path(), b"installed");
        assert!(previous(&dir).is_err());
        backup(&dir, b"old", "0.1.0")?;
        let (version, binary) = previous(&dir)?;
        assert_eq!(version, Version::new(0, 1, 0));
        assert_eq!(binary, b"old");
        assert!(previous(&backup_dir(root.path(), b"unrelated")).is_err());
        fs::write(dir.join(BIN), "tampered")?;
        assert!(previous(&dir).is_err());
        Ok(())
    }
}
