//! Read and update the local `auth.json` file. Each service has one saved
//! key, scoped to the exact API base URL where the user entered it.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use serde_json::{Map, Value, json};
use tempfile::NamedTempFile;

use super::Service;

#[derive(Clone)]
pub(super) struct AuthStore {
    path: PathBuf,
}

impl AuthStore {
    pub fn discover() -> Option<Self> {
        crate::data_dir().map(|dir| Self::at(&dir))
    }

    pub(super) fn at(dir: &Path) -> Self {
        Self {
            path: dir.join("auth.json"),
        }
    }

    fn entries(&self) -> Result<Map<String, Value>> {
        match fs::read_to_string(&self.path) {
            Ok(text) => {
                let value: Value = serde_json::from_str(&text)
                    .with_context(|| format!("Could not parse {}", self.path.display()))?;
                match value {
                    Value::Object(map) => Ok(map),
                    _ => bail!("{} must contain a JSON object", self.path.display()),
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
            Err(error) => {
                Err(error).with_context(|| format!("Could not read {}", self.path.display()))
            }
        }
    }

    pub fn get(&self, service: Service, base: &Url) -> Option<String> {
        let entries = self.entries().ok()?;
        let entry = entries.get(service.id())?;
        if entry.get("base")?.as_str()? != base.as_str() {
            return None;
        }
        entry_key(entry).map(str::to_owned)
    }

    pub fn set(&self, service: Service, base: &Url, key: &str) -> Result<()> {
        ensure!(valid_key(key), "Enter a key without spaces");
        // A lookup can treat unreadable credentials as absent. A save must
        // surface the error to avoid replacing other keys with an empty map.
        let mut entries = self.entries()?;
        entries.insert(
            service.id().to_owned(),
            json!({"type": "api", "key": key, "base": base.as_str()}),
        );
        let dir = self.path.parent().context("Invalid auth file path")?;
        fs::create_dir_all(dir)?;
        let mut tmp = NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut tmp, &Value::Object(entries))
            .context("Could not write auth.json")?;
        tmp.write_all(b"\n")?;
        tmp.as_file().sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o600))?;
        }
        tmp.persist(&self.path)
            .map_err(|error| error.error)
            .context("Could not save auth.json")?;
        Ok(())
    }
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_graphic())
}

fn entry_key(entry: &Value) -> Option<&str> {
    if entry.get("type")?.as_str()? != "api" {
        return None;
    }
    let key = entry.get("key")?.as_str()?;
    valid_key(key).then_some(key)
}
