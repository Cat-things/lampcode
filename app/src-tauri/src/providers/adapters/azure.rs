//! Azure OpenAI / Microsoft Foundry through the v1 API surface.
//!
//! The docs now recommend the v1 surface: the base URL is
//! `https://{resource}.openai.azure.com/openai/v1` (or the
//! `{resource}.services.ai.azure.com` host), no `api-version` query parameter
//! is needed, the request body is the plain OpenAI one with `model` set to the
//! deployment name, and the key travels in the `api-key` header. Because the
//! wire format is OpenAI Chat Completions, this adapter delegates the body,
//! stream mapping and model listing to `openai_chat` and only owns the
//! authentication. The older `/openai/deployments/{name}/chat/completions?api-version=`
//! shape is not used.
//!
//! Microsoft Entra ID sign-in is not offered: the `azure_identity` crate
//! brings its own HTTP stack (outside the guarded client) and an optional
//! OpenSSL dependency, so this adapter is key only.
//!
//! Docs: https://learn.microsoft.com/en-us/azure/ai-foundry/openai/api-version-lifecycle
//! and https://learn.microsoft.com/en-us/azure/ai-foundry/openai/reference (checked 2026-11-20).

use super::Endpoint;
use super::openai_chat::OpenAiChat;
use crate::providers::{ChatRequest, EventStream, ModelInfo, Provider, ProviderError};
use age::secrecy::ExposeSecret;
use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderName};
use tokio_util::sync::CancellationToken;

pub struct Azure(OpenAiChat);

impl Azure {
    pub fn new(ep: Endpoint) -> Result<Self, ProviderError> {
        if ep.key.is_none() {
            return Err(ProviderError::NoKey(ep.preset.name.clone()));
        }
        Ok(Self(OpenAiChat(ep)))
    }
}

/// Azure takes the key in `api-key`, not as a Bearer token.
pub fn apply_key(ep: &Endpoint, headers: &mut HeaderMap) {
    if let Some(k) = &ep.key
        && let Some(v) = Endpoint::secret_header(k.expose_secret())
    {
        headers.insert(HeaderName::from_static("api-key"), v);
    }
}

#[async_trait]
impl Provider for Azure {
    async fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> Result<EventStream, ProviderError> {
        self.0.chat_stream(req, cancel).await
    }

    /// `GET /models` lists the resource's base models, but a chat request needs the name of one of
    /// the user's deployments, which that list does not give. The request is still made, so a bad
    /// key or resource name shows up (in the health check too), and nothing is listed: the model
    /// picker asks for the deployment name instead.
    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        self.0.list_models().await?;
        Ok(vec![])
    }
}
