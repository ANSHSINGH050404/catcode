//! Named color palettes for the terminal. Widgets use roles such as
//! `accent` and `danger` so changing the palette recolors the entire view.

use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use ratatui::style::Color;
use serde_json::{Map, Value, json};
use tempfile::NamedTempFile;

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb(r, g, b)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Theme {
    pub name: &'static str,
    pub bg: Color,
    pub panel: Color,
    pub border: Color,
    pub text: Color,
    pub muted: Color,
    pub dim: Color,
    pub accent: Color,
    pub success: Color,
    pub danger: Color,
    pub code: Color,
    pub keyword: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self::ALL[0]
    }
}

impl Theme {
    pub const ALL: &'static [Self] = &[
        Self {
            name: "opencode",
            bg: rgb(18, 19, 23),
            panel: rgb(34, 36, 43),
            border: rgb(58, 62, 76),
            text: rgb(234, 234, 239),
            muted: rgb(155, 159, 174),
            dim: rgb(104, 109, 126),
            accent: rgb(255, 184, 105),
            success: rgb(119, 224, 194),
            danger: rgb(255, 137, 137),
            code: rgb(158, 199, 255),
            keyword: rgb(198, 160, 246),
        },
        Self {
            name: "tokyo-night",
            bg: rgb(26, 27, 38),
            panel: rgb(36, 40, 59),
            border: rgb(65, 72, 104),
            text: rgb(192, 202, 245),
            muted: rgb(154, 165, 206),
            dim: rgb(86, 95, 137),
            accent: rgb(122, 162, 247),
            success: rgb(158, 206, 106),
            danger: rgb(247, 118, 142),
            code: rgb(125, 207, 255),
            keyword: rgb(187, 154, 247),
        },
        Self {
            name: "catppuccin",
            bg: rgb(30, 30, 46),
            panel: rgb(49, 50, 68),
            border: rgb(69, 71, 90),
            text: rgb(205, 214, 244),
            muted: rgb(166, 173, 200),
            dim: rgb(108, 112, 134),
            accent: rgb(250, 179, 135),
            success: rgb(166, 227, 161),
            danger: rgb(243, 139, 168),
            code: rgb(137, 180, 250),
            keyword: rgb(203, 166, 247),
        },
        Self {
            name: "gruvbox",
            bg: rgb(40, 40, 40),
            panel: rgb(60, 56, 54),
            border: rgb(80, 73, 69),
            text: rgb(235, 219, 178),
            muted: rgb(189, 174, 147),
            dim: rgb(146, 131, 116),
            accent: rgb(250, 189, 47),
            success: rgb(184, 187, 38),
            danger: rgb(251, 73, 52),
            code: rgb(131, 165, 152),
            keyword: rgb(211, 134, 155),
        },
        Self {
            name: "nord",
            bg: rgb(46, 52, 64),
            panel: rgb(59, 66, 82),
            border: rgb(76, 86, 106),
            text: rgb(236, 239, 244),
            muted: rgb(180, 191, 208),
            dim: rgb(118, 130, 152),
            accent: rgb(235, 203, 139),
            success: rgb(163, 190, 140),
            danger: rgb(191, 97, 106),
            code: rgb(136, 192, 208),
            keyword: rgb(180, 142, 173),
        },
        Self {
            name: "dracula",
            bg: rgb(40, 42, 54),
            panel: rgb(52, 55, 70),
            border: rgb(68, 71, 90),
            text: rgb(248, 248, 242),
            muted: rgb(154, 160, 189),
            dim: rgb(98, 114, 164),
            accent: rgb(255, 184, 108),
            success: rgb(80, 250, 123),
            danger: rgb(255, 85, 85),
            code: rgb(139, 233, 253),
            keyword: rgb(255, 121, 198),
        },
        Self {
            name: "one-dark",
            bg: rgb(40, 44, 52),
            panel: rgb(44, 49, 58),
            border: rgb(62, 68, 81),
            text: rgb(171, 178, 191),
            muted: rgb(139, 146, 160),
            dim: rgb(92, 99, 112),
            accent: rgb(229, 192, 123),
            success: rgb(152, 195, 121),
            danger: rgb(224, 108, 117),
            code: rgb(97, 175, 239),
            keyword: rgb(198, 120, 221),
        },
        Self {
            name: "solarized-dark",
            bg: rgb(0, 43, 54),
            panel: rgb(7, 54, 66),
            border: rgb(31, 75, 87),
            text: rgb(238, 232, 213),
            muted: rgb(147, 161, 161),
            dim: rgb(101, 123, 131),
            accent: rgb(181, 137, 0),
            success: rgb(133, 153, 0),
            danger: rgb(220, 50, 47),
            code: rgb(38, 139, 210),
            keyword: rgb(108, 113, 196),
        },
        Self {
            name: "monokai",
            bg: rgb(39, 40, 34),
            panel: rgb(62, 61, 50),
            border: rgb(73, 72, 62),
            text: rgb(248, 248, 242),
            muted: rgb(169, 167, 155),
            dim: rgb(117, 113, 94),
            accent: rgb(230, 219, 116),
            success: rgb(166, 226, 46),
            danger: rgb(249, 38, 114),
            code: rgb(102, 217, 239),
            keyword: rgb(174, 129, 255),
        },
        Self {
            name: "github-dark",
            bg: rgb(13, 17, 23),
            panel: rgb(22, 27, 34),
            border: rgb(48, 54, 61),
            text: rgb(230, 237, 243),
            muted: rgb(139, 148, 158),
            dim: rgb(110, 118, 129),
            accent: rgb(227, 179, 65),
            success: rgb(63, 185, 80),
            danger: rgb(248, 81, 73),
            code: rgb(88, 166, 255),
            keyword: rgb(188, 140, 255),
        },
        Self {
            name: "solarized-light",
            bg: rgb(253, 246, 227),
            panel: rgb(238, 232, 213),
            border: rgb(211, 203, 183),
            text: rgb(7, 54, 66),
            muted: rgb(88, 110, 117),
            dim: rgb(131, 148, 150),
            accent: rgb(143, 101, 0),
            success: rgb(79, 122, 0),
            danger: rgb(192, 43, 43),
            code: rgb(26, 111, 163),
            keyword: rgb(98, 71, 170),
        },
        Self {
            name: "github-light",
            bg: rgb(255, 255, 255),
            panel: rgb(246, 248, 250),
            border: rgb(208, 215, 222),
            text: rgb(31, 35, 40),
            muted: rgb(89, 99, 110),
            dim: rgb(129, 139, 152),
            accent: rgb(154, 103, 0),
            success: rgb(26, 127, 55),
            danger: rgb(207, 34, 46),
            code: rgb(9, 105, 218),
            keyword: rgb(130, 80, 223),
        },
    ];

    pub fn parse(input: &str) -> Result<Self> {
        let normalized = input.trim().to_ascii_lowercase().replace('_', "-");
        let name = match normalized.as_str() {
            "default" | "opencode-dark" => "opencode",
            "tokyo" | "tokyonight" => "tokyo-night",
            "mocha" | "catppuccin-mocha" => "catppuccin",
            "gruvbox-dark" => "gruvbox",
            "onedark" | "one-dark-pro" => "one-dark",
            "solarized" => "solarized-dark",
            "monokai-dark" => "monokai",
            "github" | "github-dark-default" => "github-dark",
            "github-light-default" => "github-light",
            _ => normalized.as_str(),
        };
        Self::ALL
            .iter()
            .copied()
            .find(|theme| theme.name == name)
            .ok_or_else(|| {
                let names = Self::ALL
                    .iter()
                    .map(|theme| theme.name)
                    .collect::<Vec<_>>()
                    .join(", ");
                anyhow::anyhow!("Choose a theme: {names}")
            })
    }
}

