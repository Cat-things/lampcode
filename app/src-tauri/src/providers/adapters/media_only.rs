//! Providers that only generate images or video (fal, Replicate). They have no chat API: a chat
//! request is refused, and the model list is the preset's own media models, labelled with their
//! output so the picker never offers them for text.

use super::Endpoint;
use crate::providers::{ChatRequest, EventStream, ModelInfo, Provider, ProviderError};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

pub struct MediaOnly(pub Endpoint);

pub fn models(endpoint: &Endpoint) -> Vec<ModelInfo> {
    endpoint
        .preset
        .media
        .iter()
        .flat_map(|m| &m.models)
        .map(|m| ModelInfo {
            id: m.id.clone(),
            output_modalities: Some(vec![m.kind.noun().to_string()]),
            ..Default::default()
        })
        .collect()
}

#[async_trait]
impl Provider for MediaOnly {
    async fn chat_stream(&self, _req: ChatRequest, _cancel: CancellationToken) -> Result<EventStream, ProviderError> {
        Err(ProviderError::BadRequest(format!(
            "{} only generates images and video. Open a project chat with a text model, and the agent can use it through its generate tools.",
            self.0.preset.name
        )))
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(models(&self.0))
    }
}
