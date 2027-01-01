//! Project file operations used by the built-in tools. [Workspace::change]
//! prepares a diff for review. [Workspace::apply] is the only step that writes
//! the proposed file. Shell commands and MCP servers have their own access.

use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use globset::GlobBuilder;
use ignore::WalkBuilder;
use regex::Regex;
use similar::TextDiff;
use tempfile::NamedTempFile;

#[cfg(test)]
mod tests;

const MAX_FILE: usize = 2 * 1024 * 1024;
pub const MAX_OUTPUT: usize = 32 * 1024;

#[derive(Clone)]
pub struct Workspace {
    pub root: PathBuf,
    // Keep the full snapshot even when read returns just one page. Editing
    // needs the surrounding text and a way to detect changes since the read.
    seen: HashMap<PathBuf, String>,
}

pub struct Change {
    path: String,
    before: Option<String>,
    after: String,
}

impl Change {
    pub fn preview(&self) -> String {
        let old = self.before.as_deref().unwrap_or_default();
        TextDiff::configure()
            .timeout(Duration::from_millis(300))
            .diff_lines(old, &self.after)
            .unified_diff()
            .header(
                if self.before.is_none() {
                    "/dev/null"
                } else {
                    &self.path
                },
                &self.path,
            )
            .to_string()
    }
}

fn permitted(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains([':', '\\'])
        || name.chars().any(char::is_control)
        || matches!(
            name.as_str(),
            ".git" | ".ssh" | ".aws" | ".gnupg" | ".netrc" | "id_rsa" | "id_ed25519"
        )
        || name.ends_with(".pem")
        || name.ends_with(".key")
    {
        return false;
    }
    name.ends_with(".env.example") || !(name.ends_with(".env") || name.contains(".env."))
}

fn link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reparse points include junctions, which are not always reported as symlinks.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn text(path: &Path) -> Result<String> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_file() && !link(&meta), "Expected a regular file");
    ensure!(meta.len() <= MAX_FILE as u64, "File exceeds 2 MiB");
    let mut contents = String::new();
    fs::File::open(path)?
        .take(MAX_FILE as u64 + 1)
        .read_to_string(&mut contents)
        .context("Expected UTF-8 text")?;
    ensure!(
        contents.len() <= MAX_FILE && !contents.contains('\0'),
        "File is too large or binary"
    );
    Ok(contents)
}

pub fn limited(mut s: String) -> String {
    if s.len() > MAX_OUTPUT {
        s.truncate(s.floor_char_boundary(MAX_OUTPUT));
        s.push_str("\n[Output truncated]");
    }
    s
}

impl Workspace {
    pub fn open(root: &Path) -> Result<Self> {
        let root = fs::canonicalize(root).context("Cannot open project")?;
        ensure!(root.is_dir(), "Project must be a directory");
        Ok(Self {
            root,
            seen: HashMap::new(),
        })
    }

