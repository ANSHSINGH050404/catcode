use std::future::pending;

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use futures_util::future::BoxFuture;

use super::App;
use crate::{
    provider::{MAX_MODEL_BYTES, Model, Provider, Service, valid_model},
    theme::Theme,
};

const COMMANDS: &[(&str, &str)] = &[
    ("/provider", "Gemini, OpenRouter, OpenAI or custom"),
    ("/model", "Choose a model for this provider"),
    ("/theme", "Switch the color theme"),
    ("/connect", "Save an API key for the current provider"),
    ("/new", "Start a new conversation"),
    ("/resume", "Open the last saved conversation"),
    ("/plan", "Explore in read-only mode"),
    ("/build", "Allow changes after review"),
    ("/help", "Show keyboard shortcuts"),
    ("/quit", "Exit cat"),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Menu {
    Commands,
    Providers,
    Models,
    Themes,
}

impl Menu {
    fn parse(input: &str) -> Option<(Self, &str)> {
        let input = input.strip_prefix('/')?;
        if input.contains('\n') {
            return None;
        }
        match input.split_once(' ') {
            Some((name, query)) if name.eq_ignore_ascii_case("provider") => {
                Some((Self::Providers, query.trim()))
            }
            Some((name, query)) if name.eq_ignore_ascii_case("theme") => {
                Some((Self::Themes, query.trim()))
            }
            Some(_) => None,
            None => Some((Self::Commands, input)),
        }
    }
}

fn merge_tools(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), _) | (_, Some(false)) => Some(false),
        (None, None) => None,
    }
}

pub(super) struct Item {
    pub label: String,
    pub detail: String,
}

pub(super) struct Picker {
    pub menu: Menu,
    pub selected: usize,
    pub items: Vec<Item>,
    pub query: String,
    pub invalid_query: bool,
    pub selection_pending_draw: bool,
    models: Vec<Model>,
    pub request: Option<BoxFuture<'static, Result<Vec<Model>>>>,
    pub failed: bool,
    pub service: Service,
}

fn merge_model(models: &mut Vec<Model>, incoming: Model) {
    if let Some(existing) = models.iter_mut().find(|model| model.id == incoming.id) {
        existing.tools = merge_tools(existing.tools, incoming.tools);
    } else if !incoming.id.is_empty() {
        models.push(incoming);
    }
}

impl Picker {
    fn new(menu: Menu, provider: &Provider) -> Self {
        Self {
            menu,
            selected: 0,
            items: Vec::new(),
            query: String::new(),
            invalid_query: false,
            selection_pending_draw: false,
            models: Vec::new(),
            request: None,
            failed: false,
            service: provider.service,
        }
    }

    fn models(provider: &Provider, cached: Option<Vec<Model>>) -> Self {
        let mut models = Vec::new();
        if let Some(cached) = cached {
            for model in cached {
                merge_model(&mut models, model);
            }
        } else {
            for id in provider.service.presets() {
                merge_model(
                    &mut models,
                    Model {
                        id: (*id).to_owned(),
                        tools: None,
                    },
                );
            }
        }
        merge_model(
            &mut models,
            Model {
                id: provider.model.clone(),
                tools: None,
            },
        );
        let mut picker = Self::new(Menu::Models, provider);
        picker.models = models;
        picker.filter_models(provider);
        picker
    }

