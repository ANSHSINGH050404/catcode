//! Self-updates are independent of provider settings, project hooks and chat
//! storage. Only the explicit CLI command can download or replace a binary.
mod install;
mod release;

use std::{
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use directories::BaseDirs;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_BINARY: u64 = 128 * 1024 * 1024;
const DAY: u64 = 24 * 60 * 60;

#[derive(clap::Args)]
pub struct Options {
    /// Report the latest version without installing it
    #[arg(long, conflicts_with = "rollback")]
    check: bool,

    /// Restore the previous executable from the local backup, offline
    #[arg(long)]
    rollback: bool,
}

fn home() -> Result<PathBuf> {
    Ok(BaseDirs::new()
        .context("No home directory for cat updates")?
        .home_dir()
        .join(".cat"))
}

fn checksum(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn lock(root: &Path, name: &str) -> Result<File> {
    fs::create_dir_all(root)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(name))?;
    file.try_lock()
        .context("Another cat update is in progress")?;
    Ok(file)
}

fn save_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("Invalid update path")?)?;
    serde_json::to_writer(&mut temp, value)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

pub async fn run(options: Options) -> Result<()> {
    // Take the writer lock before the network request so two slow downloads
    // cannot each replace the other's known-good rollback copy.
    let root = home()?;
    let _guard = if options.check {
        None
    } else {
        Some(lock(&root, "update.lock")?)
    };
    if options.rollback {
        let previous = install::rollback(&root).await?;
        println!("Restored cat v{previous}. Run cat again to use it.");
        return Ok(());
    }
    let client = release::client()?;
    let (latest, info) = release::latest(&client)
        .await
        .context("Could not check GitHub for cat releases")?;
    if latest <= Version::parse(VERSION)? {
        println!("cat v{VERSION} is up to date (latest stable v{latest}).");
    } else if options.check {
        println!("Update available: v{VERSION} -> v{latest}. Run cat update to install.");
    } else {
        println!("Downloading cat v{latest}...");
        let bytes = info.binary(&client).await?;
        install::upgrade(&root, &bytes, &latest).await?;
        println!("Updated cat v{VERSION} -> v{latest}. Run cat again to use it.");
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Check {
    checked_at: u64,
    latest: Option<String>,
}

impl Check {
    fn fresh(&self, now: u64) -> bool {
        now.checked_sub(self.checked_at)
            .is_some_and(|elapsed| elapsed < DAY)
    }
}

fn checks_enabled(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "off" | "no"
    )
}

/// TUI startup is best effort. Count failed attempts too, so repeated offline
/// launches cannot keep issuing requests. Explicit checks always bypass this.
pub async fn notice() -> Option<String> {
    if !checks_enabled(&env::var("CAT_AUTO_UPDATE").unwrap_or_default()) {
        return None;
    }
    let root = home().ok()?;
    let _guard = lock(&root, "check.lock").ok()?;
    let path = root.join("update.json");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let cached = fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Check>(&b).ok());
    let latest = match cached.filter(|c| c.fresh(now)) {
        Some(check) => Version::parse(&check.latest?).ok()?,
        None => {
            let mut check = Check {
                checked_at: now,
                latest: None,
            };
            save_json(&path, &check).ok()?;
            let (latest, _) = release::latest(&release::client().ok()?).await.ok()?;
            check.latest = Some(latest.to_string());
            save_json(&path, &check).ok()?;
            latest
        }
    };
    (latest > Version::parse(VERSION).ok()?)
        .then(|| format!("Update available: v{VERSION} → v{latest}\nRun cat update to upgrade."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_checks_and_expired_or_future_timestamps() {
        for value in ["OFF", "false", "no", "0"] {
            assert!(!checks_enabled(value));
        }
        assert!(checks_enabled(""));
        let check = Check {
            checked_at: 100,
            latest: None,
        };
        assert!(check.fresh(100 + DAY - 1));
        assert!(!check.fresh(100 + DAY));
        assert!(!check.fresh(99));
    }

    #[test]
    fn two_processes_cannot_replace_the_same_install_at_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let guard = lock(dir.path(), "update.lock")?;
        assert!(lock(dir.path(), "update.lock").is_err());
        drop(guard);
        let _next = lock(dir.path(), "update.lock")?;
        Ok(())
    }
}
