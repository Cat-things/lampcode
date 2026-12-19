//! OpenRouter video generation (https://openrouter.ai/docs/api_reference/videos and the
//! submit/poll references, checked 2026-12-19).
//!
//! `POST {base}/videos` answers with a job `id` and an absolute `polling_url` on the job's
//! regional host (`eu.openrouter.ai`, `us.openrouter.ai`). The poll answer lists `unsigned_urls`
//! when the job is `completed`; each is downloaded with the key. Both are only followed when they
//! point at the configured host or one of its subdomains, and downloads never follow a redirect,
//! so the key is never sent anywhere else. OpenRouter documents no cancel call: a cancelled job
//! stops being polled.

use super::{
    FileHost, MediaKind, MediaProvider, MediaRequest, MediaResult, Polling, Progress, max_bytes, output, pause,
    read_capped, send_json,
};
use crate::providers::ProviderError;
use crate::providers::adapters::{Endpoint, send};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub struct OpenRouterVideos {
    pub endpoint: Endpoint,
    pub polling: Polling,
}

pub fn build_body(req: &MediaRequest) -> Value {
    let mut body = json!({ "model": req.model, "prompt": req.prompt });
    if let Some(d) = req.duration {
        body["duration"] = json!(d);
    }
    if let Some(a) = &req.aspect_ratio {
        body["aspect_ratio"] = json!(a);
    }
    if let Some(s) = &req.size {
        body["size"] = json!(s);
    }
    body
}

impl OpenRouterVideos {
    fn headers(&self) -> reqwest::header::HeaderMap {
        let mut h = self.endpoint.base_headers();
        self.endpoint.bearer(&mut h);
        h
    }

    /// A URL from an answer, accepted only on the configured host or its subdomains.
    fn own_url(&self, url: &str) -> Result<String, ProviderError> {
        FileHost::of(&self.endpoint).check(url)
    }
}

#[async_trait]
impl MediaProvider for OpenRouterVideos {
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
        let r = e
            .client
            .request(reqwest::Method::POST, &e.url("videos"))
            .map(|r| r.headers(self.headers()).json(&build_body(req)));
        let mut job = send_json(e, r, cancel).await?;
        let poll_url = job
            .get("polling_url")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| {
                ProviderError::Other(super::json_error(&job).unwrap_or_else(|| "no job in the answer".into()))
            })?;
        let host = self.own_url(&poll_url)?;
        let started = tokio::time::Instant::now();
        loop {
            let status = job.get("status").and_then(Value::as_str).unwrap_or("pending");
            match status {
                "completed" => break,
                "failed" | "cancelled" | "expired" => {
                    let why = super::json_error(&job).unwrap_or_else(|| status.to_string());
                    return Err(ProviderError::Other(format!("the video job {status}: {why}")));
                }
                _ => {}
            }
            let pct = job
                .get("progress")
                .and_then(Value::as_f64)
                .map(|p| format!(" {p:.0}%"))
                .unwrap_or_default();
            progress(format!("{status}{pct}"));
            if started.elapsed() > self.polling.max {
                return Err(ProviderError::Timeout);
            }
            pause(self.polling.every, cancel).await?;
            let r = e
                .client
                .request_once_to(reqwest::Method::GET, &poll_url, &host)
                .map(|r| r.headers(self.headers()));
            job = send_json(e, r, cancel).await?;
        }
        let urls: Vec<String> = job
            .get("unsigned_urls")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
            .unwrap_or_default();
        if urls.is_empty() {
            return Err(ProviderError::Other("the finished job has no video".into()));
        }
        progress("downloading".into());
        let mut outputs = Vec::new();
        for u in urls {
            let host = self.own_url(&u)?;
            let r = e
                .client
                .request_once_to_no_redirect(reqwest::Method::GET, &u, &host)
                .map(|r| r.headers(self.headers()));
            let (resp, _) = send(e, r, cancel).await?;
            outputs.push(output(read_capped(resp, max_bytes(kind), cancel).await?, kind)?);
        }
        Ok(MediaResult {
            outputs,
            cost: job.pointer("/usage/cost").and_then(Value::as_f64),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_carries_only_what_was_asked() {
        let req = MediaRequest {
            model: "google/veo-3.1".into(),
            prompt: "waves".into(),
            duration: Some(8),
            aspect_ratio: Some("16:9".into()),
            count: 1,
            ..Default::default()
        };
        assert_eq!(
            build_body(&req),
            json!({"model":"google/veo-3.1","prompt":"waves","duration":8,"aspect_ratio":"16:9"})
        );
    }
}