    fn refresh(&mut self, query: &str, provider: &Provider, saved: &[Provider], theme: Theme) {
        self.selected = 0;
        self.items.clear();
        let lower = query.to_ascii_lowercase();
        match self.menu {
            Menu::Commands => {
                for &(name, detail) in COMMANDS {
                    if name[1..].starts_with(&lower)
                        || (name == "/quit" && "exit".starts_with(&lower))
                    {
                        self.items.push(Item {
                            label: name.into(),
                            detail: detail.into(),
                        });
                    }
                }
            }
            Menu::Providers => {
                for service in Service::ALL {
                    let name = service.name();
                    if !name.to_ascii_lowercase().contains(&lower)
                        && Service::parse(query).ok() != Some(service)
                    {
                        continue;
                    }
                    let detail = if provider.service == service {
                        "Current"
                    } else if saved.iter().any(|p| p.service == service && p.ready())
                        || provider.service_configured(service)
                    {
                        "Configured"
                    } else if service == Service::Custom {
                        "Set CAT_BASE_URL"
                    } else {
                        "Use /connect"
                    };
                    self.items.push(Item {
                        label: name.into(),
                        detail: detail.into(),
                    });
                }
            }
            Menu::Models => self.filter_models(provider),
            Menu::Themes => {
                for option in Theme::ALL {
                    if !option.name.contains(&lower) {
                        continue;
                    }
                    self.items.push(Item {
                        label: option.name.into(),
                        detail: if *option == theme {
                            "Current".into()
                        } else {
                            String::new()
                        },
                    });
                }
            }
        }
    }

    pub(super) fn filter_models(&mut self, provider: &Provider) {
        self.selected = 0;
        if !self.models.iter().any(|model| model.id == provider.model) {
            self.models.push(Model {
                id: provider.model.clone(),
                tools: None,
            });
        }
        let lower = self.query.to_ascii_lowercase();
        let mut indices: Vec<usize> = (0..self.models.len())
            .filter(|&index| self.models[index].id.to_ascii_lowercase().contains(&lower))
            .collect();
        let current = provider.model.clone();
        indices.sort_by(|&a, &b| {
            let left = &self.models[a];
            let right = &self.models[b];
            let left_disabled = left.tools == Some(false);
            let right_disabled = right.tools == Some(false);
            let left_current = left.id == current;
            let right_current = right.id == current;
            right_current
                .cmp(&left_current)
                .then_with(|| left_disabled.cmp(&right_disabled))
                .then_with(|| {
                    left.id
                        .to_ascii_lowercase()
                        .cmp(&right.id.to_ascii_lowercase())
                })
                .then_with(|| left.id.cmp(&right.id))
        });
        self.items.clear();
        for index in indices {
            let model = &self.models[index];
            let mut detail = Vec::new();
            if model.id == current {
                detail.push("Current");
            }
            if model.tools == Some(false) {
                detail.push("no tools");
            }
            self.items.push(Item {
                label: model.id.clone(),
                detail: detail.join(" · "),
            });
        }
        if valid_model(&self.query) && !self.items.iter().any(|item| item.label == self.query) {
            self.items.push(Item {
                label: self.query.clone(),
                detail: "Use exact ID".into(),
            });
        }
    }

    fn completion(&self) -> Option<String> {
        let label = &self.items.get(self.selected)?.label;
        Some(match self.menu {
            Menu::Commands if matches!(label.as_str(), "/model" | "/provider" | "/theme") => {
                format!("{label} ")
            }
            Menu::Commands => label.clone(),
            Menu::Providers => format!("/provider {}", label.to_ascii_lowercase()),
            Menu::Models => label.clone(),
            Menu::Themes => format!("/theme {}", label),
        })
    }

    pub fn navigate(&mut self, code: KeyCode) -> bool {
        let n = self.items.len().max(1);
        self.selected = match code {
            KeyCode::Up | KeyCode::BackTab => (self.selected + n - 1) % n,
            KeyCode::Down => (self.selected + 1) % n,
            KeyCode::PageUp => self.selected.saturating_sub(8),
            KeyCode::PageDown => (self.selected + 8).min(n - 1),
            _ => return false,
        };
        true
    }
}

// A key never enters the prompt editor, history, command arguments or session.
#[derive(Default)]
pub(super) struct KeyInput {
    value: String,
    pub invalid: bool,
}

impl KeyInput {
    pub fn len(&self) -> usize {
        self.value.len()
    }

