//! fal model APIs through the queue (https://fal.ai/docs/model-apis/model-endpoints/queue and
//! https://fal.ai/docs/model-apis/authentication, checked 2026-12-19).
//!
//! `POST {base}/{model_id}` with the model's input as the body (`Authorization: Key ...`, set by
//! the preset's auth quirks) answers with `status_url`, `response_url` and `cancel_url`. Those are
//! polled and followed as returned, only on the queue host. Output files are public URLs on
//! `fal.media` subdomains, fetched without the key through a one-call host exception. Cancel is
//! `PUT cancel_url`.

use super::{
    FileHost, MediaKind, MediaProvider, MediaRequest, MediaResult, Polling, Progress, max_bytes, output, pause,
    read_capped, send_json,
};
use crate::providers::ProviderError;
use crate::providers::adapters::{Endpoint, send};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// fal's documented media file host (`https://v3.fal.media/files/...`).
pub const FILE_DOMAIN: &str = "fal.media";

pub struct Fal {
    pub endpoint: Endpoint,
    pub polling: Polling,
    /// Where output files live (`fal.media` over https).
    pub files: FileHost,
}

/// fal model ids are paths (`fal-ai/flux/dev`): letters, digits and `-_./` only, no `..`.
pub fn valid_model(id: &str) -> bool {
    !id.is_empty()
        && id.len() < 200
        && !id.contains("..")
        && !id.starts_with('/')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
}

pub fn build_body(kind: MediaKind, req: &MediaRequest) -> Value {
    let mut body = json!({ "prompt": req.prompt });
    if let Some(a) = &req.aspect_ratio {
        body["aspect_ratio"] = json!(a);
    }
    match kind {
        MediaKind::Image if req.count > 1 => body["num_images"] = json!(req.count.min(4)),
        MediaKind::Video => {
            if let Some(d) = req.duration {
                body["duration"] = json!(d);
            }
        }
        _ => {}
    }
    if let Some(extra) = &req.options {
        for (k, v) in extra {
            body[k] = v.clone();
        }
    }
    body
}

/// Output file URLs: `images[].url`, `video.url`, or any `url` field in the result.
pub fn output_urls(v: &Value) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                if let Some(u) = m.get("url").and_then(Value::as_str) {
                    out.push(u.to_string());
                }
                for (k, x) in m {
                    if k != "url" {
                        walk(x, out);
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, &mut out);
    out.dedup();
    out
}

impl Fal {
    fn headers(&self) -> reqwest::header::HeaderMap {
        let mut h = self.endpoint.base_headers();
        self.endpoint.bearer(&mut h);
        h
    }

