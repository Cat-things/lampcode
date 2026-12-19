//! OpenAI-style image generation: one JSON request, base64 images back.
//!
//! - OpenAI `POST /v1/images/generations`: GPT image models always return `data[].b64_json`
//!   (https://developers.openai.com/api/reference/resources/images/methods/generate, checked
//!   2026-12-19).
//! - Meta Muse Image `POST /v1/images/generations`: same paths, `b64_json` is the only format,
//!   `size` is `WIDTHxHEIGHT` (https://dev.meta.ai/docs/muse-image, checked 2026-12-19).
//! - OpenRouter `POST /api/v1/images`: `b64_json` when `response_format` is omitted, the charge in
//!   `usage.cost` (https://openrouter.ai/docs/guides/overview/multimodal/image-generation,
//!   checked 2026-12-19).

use super::{MediaKind, MediaProvider, MediaRequest, MediaResult, Progress, decode_b64, send_json};
use crate::providers::ProviderError;
use crate::providers::adapters::Endpoint;
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub struct OpenAiImages {
    pub endpoint: Endpoint,
    /// `images/generations` (OpenAI, Meta) or `images` (OpenRouter).
    pub path: &'static str,
}

/// Pixel size for an aspect ratio, from the sizes every GPT image model accepts.
fn size_for(aspect: &str) -> Option<&'static str> {
    let (w, h) = aspect.split_once(':')?;
    let (w, h): (f64, f64) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = w / h;
    Some(if r > 1.15 {
        "1536x1024"
    } else if r < 0.87 {
        "1024x1536"
    } else {
        "1024x1024"
    })
}

pub fn build_body(path: &str, req: &MediaRequest) -> Value {
    let mut body = json!({
        "model": req.model,
        "prompt": req.prompt,
        "n": req.count.clamp(1, 4),
    });
    if path == "images" {
        // OpenRouter takes the ratio itself.
        if let Some(a) = &req.aspect_ratio {
            body["aspect_ratio"] = json!(a);
        }
        if let Some(s) = &req.size {
            body["size"] = json!(s);
        }
    } else if let Some(s) = req.size.as_deref().or(req.aspect_ratio.as_deref().and_then(size_for)) {
        body["size"] = json!(s);
    }
    body
}

pub fn parse(v: &Value) -> Result<MediaResult, ProviderError> {
    let data = v.get("data").and_then(Value::as_array).ok_or_else(|| {
        ProviderError::Other(super::json_error(v).unwrap_or_else(|| "no images in the answer".into()))
    })?;
    let mut outputs = Vec::new();
    for item in data {
        match item.get("b64_json").and_then(Value::as_str) {
            Some(b64) => outputs.push(decode_b64(b64, MediaKind::Image)?),
            // A URL would need a download from a storage host that is not on the allowlist.
            None => {
                return Err(ProviderError::Other(
                    "the provider returned an image link instead of the image".into(),
                ));
            }
        }
    }
    if outputs.is_empty() {
        return Err(ProviderError::Other("the provider returned no images".into()));
    }
    Ok(MediaResult {
        outputs,
        cost: v.pointer("/usage/cost").and_then(Value::as_f64),
    })
}

#[async_trait]
impl MediaProvider for OpenAiImages {
    async fn generate(
        &self,
        kind: MediaKind,
        req: &MediaRequest,
        cancel: &CancellationToken,
        progress: Progress<'_>,
    ) -> Result<MediaResult, ProviderError> {
        if kind != MediaKind::Image {
            return Err(ProviderError::Other("this API only makes images".into()));
        }
        let e = &self.endpoint;
        e.require_key()?;
        let mut h = e.base_headers();
        e.bearer(&mut h);
        progress("generating".into());
        let r = e
            .client
            .request(reqwest::Method::POST, &e.url(self.path))
            .map(|r| r.headers(h).json(&build_body(self.path, req)));
        parse(&send_json(e, r, cancel).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> MediaRequest {
        MediaRequest {
            model: "m".into(),
            prompt: "a lamp".into(),
            count: 2,
            ..Default::default()
        }
    }

    #[test]
    fn aspect_ratio_maps_to_a_supported_size() {
        let mut r = req();
        r.aspect_ratio = Some("16:9".into());
        assert_eq!(build_body("images/generations", &r)["size"], "1536x1024");
        r.aspect_ratio = Some("9:16".into());
        assert_eq!(build_body("images/generations", &r)["size"], "1024x1536");
        r.aspect_ratio = Some("1:1".into());
        assert_eq!(build_body("images/generations", &r)["size"], "1024x1024");
        r.size = Some("1536x864".into());
        assert_eq!(
            build_body("images/generations", &r)["size"],
            "1536x864",
            "an explicit size wins"
        );
    }

    #[test]
    fn openrouter_gets_the_ratio_and_no_response_format() {
        let mut r = req();
        r.aspect_ratio = Some("16:9".into());
        let b = build_body("images", &r);
        assert_eq!(b["aspect_ratio"], "16:9");
        assert!(b.get("size").is_none());
        assert!(b.get("response_format").is_none(), "omitted means base64");
        assert_eq!(b["n"], 2);
    }

    #[test]
    fn links_instead_of_bytes_are_refused() {
        let v = json!({"data":[{"url":"https://storage.example.com/x.png"}]});
        assert!(parse(&v).is_err());
    }
}
