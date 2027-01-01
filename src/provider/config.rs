//! Select a model service, API root, credentials and model ID together.
//! Explicit choices take precedence over automatic detection at startup.

use std::env;

use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use reqwest::Url;

const OPENAI: &str = "https://api.openai.com/v1";
const GEMINI: &str = "https://generativelanguage.googleapis.com/v1beta/openai";
const OPENROUTER: &str = "https://openrouter.ai/api/v1";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, ValueEnum)]
pub enum Service {
    #[value(name = "openai")]
    OpenAI,
    #[value(alias = "google")]
    Gemini,
    #[value(name = "openrouter", alias = "open-router")]
    OpenRouter,
    Custom,
}

impl Service {
    pub const ALL: [Self; 4] = [Self::Gemini, Self::OpenRouter, Self::OpenAI, Self::Custom];

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAI => "OpenAI",
            Self::Gemini => "Gemini",
            Self::OpenRouter => "OpenRouter",
            Self::Custom => "Custom",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::OpenAI => "openai",
            Self::Gemini => "gemini",
            Self::OpenRouter => "openrouter",
            Self::Custom => "custom",
        }
    }

    pub fn parse(input: &str) -> Result<Self> {
        Self::from_str(input, true)
            .map_err(|_| anyhow::anyhow!("Choose gemini, openrouter, openai, or custom"))
    }

    pub fn key_name(self) -> &'static str {
        match self {
            Self::Gemini => "GEMINI_API_KEY",
            Self::OpenRouter => "OPENROUTER_API_KEY",
            Self::OpenAI => "OPENAI_API_KEY",
            Self::Custom => "CAT_API_KEY",
        }
    }

    pub fn presets(self) -> &'static [&'static str] {
        match self {
            Self::Gemini => &["gemini-flash-latest", "gemini-helium", "gemini-4-neon"],
            Self::OpenRouter => &["openrouter/free", "openrouter/auto"],
            Self::OpenAI => &["gpt-4o-mini", "gpt-4.1-mini", "gpt-4.1"],
            Self::Custom => &[],
        }
    }

    pub fn default_model(self) -> String {
        self.presets().first().unwrap_or(&"gpt-4o-mini").to_string()
    }

    fn key(self, get: &impl Fn(&str) -> Option<String>) -> Option<String> {
        match self {
            Self::Gemini => get("GEMINI_API_KEY").or_else(|| get("GOOGLE_API_KEY")),
            Self::OpenRouter => get("OPENROUTER_API_KEY"),
            Self::OpenAI if get("CAT_BASE_URL").is_none() => {
                get("CAT_API_KEY").or_else(|| get("OPENAI_API_KEY"))
            }
            Self::OpenAI => get("OPENAI_API_KEY"),
            Self::Custom => get("CAT_API_KEY"),
        }
    }

    pub(super) fn configured_with(
        self,
        get: impl Fn(&str) -> Option<String>,
        stored: impl Fn(Service, &Url) -> Option<String>,
    ) -> bool {
        let Ok(base) = base_url(self, &get) else {
            return false;
        };
        self == Self::Custom || self.key(&get).is_some() || stored(self, &base).is_some()
    }
}