    async fn cancel(&self, url: &str) {
        let Ok(host) = FileHost::of(&self.endpoint).check(url) else {
            return;
        };
        if let Ok(r) = self
            .endpoint
            .client
            .request_once_to_no_redirect(reqwest::Method::PUT, url, &host)
        {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), r.headers(self.headers()).send()).await;
        }
    }

    async fn run(
        &self,
        kind: MediaKind,
        req: &MediaRequest,
        cancel: &CancellationToken,
        progress: Progress<'_>,
        cancel_url: &mut Option<String>,
    ) -> Result<MediaResult, ProviderError> {
        let e = &self.endpoint;
        let own = FileHost::of(e);
        let r = e
            .client
            .request(reqwest::Method::POST, &e.url(&req.model))
            .map(|r| r.headers(self.headers()).json(&build_body(kind, req)));
        let job = send_json(e, r, cancel).await?;
        let url = |k: &str| job.get(k).and_then(Value::as_str).map(String::from);
        let (Some(status_url), Some(response_url)) = (url("status_url"), url("response_url")) else {
            return Err(ProviderError::Other(
                super::json_error(&job).unwrap_or_else(|| "no request id in the answer".into()),
            ));
        };
        *cancel_url = url("cancel_url");
        let status_host = own.check(&status_url)?;
        let started = tokio::time::Instant::now();
        loop {
            let r = e
                .client
                .request_once_to_no_redirect(reqwest::Method::GET, &status_url, &status_host)
                .map(|r| r.headers(self.headers()));
            let s = send_json(e, r, cancel).await?;
            match s.get("status").and_then(Value::as_str).unwrap_or("") {
                "COMPLETED" => {
                    if let Some(err) = s.get("error").filter(|v| !v.is_null()) {
                        let text = err.as_str().map(String::from).unwrap_or_else(|| err.to_string());
                        return Err(ProviderError::Other(
                            crate::security::redact(&text).chars().take(500).collect(),
                        ));
                    }
                    break;
                }
                "IN_QUEUE" => progress(match s.get("queue_position").and_then(Value::as_u64) {
                    Some(n) => format!("queued, position {n}"),
                    None => "queued".into(),
                }),
                other => progress(if other.is_empty() {
                    "waiting".into()
                } else {
                    other.to_ascii_lowercase().replace('_', " ")
                }),
            }
            if started.elapsed() > self.polling.max {
                return Err(ProviderError::Timeout);
            }
            pause(self.polling.every, cancel).await?;
        }
        *cancel_url = None;
        let host = own.check(&response_url)?;
        let r = e
            .client
            .request_once_to_no_redirect(reqwest::Method::GET, &response_url, &host)
            .map(|r| r.headers(self.headers()));
        let result = send_json(e, r, cancel).await?;
        let urls = output_urls(&result);
        if urls.is_empty() {
            return Err(ProviderError::Other("the result has no files".into()));
        }
        progress("downloading".into());
        let mut outputs = Vec::new();
        for u in urls {
            let host = self.files.check(&u)?;
            // Public file URLs: no key, no redirects.
            let r = e.client.request_once_to_no_redirect(reqwest::Method::GET, &u, &host);
            let (resp, _) = send(e, r, cancel).await?;
            let bytes = read_capped(resp, max_bytes(kind), cancel).await?;
            match output(bytes, kind) {
                Ok(o) => outputs.push(o),
                // Results can link other files too (a preview image next to a video).
                Err(_) if !outputs.is_empty() => {}
                Err(e) => return Err(e),
            }
        }
        Ok(MediaResult { outputs, cost: None })
    }
}

#[async_trait]
impl MediaProvider for Fal {
    async fn generate(
        &self,
        kind: MediaKind,
        req: &MediaRequest,
        cancel: &CancellationToken,
        progress: Progress<'_>,
    ) -> Result<MediaResult, ProviderError> {
        self.endpoint.require_key()?;
        if !valid_model(&req.model) {
            return Err(ProviderError::BadRequest(format!(
                "{:?} is not a fal model id",
                req.model
            )));
        }
        let mut cancel_url = None;
        let out = self.run(kind, req, cancel, progress, &mut cancel_url).await;
        // Cancelled, timed out or failed while still queued or running: stop the job.
        if let (Err(_), Some(u)) = (&out, cancel_url) {
            self.cancel(&u).await;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ids_are_paths_without_tricks() {
        assert!(valid_model("fal-ai/flux/dev"));
        assert!(!valid_model("../admin"));
        assert!(!valid_model("/fal-ai/flux"));
        assert!(!valid_model("fal-ai/flux?x=1"));
        assert!(!valid_model(""));
    }

    #[test]
    fn options_are_merged_into_the_input() {
        let mut extra = serde_json::Map::new();
        extra.insert("image_size".into(), json!("landscape_16_9"));
        let req = MediaRequest {
            prompt: "a lamp".into(),
            count: 2,
            options: Some(extra),
            ..Default::default()
        };
        assert_eq!(
            build_body(MediaKind::Image, &req),
            json!({"prompt":"a lamp","num_images":2,"image_size":"landscape_16_9"})
        );
    }

    #[test]
    fn urls_are_found_in_images_and_video_results() {
        let v = json!({"images":[{"url":"https://v3.fal.media/a.png","content_type":"image/png"},{"url":"https://v3.fal.media/b.png"}],"seed":1});
        assert_eq!(output_urls(&v).len(), 2);
        let v = json!({"video":{"url":"https://v3.fal.media/v.mp4"}});
        assert_eq!(output_urls(&v), ["https://v3.fal.media/v.mp4"]);
    }
}