    // Check each existing ancestor before following the path further. A new
    // file may have no final entry yet, but its parent could still be a link.
    fn resolve(&self, name: &str) -> Result<PathBuf> {
        let mut path = self.root.clone();
        for component in Path::new(name).components() {
            let Component::Normal(part) = component else {
                if component == Component::CurDir {
                    continue;
                }
                bail!("Use a project-relative path without '..'");
            };
            ensure!(
                permitted(&part.to_string_lossy()),
                "Protected or invalid path"
            );
            path.push(part);
            match fs::symlink_metadata(&path) {
                Ok(meta) => ensure!(!link(&meta), "Links are not allowed in project paths"),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        // Use the filesystem's spelling for existing Windows paths, including
        // case-sensitive directories. Check every component for links first.
        #[cfg(windows)]
        if path.try_exists()? {
            return Ok(fs::canonicalize(path)?);
        }
        Ok(path)
    }

    pub fn instructions(&self) -> Result<String> {
        let path = self.resolve("AGENTS.md")?;
        if !path.try_exists()? {
            return Ok(String::new());
        }
        Ok(limited(text(&path).context("Cannot read AGENTS.md")?))
    }

    pub fn read(&mut self, name: &str, offset: usize, count: usize) -> Result<String> {
        let path = self.resolve(name)?;
        let contents = text(&path).with_context(|| format!("Cannot read {name}"))?;
        let result = numbered(&contents, offset, count)?;
        self.seen.insert(path, contents);
        Ok(result)
    }

    pub fn search(&self, dir: &str, pattern: &str, query: Option<&str>) -> Result<String> {
        let base = self.resolve(dir)?;
        ensure!(base.is_dir(), "Expected a project directory");
        // Bare patterns search recursively. Once the pattern names a
        // directory, require ** to cross further path separators.
        let glob = GlobBuilder::new(pattern)
            .literal_separator(pattern.contains('/'))
            .build()?
            .compile_matcher();
        let regex = query.map(Regex::new).transpose()?;
        // Walk only the ancestors of the requested directory and its subtree.
        // This loads nested ignore rules without consulting parents of the project.
        let scope = base.clone();
        let walk = WalkBuilder::new(&self.root)
            .follow_links(false)
            .hidden(false)
            .require_git(false)
            .parents(false)
            .git_global(false)
            .sort_by_file_name(|a, b| a.cmp(b))
            .filter_entry(move |entry| {
                if !entry.path().starts_with(&scope) && !scope.starts_with(entry.path()) {
                    return false;
                }
                entry.depth() == 0
                    || (permitted(&entry.file_name().to_string_lossy())
                        && !matches!(
                            entry.file_name().to_str(),
                            Some("node_modules" | "target" | ".venv")
                        )
                        && entry.metadata().is_ok_and(|m| !link(&m)))
            })
            .build();
        let start = Instant::now();
        let mut matches = Vec::new();
        for entry in walk.flatten() {
            if start.elapsed() > Duration::from_secs(10) {
                matches.push("[Search timed out. Narrow the path.]".into());
                break;
            }
            let path = entry.path();
            if !entry.file_type().is_some_and(|t| t.is_file())
                || !glob.is_match(path.strip_prefix(&base)?)
            {
                continue;
            }
            let name = path
                .strip_prefix(&self.root)?
                .to_string_lossy()
                .replace('\\', "/");
            if let Some(regex) = &regex {
                let Ok(contents) = text(path) else { continue };
                for (i, line) in contents.lines().enumerate() {
                    if let Some(hit) = regex.find(line) {
                        matches.push(format!(
                            "{name}:{}: {}",
                            i + 1,
                            match_excerpt(line, hit.range())
                        ));
                        if matches.len() > 100 {
                            break;
                        }
                    }
                }
            } else {
                matches.push(name);
            }
            if matches.len() > 100 {
                matches.truncate(100);
                matches.push("[Results truncated. Narrow the pattern.]".into());
                break;
            }
        }
        if matches.is_empty() {
            return Ok("No files found".into());
        }
        Ok(limited(matches.join("\n")))
    }

    /// With `edit`, replace the selected text once or everywhere. Without it,
    /// `new` supplies the entire file. Both paths require a fresh read before
    /// replacing an existing file.
    pub fn change(&self, name: &str, edit: Option<(&str, bool)>, new: &str) -> Result<Change> {
        let path = self.resolve(name)?;
        let before = if path.try_exists()? {
            let old = self
                .seen
                .get(&path)
                .context("Read the existing file before editing it")?;
            ensure!(
                *old == text(&path)?,
                "File changed since reading. Read it again."
            );
            Some(old.clone())
        } else {
            ensure!(
                !self.seen.contains_key(&path),
                "File was removed since reading"
            );
            None
        };
        let after = if let Some((old, all)) = edit {
            let contents = before
                .as_deref()
                .context("File not found. Use write to create it.")?;
            ensure!(!old.is_empty(), "oldString cannot be empty");
            // Try the literal selection first. Normalizing the whole file's
            // newline convention can change which occurrence is selected.
            let as_crlf = |s: &str| s.replace("\r\n", "\n").replace('\n', "\r\n");
            let (old, start) = if let Some(start) = contents.find(old) {
                (old.to_owned(), start)
            } else {
                let normalized = as_crlf(old);
                let start = contents.find(&normalized).context("oldString not found")?;
                (normalized, start)
            };
            // A second occurrence may overlap the first, as in "aa" in "aaa".
            ensure!(
                all || contents.rfind(&old) == Some(start),
                "Multiple matches. Provide more context or use replaceAll."
            );
            let count = if all {
                contents.matches(&old).count()
            } else {
                1
            };
            let local = &contents[start..];
            let crlf = local
                .split_once('\n')
                .map(|(line, _)| line.ends_with('\r'))
                .or_else(|| {
                    contents[..start]
                        .rsplit_once('\n')
                        .map(|(prev, _)| prev.ends_with('\r'))
                })
                .unwrap_or(false);
            let replacement = if crlf { as_crlf(new) } else { new.to_owned() };
            let size = contents.len() - count * old.len();
            ensure!(
                replacement.len() <= (MAX_FILE - size) / count,
                "Result exceeds 2 MiB"
            );
            contents.replace(&old, &replacement)
        } else {
            new.to_owned()
        };
        ensure!(
            after.len() <= MAX_FILE && !after.contains('\0'),
            "Expected up to 2 MiB of text"
        );
        ensure!(before.as_ref() != Some(&after), "No change");
        Ok(Change {
            path: name.to_owned(),
            before,
            after,
        })
    }

    pub fn apply(&mut self, change: Change) -> Result<String> {
        // Resolve again after approval, and never replace a file the user did not preview.
        let path = self.resolve(&change.path)?;
        let parent = path.parent().context("Missing parent")?;
        fs::create_dir_all(parent)?;
        let mut temp = NamedTempFile::new_in(parent)?;
        temp.write_all(change.after.as_bytes())?;
        temp.as_file().sync_all()?;
        if let Some(before) = change.before {
            ensure!(
                before == text(&path)?,
                "File changed during approval. Read it again."
            );
            temp.as_file()
                .set_permissions(fs::metadata(&path)?.permissions())?;
            temp.persist(&path)?;
        } else {
            // Someone could have created the file while the review was open.
            temp.persist_noclobber(&path)?;
        }
        self.seen.insert(path, change.after);
        Ok(format!("Saved {}", change.path))
    }
}

fn match_excerpt(line: &str, hit: std::ops::Range<usize>) -> String {
    const WIDTH: usize = 2000;
    if line.len() <= WIDTH {
        return line.to_owned();
    }
    let context = WIDTH.saturating_sub(hit.len()) / 2;
    let start = line.ceil_char_boundary(hit.start.saturating_sub(context).min(line.len() - WIDTH));
    let end = line.floor_char_boundary((start + WIDTH).min(line.len()));
    let prefix = if start > 0 { "…" } else { "" };
    let suffix = if end < line.len() { "…" } else { "" };
    format!("{prefix}{}{suffix}", &line[start..end])
}

fn numbered(contents: &str, offset: usize, count: usize) -> Result<String> {
    ensure!(count > 0, "limit must be positive");
    let total = contents.bytes().filter(|b| *b == b'\n').count() + 1;
    ensure!(offset < total, "Offset is past the end ({total} lines)");
    let mut output = String::from("<file>\n");
    let mut last = offset;
    for line in contents.split('\n').skip(offset).take(count.min(2000)) {
        let mut display: String = line.trim_end_matches('\r').chars().take(2000).collect();
        if display.len() < line.trim_end_matches('\r').len() {
            display.push_str("...");
        }
        if output.len() + display.len() + 12 > MAX_OUTPUT {
            break;
        }
        last += 1;
        output.push_str(&format!("{last:05}| {display}\n"));
    }
    if last < total {
        output.push_str(&format!(
            "\n(File has more lines. Use 'offset' parameter to read beyond line {last})"
        ));
    } else {
        output.push_str(&format!("\n(End of file - total {total} lines)"));
    }
    Ok(output + "\n</file>")
}