pub(super) fn setting(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub const MAX_MODEL_BYTES: usize = 512;

pub fn valid_model(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_MODEL_BYTES
        && !id.contains(char::is_whitespace)
        && !id.contains(char::is_control)
}

pub(super) struct Config {
    pub service: Service,
    pub base: Url,
    pub key: Option<String>,
    pub model: String,
}

impl Config {
    #[cfg(test)]
    pub fn load(
        service: Option<Service>,
        model: Option<String>,
        get: impl Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        Self::load_with(service, model, get, |_, _| None)
    }

    /// Accept lookup functions so tests can exercise provider precedence
    /// without changing process-wide variables or touching real credentials.
    pub fn load_with(
        service: Option<Service>,
        model: Option<String>,
        get: impl Fn(&str) -> Option<String>,
        stored: impl Fn(Service, &Url) -> Option<String>,
    ) -> Result<Self> {
        let service = if let Some(explicit) = service {
            explicit
        } else if let Some(name) = get("CAT_PROVIDER") {
            Service::parse(&name).context("Invalid CAT_PROVIDER")?
        } else if get("CAT_BASE_URL").is_some() {
            Service::Custom
        } else if get("OPENAI_BASE_URL").is_some() || Service::OpenAI.key(&get).is_some() {
            Service::OpenAI
        } else if get("GEMINI_API_KEY").is_some() {
            Service::Gemini
        } else if get("OPENROUTER_API_KEY").is_some() {
            Service::OpenRouter
        } else if stored_configured(Service::OpenAI, &get, &stored) {
            Service::OpenAI
        } else if stored_configured(Service::Gemini, &get, &stored) {
            Service::Gemini
        } else if stored_configured(Service::OpenRouter, &get, &stored) {
            Service::OpenRouter
        } else if get("GOOGLE_API_KEY").is_some() {
            // The general Google alias must not displace an existing provider.
            Service::Gemini
        } else {
            Service::OpenAI
        };
        // A provider selection binds credentials and an API root together. In
        // particular, custom roots never receive another service's key.
        let base = base_url(service, &get)?;
        let model = model
            .or_else(|| get("CAT_MODEL"))
            .unwrap_or_else(|| service.default_model());
        if !valid_model(&model) {
            bail!("Enter a model ID without spaces");
        }
        let key = service.key(&get).or_else(|| stored(service, &base));
        Ok(Self {
            service,
            base,
            model,
            key,
        })
    }
}

fn base_url(service: Service, get: &impl Fn(&str) -> Option<String>) -> Result<Url> {
    let root = match service {
        Service::Gemini => GEMINI.into(),
        Service::OpenRouter => OPENROUTER.into(),
        Service::OpenAI => get("OPENAI_BASE_URL").unwrap_or_else(|| OPENAI.into()),
        Service::Custom => {
            get("CAT_BASE_URL").context("Set CAT_BASE_URL to use a custom server")?
        }
    };
    let base =
        Url::parse(&root).context("Expected a base URL such as http://localhost:11434/v1")?;
    ensure!(
        matches!(base.scheme(), "http" | "https")
            && base.has_host()
            && base.username().is_empty()
            && base.password().is_none()
            && base.query().is_none()
            && base.fragment().is_none(),
        "Use an HTTP(S) base URL without credentials, query or fragment"
    );
    // URL joining replaces the last path segment unless the base ends in
    // a slash. Preserve prefixes such as /v1 when appending chat/completions.
    Ok(Url::parse(&format!(
        "{}/",
        base.as_str().trim_end_matches('/')
    ))?)
}

fn stored_configured(
    service: Service,
    get: &impl Fn(&str) -> Option<String>,
    stored: &impl Fn(Service, &Url) -> Option<String>,
) -> bool {
    base_url(service, get)
        .ok()
        .and_then(|base| stored(service, &base))
        .is_some()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn load(pairs: &[(&str, &str)]) -> Result<Config> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        Config::load(None, None, |key| map.get(key).cloned())
    }

    #[test]
    fn custom_base_only_binds_custom_key_and_requires_base_url() -> Result<()> {
        let config = load(&[
            ("CAT_BASE_URL", "http://localhost:11434/v1"),
            ("CAT_API_KEY", "custom"),
            ("OPENAI_API_KEY", "openai"),
        ])?;
        assert_eq!(config.service, Service::Custom);
        assert_eq!(config.base.as_str(), "http://localhost:11434/v1/");
        assert_eq!(config.key.as_deref(), Some("custom"));
        assert_eq!(config.model, "gpt-4o-mini");

        let isolated = load(&[
            ("CAT_BASE_URL", "http://localhost:11434/v1"),
            ("OPENAI_API_KEY", "openai"),
        ])?;
        assert_eq!(isolated.key, None);
        assert!(load(&[("CAT_PROVIDER", "custom")]).is_err());
        Ok(())
    }

    #[test]
    fn switching_to_custom_uses_its_own_default() -> Result<()> {
        let get = |name: &str| match name {
            "CAT_BASE_URL" => Some("http://localhost:11434/v1".to_owned()),
            "CAT_MODEL" => Some("startup-only".to_owned()),
            _ => None,
        };
        let custom = Service::Custom;
        assert_eq!(Config::load(Some(custom), None, get)?.model, "startup-only");
        let switched = Config::load(Some(custom), Some(custom.default_model()), get)?;
        assert_eq!(switched.model, "gpt-4o-mini");
        Ok(())
    }

    #[test]
    fn explicit_provider_and_environment_selection() -> Result<()> {
        let map: HashMap<&str, &str> = [
            ("CAT_PROVIDER", "gemini"),
            ("GOOGLE_API_KEY", "google"),
            ("OPENAI_API_KEY", "openai"),
        ]
        .into_iter()
        .collect();
        let gemini = Config::load(None, None, |key| map.get(key).map(|s| (*s).to_owned()))?;
        assert_eq!(gemini.service, Service::Gemini);
        assert_eq!(
            gemini.base.host_str(),
            Some("generativelanguage.googleapis.com")
        );
        assert_eq!(gemini.key.as_deref(), Some("google"));
        assert_eq!(gemini.model, Service::Gemini.presets()[0]);

        let explicit = Config::load(Some(Service::OpenAI), Some("chosen".into()), |key| {
            map.get(key).map(|s| (*s).to_owned())
        })?;
        assert_eq!(explicit.service, Service::OpenAI);
        assert_eq!(explicit.base.host_str(), Some("api.openai.com"));
        assert_eq!(explicit.key.as_deref(), Some("openai"));
        assert_eq!(explicit.model, "chosen");
        Ok(())
    }

    #[test]
    fn google_key_is_a_fallback_after_service_specific_configuration() -> Result<()> {
        let google = load(&[("GOOGLE_API_KEY", "alias")])?;
        assert_eq!(google.service, Service::Gemini);
        assert_eq!(google.key.as_deref(), Some("alias"));
        let router = load(&[
            ("GOOGLE_API_KEY", "alias"),
            ("OPENROUTER_API_KEY", "router"),
        ])?;
        assert_eq!(router.service, Service::OpenRouter);
        let saved = Config::load_with(
            None,
            None,
            |name| (name == "GOOGLE_API_KEY").then(|| "alias".into()),
            |service, _| (service == Service::OpenAI).then(|| "saved".into()),
        )?;
        assert_eq!(saved.service, Service::OpenAI);
        Ok(())
    }

    #[test]
    fn provider_detection_order_and_validation() -> Result<()> {
        let detected = load(&[
            ("OPENAI_BASE_URL", "http://localhost:4000/v1"),
            ("OPENROUTER_API_KEY", "router"),
        ])?;
        assert_eq!(detected.service, Service::OpenAI);
        assert_eq!(detected.base.as_str(), "http://localhost:4000/v1/");
        assert_eq!(
            load(&[("OPENROUTER_API_KEY", "router")])?.service,
            Service::OpenRouter
        );
        assert_eq!(
            Service::parse("google")?,
            Service::Gemini,
            "provider names accept documented aliases"
        );
        assert!(load(&[("CAT_PROVIDER", "unknown")]).is_err());
        assert!(load(&[("CAT_BASE_URL", "http://user:pass@localhost/v1")]).is_err());
        assert!(load(&[("CAT_BASE_URL", "http://localhost/v1?x=1")]).is_err());
        assert!(
            load(&[
                ("CAT_BASE_URL", "http://localhost/v1"),
                ("CAT_MODEL", "a b")
            ])
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn stored_keys_select_a_provider_and_environment_wins() -> Result<()> {
        fn stored(service: Service, base: &Url) -> Option<String> {
            match (service, base.as_str()) {
                (Service::Gemini, "https://generativelanguage.googleapis.com/v1beta/openai/") => {
                    Some("stored-gemini".into())
                }
                (Service::Custom, "http://localhost:11434/v1/") => Some("stored-custom".into()),
                _ => None,
            }
        }

        let config = Config::load_with(None, None, |_| None, stored)?;
        assert_eq!(config.service, Service::Gemini);
        assert_eq!(config.key.as_deref(), Some("stored-gemini"));

        let env: HashMap<&str, &str> = [("OPENROUTER_API_KEY", "env-router")].into();
        let config = Config::load_with(
            None,
            None,
            |key| env.get(key).map(|value| (*value).to_owned()),
            stored,
        )?;
        assert_eq!(config.service, Service::OpenRouter);
        assert_eq!(config.key.as_deref(), Some("env-router"));

        let custom: HashMap<&str, &str> = [("CAT_BASE_URL", "http://localhost:11434/v1")].into();
        let config = Config::load_with(
            None,
            None,
            |key| custom.get(key).map(|value| (*value).to_owned()),
            stored,
        )?;
        assert_eq!(config.service, Service::Custom);
        assert_eq!(config.key.as_deref(), Some("stored-custom"));

        let other_custom: HashMap<&str, &str> =
            [("CAT_BASE_URL", "http://localhost:9999/v1")].into();
        let config = Config::load_with(
            None,
            None,
            |key| other_custom.get(key).map(|value| (*value).to_owned()),
            stored,
        )?;
        assert_eq!(config.service, Service::Custom);
        assert_eq!(
            config.key, None,
            "stored custom keys stay bound to their base"
        );
        Ok(())
    }
}
