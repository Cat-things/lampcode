//! The media models one agent turn may use: every configured, enabled provider whose preset has a
//! `media` block, with its listed models, the catalog's image and video models for it, and its
//! endpoint (key included). Built once per turn by the app, or by hand in tests.

use super::{MediaApi, MediaKind, MediaPrice, MediaProvider, MediaSpec, MediaStore, Polling, build};
use crate::providers::adapters::Endpoint;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct MediaChoice {
    pub provider_id: String,
    pub provider_name: String,
    pub model_id: String,
    pub kind: MediaKind,
    pub api: MediaApi,
    /// Documented list price; `None` when unknown.
    pub price: Option<MediaPrice>,
    pub note: Option<String>,
}

struct Entry {
    name: String,
    spec: MediaSpec,
    endpoint: Endpoint,
}

pub struct MediaSet {
    choices: Vec<MediaChoice>,
    providers: BTreeMap<String, Entry>,
    pub store: Arc<MediaStore>,
    pub polling: Polling,
}

impl MediaSet {
    pub fn new(store: Arc<MediaStore>, polling: Polling) -> Self {
        Self {
            choices: Vec::new(),
            providers: BTreeMap::new(),
            store,
            polling,
        }
    }

    /// Add a provider. `catalog` lists the model ids the catalog says make images or video; they
    /// join the preset's own list (which wins, since it carries prices) for the kinds the preset
    /// has an API for.
    pub fn add_provider(
        &mut self,
        id: &str,
        name: &str,
        spec: MediaSpec,
        endpoint: Endpoint,
        catalog: &[(String, MediaKind)],
    ) {
        let mut seen = std::collections::HashSet::new();
        for m in &spec.models {
            if let Some(api) = spec.api(m.kind)
                && seen.insert((m.id.clone(), m.kind))
            {
                self.choices.push(MediaChoice {
                    provider_id: id.into(),
                    provider_name: name.into(),
                    model_id: m.id.clone(),
                    kind: m.kind,
                    api,
                    price: m.price,
                    note: m.note.clone(),
                });
            }
        }
        for (model, kind) in catalog {
            if let Some(api) = spec.api(*kind)
                && seen.insert((model.clone(), *kind))
            {
                self.choices.push(MediaChoice {
                    provider_id: id.into(),
                    provider_name: name.into(),
                    model_id: model.clone(),
                    kind: *kind,
                    api,
                    price: None,
                    note: None,
                });
            }
        }
        self.providers.insert(
            id.into(),
            Entry {
                name: name.into(),
                spec,
                endpoint,
            },
        );
    }

    pub fn choices(&self, kind: MediaKind) -> impl Iterator<Item = &MediaChoice> {
        self.choices.iter().filter(move |c| c.kind == kind)
    }

    /// Providers that take any model id for this kind.
    fn open_providers(&self, kind: MediaKind) -> impl Iterator<Item = (&String, &Entry)> {
        self.providers
            .iter()
            .filter(move |(_, e)| e.spec.any_model && e.spec.api(kind).is_some())
    }

    pub fn available(&self, kind: MediaKind) -> bool {
        self.choices(kind).next().is_some() || self.open_providers(kind).next().is_some()
    }

    /// The model the agent named, or why it can't be used.
    pub fn resolve(&self, provider_id: &str, model_id: &str, kind: MediaKind) -> Result<MediaChoice, String> {
        if let Some(c) = self
            .choices(kind)
            .find(|c| c.provider_id == provider_id && c.model_id == model_id)
        {
            return Ok(c.clone());
        }
        let Some(entry) = self.providers.get(provider_id) else {
            return Err(format!(
                "`{provider_id}` is not a configured provider that makes {}s. {}",
                kind.noun(),
                self.list_hint(kind)
            ));
        };
        let Some(api) = entry.spec.api(kind) else {
            return Err(format!(
                "{} does not make {}s. {}",
                entry.name,
                kind.noun(),
                self.list_hint(kind)
            ));
        };
        if !entry.spec.any_model {
            return Err(format!(
                "{} has no {} model `{model_id}`. {}",
                entry.name,
                kind.noun(),
                self.list_hint(kind)
            ));
        }
        if model_id.trim().is_empty() {
            return Err("name a model".into());
        }
        Ok(MediaChoice {
            provider_id: provider_id.into(),
            provider_name: entry.name.clone(),
            model_id: model_id.trim().into(),
            kind,
            api,
            price: None,
            note: None,
        })
    }

    fn list_hint(&self, kind: MediaKind) -> String {
        let models: Vec<String> = self
            .choices(kind)
            .map(|c| format!("{} / {}", c.provider_id, c.model_id))
            .collect();
        if models.is_empty() {
            "See the tool description for what is available.".into()
        } else {
            format!("Available: {}.", models.join(", "))
        }
    }