    pub fn insert(&mut self, text: &str) {
        if text.bytes().all(|b| b.is_ascii_graphic()) && self.value.len() + text.len() <= 4096 {
            self.value.push_str(text);
            self.invalid = false;
        } else {
            self.invalid = true;
        }
    }
}

impl App {
    pub(super) fn paste(&mut self, text: &str) {
        if let Some(input) = &mut self.key_input {
            input.insert(text.trim());
        } else if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.menu == Menu::Models)
        {
            let cleaned = text.trim();
            if !cleaned.is_empty()
                && let Some(picker) = &mut self.picker
            {
                picker.invalid_query =
                    cleaned.len() > MAX_MODEL_BYTES - picker.query.len() || !valid_model(cleaned);
                if !picker.invalid_query {
                    picker.query.push_str(cleaned);
                    self.refilter_models();
                }
            }
        } else {
            self.editor.insert(text);
            self.refresh_picker();
        }
    }

    pub(super) fn fill(&mut self, text: &str) {
        self.editor.take();
        self.paste(text);
    }

    pub(super) fn refresh_picker(&mut self) {
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.menu == Menu::Models)
        {
            return;
        }
        let Some((menu, query)) = Menu::parse(&self.editor.text) else {
            self.picker = None;
            return;
        };
        if !self.picker.as_ref().is_some_and(|p| p.menu == menu) {
            self.picker = Some(Picker::new(menu, &self.agent.provider));
        }
        if let Some(picker) = &mut self.picker {
            picker.refresh(
                query,
                &self.agent.provider,
                &self.saved_providers,
                self.theme,
            );
        }
    }

    fn refilter_models(&mut self) {
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.menu == Menu::Models)
            && let Some(picker) = &mut self.picker
        {
            picker.filter_models(&self.agent.provider);
        }
    }

    pub(super) fn open_model_picker(&mut self) {
        self.editor.take();
        let service = self.agent.provider.service;
        let cached = self.model_cache.get(&service).cloned();
        let has_cache = cached.is_some();
        let mut picker = Picker::models(&self.agent.provider, cached);
        if !has_cache && self.agent.provider.ready() {
            let provider = self.agent.provider.clone();
            picker.request = Some(Box::pin(async move { provider.models().await }));
        }
        self.picker = Some(picker);
    }

    // The request belongs to this dialog. Closing it drops the future, so a
    // late response cannot populate the list for another provider.
    pub(super) async fn model_list(picker: &mut Option<Picker>) -> Result<Vec<Model>> {
        match picker.as_mut().and_then(|p| p.request.as_mut()) {
            Some(request) => request.await,
            None => pending().await,
        }
    }

    pub(super) fn listed_models(&mut self, result: Result<Vec<Model>>) {
        let current = self.agent.provider.model.clone();
        let Some(picker) = &mut self.picker else {
            return;
        };
        if picker.menu != Menu::Models {
            return;
        }
        let previous = picker.items.get(picker.selected).map(|i| i.label.clone());
        let service = picker.service;
        picker.request = None;
        match result {
            Ok(models) => {
                let mut options = Vec::with_capacity(models.len());
                for model in models {
                    merge_model(&mut options, model);
                }
                self.model_cache.insert(service, options.clone());
                merge_model(
                    &mut options,
                    Model {
                        id: current,
                        tools: None,
                    },
                );
                picker.models = options;
                picker.failed = false;
            }
            Err(_) => picker.failed = true,
        }
        let provider = &self.agent.provider;
        picker.filter_models(provider);
        if let Some(label) = previous {
            if let Some(index) = picker.items.iter().position(|item| item.label == label) {
                picker.selected = index;
            } else {
                // A key queued for a disappearing preset must not silently
                // accept a different model before the next frame.
                picker.selection_pending_draw = true;
            }
        }
    }

    pub(super) fn complete(&mut self) {
        if let Some(completion) = self.picker.as_ref().and_then(Picker::completion) {
            self.fill(&completion);
        }
    }

    pub(super) fn switch_provider(&mut self, name: &str) -> Result<()> {
        let service = Service::parse(name)?;
        if self.agent.provider.service != service {
            let next = if let Some(i) = self
                .saved_providers
                .iter()
                .position(|p| p.service == service)
            {
                self.saved_providers.swap_remove(i)
            } else {
                // CAT_MODEL describes the startup provider only.
                Provider::new(Some(service), Some(service.default_model()))?
            };
            self.saved_providers
                .push(std::mem::replace(&mut self.agent.provider, next));
        }
        if self.agent.provider.ready() {
            let message = format!(
                "{} · {} · /model to change",
                service.name(),
                self.agent.provider.model
            );
            self.notify(message);
            if !self.decided_providers.contains(&service) {
                self.open_model_picker();
            }
        } else {
            self.notify(format!(
                "{} · Enter {} to connect",
                service.name(),
                service.key_name()
            ));
            self.key_input = Some(KeyInput::default());
        }
        Ok(())
    }

    pub(super) fn connection_key(&mut self, key: KeyEvent) {
        let Some(input) = &mut self.key_input else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc | KeyCode::Char('c') if ctrl || key.code == KeyCode::Esc => {
                self.key_input = None
            }
            KeyCode::Char('u') if ctrl => *input = KeyInput::default(),
            KeyCode::Backspace => {
                input.value.pop();
                input.invalid = false;
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press && key.modifiers.is_empty() => {
                if input.invalid || self.agent.provider.set_key(&input.value).is_err() {
                    input.invalid = true;
                } else {
                    self.key_input = None;
                    let service = self.agent.provider.service;
                    self.model_cache.remove(&service);
                    if let Err(error) = self.agent.provider.save_key() {
                        self.notify_error(format!(
                            "{} key set for this session · Could not save: {error:#}",
                            service.name()
                        ));
                    } else {
                        self.notify(format!(
                            "{} key saved · /model to choose a model",
                            service.name()
                        ));
                    }
                    if !self.decided_providers.contains(&service) {
                        self.open_model_picker();
                    }
                }
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                input.insert(&c.to_string())
            }
            _ => (),
        }
    }

    pub(super) fn model_picker_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let press = key.kind == KeyEventKind::Press;
        let mut changed = false;
        let mut close = false;
        {
            let Some(picker) = &mut self.picker else {
                return;
            };
            if picker.menu != Menu::Models {
                return;
            }
            if picker.navigate(key.code) {
                return;
            }
            match key.code {
                KeyCode::Esc => close = true,
                KeyCode::Char('c') if ctrl => close = true,
                KeyCode::Char('u') if ctrl => {
                    picker.invalid_query = false;
                    if !picker.query.is_empty() {
                        picker.query.clear();
                        changed = true;
                    }
                }
                KeyCode::Backspace if picker.invalid_query => picker.invalid_query = false,
                KeyCode::Backspace => {
                    if picker.query.pop().is_some() {
                        changed = true;
                    }
                }
                KeyCode::Enter | KeyCode::Tab if key.modifiers.is_empty() && press => {
                    if picker.invalid_query || picker.selection_pending_draw {
                        return;
                    }
                    if let Some(item) = picker.items.get(picker.selected) {
                        let model = item.label.clone();
                        self.agent.provider.model = model;
                        self.decided_providers.insert(self.agent.provider.service);
                        self.picker = None;
                    }
                    return;
                }
                KeyCode::Char(c) if !ctrl && !alt && !c.is_control() && !c.is_whitespace() => {
                    picker.invalid_query = picker.query.len() + c.len_utf8() > MAX_MODEL_BYTES;
                    if picker.invalid_query {
                        return;
                    }
                    picker.query.push(c);
                    changed = true;
                }
                _ => (),
            }
        }
        if close {
            self.picker = None;
            let service = self.agent.provider.service;
            self.decided_providers.insert(service);
        } else if changed {
            self.refilter_models();
        }
    }
}
