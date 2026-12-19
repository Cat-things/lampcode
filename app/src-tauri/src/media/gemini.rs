//! Gemini image and video generation through the Interactions API
//! (https://aistudio.google.com/docs/image-generation and https://aistudio.google.com/docs/omni,
//! checked 2026-12-19). Imagen and Veo are shut down in the Gemini API.
//!
//! `POST {base}/interactions` with a `response_format` of type `image` or `video`. The answer's
//! `steps[]` hold a `model_output` step whose `content[]` carries base64 `data` and `mime_type`.
//! Requests are stateless (`store: false`), like the chat adapter. One image per request, so a
//! request for several images makes several calls.

use super::{MediaKind, MediaProvider, MediaRequest, MediaResult, Progress, decode_b64, send_json};
use crate::providers::ProviderError;
use crate::providers::adapters::Endpoint;
use crate::providers::adapters::gemini::API_REVISION;
use age::secrecy::ExposeSecret;
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub struct GeminiMedia {
    pub endpoint: Endpoint,
}

/// Default image size: the 1K tier, which the listed per-image prices are for.
pub const IMAGE_SIZE: &str = "1K";

pub fn build_body(kind: MediaKind, req: &MediaRequest) -> Value {
    let mut format = json!({ "type": kind.noun() });
    if let Some(a) = &req.aspect_ratio {
        format["aspect_ratio"] = json!(a);
    }
    match kind {
        MediaKind::Image => format["image_size"] = json!(IMAGE_SIZE),
        MediaKind::Video => {
            format["resolution"] = json!("720p");
            if let Some(d) = req.duration {
                format["duration"] = json!(format!("{d}s"));
            }
        }
    }
    json!({
        "model": req.model,
        "input": req.prompt,
        "response_format": format,
        "store": false,
    })
}

/// Media parts of the model's output steps.
pub fn parse(v: &Value, kind: MediaKind) -> Result<Vec<super::MediaOutput>, ProviderError> {
    let mut out = Vec::new();
    for step in v.get("steps").and_then(Value::as_array).into_iter().flatten() {
        if step.get("type").and_then(Value::as_str) != Some("model_output") {
            continue;
        }
        for part in step.get("content").and_then(Value::as_array).into_iter().flatten() {
            if part.get("type").and_then(Value::as_str) != Some(kind.noun()) {
                continue;
            }
            match part.get("data").and_then(Value::as_str) {
                Some(d) => out.push(decode_b64(d, kind)?),
                None => {
                    return Err(ProviderError::Other(format!(
                        "the {} came back as a link instead of data",
                        kind.noun()
                    )));
                }
            }
        }
    }
    if out.is_empty() {
        let why = super::json_error(v).unwrap_or_else(|| format!("no {} in the answer", kind.noun()));
        return Err(ProviderError::Other(why));
    }
    Ok(out)
}

#[async_trait]
impl MediaProvider for GeminiMedia {
    async fn generate(
        &self,
        kind: MediaKind,
        req: &MediaRequest,
        cancel: &CancellationToken,
        progress: Progress<'_>,
    ) -> Result<MediaResult, ProviderError> {
        let e = &self.endpoint;
        e.require_key()?;
        let calls = if kind == MediaKind::Image {
            req.count.clamp(1, 4)
        } else {
            1
        };
        let mut outputs = Vec::new();
        for i in 0..calls {
            progress(if calls > 1 {
                format!("generating {} of {calls}", i + 1)
            } else {
                "generating".into()
            });
            let mut h = e.base_headers();
            if let Some(k) = &e.key
                && let Some(v) = Endpoint::secret_header(k.expose_secret())
            {
                h.insert("x-goog-api-key", v);
            }
            h.insert("api-revision", reqwest::header::HeaderValue::from_static(API_REVISION));
            let r = e
                .client
                .request(reqwest::Method::POST, &e.url("interactions"))
                .map(|r| r.headers(h).json(&build_body(kind, req)));
            outputs.extend(parse(&send_json(e, r, cancel).await?, kind)?);
        }
        Ok(MediaResult { outputs, cost: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_body_uses_the_documented_format() {
        let req = MediaRequest {
            model: "gemini-omni-1.2-flash".into(),
            prompt: "rain".into(),
            duration: Some(8),
            aspect_ratio: Some("9:16".into()),
            count: 1,
            ..Default::default()
        };
        assert_eq!(
            build_body(MediaKind::Video, &req),
            json!({"model":"gemini-omni-1.2-flash","input":"rain","store":false,
                   "response_format":{"type":"video","aspect_ratio":"9:16","resolution":"720p","duration":"8s"}})
        );
    }

    #[test]
    fn image_body_pins_the_priced_size() {
        let req = MediaRequest {
            model: "gemini-nano-banana-3".into(),
            prompt: "a lamp".into(),
            count: 1,
            ..Default::default()
        };
        assert_eq!(
            build_body(MediaKind::Image, &req)["response_format"]["image_size"],
            "1K"
        );
    }

    #[test]
    fn parse_reads_model_output_steps_only() {
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\n");
        let v = json!({"steps":[
            {"type":"user_input","content":[{"type":"image","data":png}]},
            {"type":"thought"},
            {"type":"model_output","content":[{"type":"text","text":"here"},{"type":"image","mime_type":"image/png","data":png}]}
        ]});
        assert_eq!(parse(&v, MediaKind::Image).unwrap().len(), 1);
        assert!(parse(&json!({"steps":[]}), MediaKind::Image).is_err());
    }
}
