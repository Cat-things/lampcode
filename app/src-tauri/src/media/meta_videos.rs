//! Meta Muse Video (https://dev.meta.ai/docs/muse-video and
//! https://dev.meta.ai/docs/api-reference/videos/download-video-content, checked 2026-12-19).
//!
//! `POST {base}/videos` takes JSON only (`duration` in whole seconds, `ratio`), then
//! `GET {base}/videos/{id}` until `status` is `completed` or `failed`, then the MP4 from
//! `GET {base}/videos/{id}/content` with the key. Meta documents no cancel call; the answers
//! carry no price, so the cost comes from the documented per-second price.

use super::{
    MediaKind, MediaProvider, MediaRequest, MediaResult, Polling, Progress, max_bytes, output, pause, read_capped,
    send_json,
};
use crate::providers::ProviderError;
use crate::providers::adapters::{Endpoint, send};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub struct MetaVideos {
    pub endpoint: Endpoint,
    pub polling: Polling,
}

/// Ratios Muse Video 2 accepts.
const RATIOS: [&str; 6] = ["16:9", "9:16", "4:3", "3:4", "1:1", "21:9"];

pub fn build_body(req: &MediaRequest) -> Result<Value, ProviderError> {
    let mut body = json!({ "model": req.model, "prompt": req.prompt });
    if let Some(d) = req.duration {
        body["duration"] = json!(d);
    }
    if let Some(a) = &req.aspect_ratio {
        if !RATIOS.contains(&a.as_str()) {
            return Err(ProviderError::BadRequest(format!(
                "aspect ratio {a} is not supported; use one of {}",
                RATIOS.join(", ")
            )));
        }
        body["ratio"] = json!(a);
    }
    Ok(body)
}

/// Video ids go into a URL path: only the characters Meta's ids use.
fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() < 200 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[async_trait]
impl MediaProvider for MetaVideos {
    async fn generate(
        &self,
        kind: MediaKind,
        req: &MediaRequest,
        cancel: &CancellationToken,
        progress: Progress<'_>,
    ) -> Result<MediaResult, ProviderError> {
        if kind != MediaKind::Video {
            return Err(ProviderError::Other("this API only makes videos".into()));
        }
        let e = &self.endpoint;
        e.require_key()?;
        let headers = || {
            let mut h = e.base_headers();
            e.bearer(&mut h);
            h
        };
        let body = build_body(req)?;
        let r = e
            .client
            .request(reqwest::Method::POST, &e.url("videos"))
            .map(|r| r.headers(headers()).json(&body));
        let mut job = send_json(e, r, cancel).await?;
        let id = job
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| safe_id(id))
            .map(String::from)
            .ok_or_else(|| {
                ProviderError::Other(super::json_error(&job).unwrap_or_else(|| "no video id in the answer".into()))
            })?;
        let started = tokio::time::Instant::now();
        loop {
            match job.get("status").and_then(Value::as_str).unwrap_or("queued") {
                "completed" => break,
                "failed" => {
                    let why = super::json_error(&job).unwrap_or_else(|| "failed".into());
                    return Err(ProviderError::Other(format!("the video failed: {why}")));
                }
                s => progress(s.to_string()),
            }
            if started.elapsed() > self.polling.max {
                return Err(ProviderError::Timeout);
            }
            pause(self.polling.every, cancel).await?;
            let r = e
                .client
                .request(reqwest::Method::GET, &e.url(&format!("videos/{id}")))
                .map(|r| r.headers(headers()));
            job = send_json(e, r, cancel).await?;
        }
        progress("downloading".into());
        let r = e
            .client
            .request(reqwest::Method::GET, &e.url(&format!("videos/{id}/content")))
            .map(|r| r.headers(headers()));
        let (resp, _) = send(e, r, cancel).await?;
        let video = output(read_capped(resp, max_bytes(kind), cancel).await?, kind)?;
        Ok(MediaResult {
            outputs: vec![video],
            cost: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_uses_duration_and_ratio_names() {
        let req = MediaRequest {
            model: "muse-video-2.0".into(),
            prompt: "a lamp".into(),
            duration: Some(6),
            aspect_ratio: Some("9:16".into()),
            count: 1,
            ..Default::default()
        };
        let b = build_body(&req).unwrap();
        assert_eq!(
            b,
            json!({"model":"muse-video-2.0","prompt":"a lamp","duration":6,"ratio":"9:16"})
        );
        assert!(b.get("seconds").is_none(), "Meta rejects `seconds`");
    }

    #[test]
    fn unsupported_ratio_is_explained() {
        let req = MediaRequest {
            aspect_ratio: Some("2:1".into()),
            ..Default::default()
        };
        assert!(build_body(&req).unwrap_err().to_string().contains("16:9"));
    }

    #[test]
    fn ids_with_path_characters_are_refused() {
        assert!(safe_id("video_abc123"));
        assert!(!safe_id("../files"));
        assert!(!safe_id("a/b"));
        assert!(!safe_id(""));
    }
}