#[derive(Clone)]
pub struct ThemeStore {
    path: PathBuf,
}

impl ThemeStore {
    pub fn discover() -> Option<Self> {
        crate::data_dir().map(|dir| Self::at(&dir))
    }

    pub fn at(dir: &Path) -> Self {
        Self {
            path: dir.join("settings.json"),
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

    pub fn load(&self) -> Option<Theme> {
        let entries = self.entries().ok()?;
        Theme::parse(entries.get("theme")?.as_str()?).ok()
    }

    pub fn save(&self, theme: Theme) -> Result<()> {
        let mut entries = self.entries()?;
        entries.insert("theme".to_owned(), json!(theme.name));
        let dir = self.path.parent().context("Invalid settings file path")?;
        fs::create_dir_all(dir)?;
        let mut tmp = NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut tmp, &Value::Object(entries))
            .context("Could not write settings.json")?;
        tmp.write_all(b"\n")?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path)
            .map_err(|error| error.error)
            .context("Could not save settings.json")?;
        Ok(())
    }
}

/// Report invalid command-line or environment overrides. An unreadable
/// saved preference falls back to the default so the terminal can still open.
pub fn resolve(cli: Option<&str>, store: Option<&ThemeStore>) -> Result<Theme> {
    if let Some(name) = cli {
        return Theme::parse(name).context("Invalid --theme");
    }
    if let Some(name) = env::var("CAT_THEME")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return Theme::parse(&name).context("Invalid CAT_THEME");
    }
    if let Some(theme) = store.and_then(ThemeStore::load) {
        return Ok(theme);
    }
    Ok(Theme::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_names_aliases_and_rejects_unknown() -> Result<()> {
        assert_eq!(Theme::parse("TOKYO_NIGHT")?, Theme::parse("tokyo-night")?);
        assert_eq!(Theme::parse("default")?, Theme::default());
        assert_eq!(Theme::parse("OneDark")?, Theme::parse("one-dark")?);
        assert_eq!(Theme::parse("github")?, Theme::parse("github-dark")?);
        let error = Theme::parse("not-a-theme").unwrap_err().to_string();
        assert!(error.contains("Choose a theme") && error.contains("github-light"));
        let mut names = std::collections::HashSet::new();
        assert!(Theme::ALL.len() >= 10);
        assert!(Theme::ALL.iter().all(|theme| names.insert(theme.name)));
        Ok(())
    }

    #[test]
    fn saves_and_loads_without_clobbering_other_settings() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = ThemeStore::at(tmp.path());
        assert_eq!(store.load(), None);
        store.save(Theme::parse("nord")?)?;
        assert_eq!(store.load(), Some(Theme::parse("nord")?));

        let path = tmp.path().join("settings.json");
        let mut settings: Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
        settings["future"] = json!(true);
        fs::write(&path, serde_json::to_string_pretty(&settings)?)?;
        store.save(Theme::parse("dracula")?)?;
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
        assert_eq!(saved["theme"], "dracula");
        assert_eq!(saved["future"], true);
        Ok(())
    }

    #[test]
    fn malformed_settings_are_ignored_on_load_and_not_overwritten() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("settings.json");
        fs::write(&path, "not json")?;
        let store = ThemeStore::at(tmp.path());
        assert_eq!(store.load(), None);
        assert!(store.save(Theme::default()).is_err());
        assert_eq!(fs::read_to_string(&path)?, "not json");
        Ok(())
    }

    #[test]
    fn resolve_prefers_cli_and_falls_back_to_store() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = ThemeStore::at(tmp.path());
        store.save(Theme::parse("gruvbox")?)?;
        assert_eq!(resolve(None, Some(&store))?, Theme::parse("gruvbox")?);
        assert_eq!(
            resolve(Some("monokai"), Some(&store))?,
            Theme::parse("monokai")?
        );
        assert!(resolve(Some("missing"), Some(&store)).is_err());
        Ok(())
    }
}