    pub fn provider(&self, choice: &MediaChoice) -> Result<Box<dyn MediaProvider>, String> {
        let entry = self
            .providers
            .get(&choice.provider_id)
            .ok_or_else(|| format!("{} is not configured", choice.provider_id))?;
        Ok(build(entry.endpoint.clone(), choice.api, self.polling))
    }

    /// Whether the chosen provider passes model-specific input fields through.
    pub fn takes_options(&self, choice: &MediaChoice) -> bool {
        choice.api.takes_options()
    }

    /// The model list for the tool description.
    pub fn describe(&self, kind: MediaKind) -> String {
        let mut lines: Vec<String> = self
            .choices(kind)
            .map(|c| {
                let price = match c.price {
                    Some(p) => format!(
                        "${} per {}{}",
                        p.usd,
                        match p.per {
                            super::PriceUnit::Image => "image",
                            super::PriceUnit::Second => "second",
                        },
                        c.note.as_deref().map(|n| format!(" ({n})")).unwrap_or_default()
                    ),
                    None => "price unknown".into(),
                };
                format!("- provider `{}`, model `{}`: {price}", c.provider_id, c.model_id)
            })
            .collect();
        for (id, e) in self.open_providers(kind) {
            let what = match e.spec.api(kind) {
                Some(MediaApi::FalQueue) => {
                    "any fal endpoint id (e.g. `owner/app/path`); pass its input fields in `options`"
                }
                Some(MediaApi::Replicate) => {
                    "any official Replicate model (`owner/name`); pass its input fields in `options`"
                }
                _ => "any of its image or video model ids",
            };
            lines.push(format!("- provider `{id}` ({}): {what}, price unknown", e.name));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{MediaModelSpec, PriceUnit};
    use crate::providers::preset::parse_preset;
    use crate::security::net::{Allowlist, GuardedClient};

    fn endpoint() -> Endpoint {
        let p = parse_preset(
            "p.json",
            r#"{"id":"p","name":"P","icon":"x","protocol":"openai_chat","base_url":"https://p.example.com/v1",
            "docs_url":"https://example.com","checked":"2026-12-19","free_tier":"none","region":"US"}"#,
        )
        .unwrap();
        Endpoint {
            base_url: p.base_url.clone(),
            preset: Arc::new(p),
            key: None,
            client: GuardedClient::new(Allowlist::new()),
        }
    }

    fn set() -> MediaSet {
        let dir = std::env::temp_dir().join("lampcode-media-set-test");
        let mut s = MediaSet::new(Arc::new(MediaStore::new(dir)), Polling::default());
        s.add_provider(
            "meta",
            "Meta",
            MediaSpec {
                image: Some(MediaApi::OpenaiImages),
                video: Some(MediaApi::MetaVideos),
                models: vec![MediaModelSpec {
                    id: "muse-image-2.0".into(),
                    kind: MediaKind::Image,
                    price: Some(MediaPrice {
                        usd: 0.01,
                        per: PriceUnit::Image,
                    }),
                    note: None,
                }],
                any_model: false,
            },
            endpoint(),
            &[],
        );
        s.add_provider(
            "fal",
            "fal",
            MediaSpec {
                image: Some(MediaApi::FalQueue),
                video: Some(MediaApi::FalQueue),
                models: vec![],
                any_model: true,
            },
            endpoint(),
            &[],
        );
        s.add_provider(
            "openai",
            "OpenAI",
            MediaSpec {
                image: Some(MediaApi::OpenaiImages),
                ..Default::default()
            },
            endpoint(),
            &[
                ("gpt-image-x".into(), MediaKind::Image),
                ("some-video".into(), MediaKind::Video),
            ],
        );
        s
    }

    #[test]
    fn listed_models_resolve_with_their_price() {
        let c = set().resolve("meta", "muse-image-2.0", MediaKind::Image).unwrap();
        assert_eq!(c.price.unwrap().usd, 0.01);
    }

    #[test]
    fn unknown_models_are_refused_unless_the_provider_is_open() {
        let s = set();
        assert!(s.resolve("meta", "other", MediaKind::Image).is_err());
        assert!(s.resolve("nope", "x", MediaKind::Image).is_err());
        let fal = s.resolve("fal", "fal-ai/flux/dev", MediaKind::Image).unwrap();
        assert_eq!(fal.price, None);
        assert_eq!(fal.api, MediaApi::FalQueue);
    }

    #[test]
    fn catalog_models_join_only_for_kinds_the_preset_supports() {
        let s = set();
        assert!(s.resolve("openai", "gpt-image-x", MediaKind::Image).is_ok());
        assert!(s.resolve("openai", "some-video", MediaKind::Video).is_err());
        assert!(s.describe(MediaKind::Image).contains("gpt-image-x"));
        assert!(!s.describe(MediaKind::Video).contains("some-video"));
    }

    #[test]
    fn description_lists_prices_and_open_providers() {
        let d = set().describe(MediaKind::Image);
        assert!(d.contains("$0.01 per image"), "{d}");
        assert!(d.contains("provider `fal`"), "{d}");
        assert!(d.contains("price unknown"), "{d}");
    }
}
