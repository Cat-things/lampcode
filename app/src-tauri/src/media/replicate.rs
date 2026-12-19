//! Replicate predictions on official models (https://replicate.com/docs/reference/http and
//! https://replicate.com/docs/topics/predictions/create-a-prediction, checked 2026-12-19).
//!
//! `POST {base}/models/{owner}/{name}/predictions` with `{"input": {...}}`, then
//! `GET {base}/predictions/{id}` until `succeeded`, `failed` or `canceled`. `output` holds file
//! URLs on `replicate.delivery`, which need the key; they are fetched through a one-call host
//! exception, without following redirects. Cancel is `POST {base}/predictions/{id}/cancel`.

use super::{
    FileHost, MediaKind, MediaProvider, MediaRequest, MediaResult, Polling, Progress, max_bytes, output, pause,
    read_capped, send_json,
};
use crate::providers::ProviderError;
use crate::providers::adapters::{Endpoint, send};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// Replicate's documented output file host.
pub const FILE_DOMAIN: &str = "replicate.delivery";

pub struct Replicate {
    pub endpoint: Endpoint,
    pub polling: Polling,
    /// Where output files live (`replicate.delivery` over https).
    pub files: FileHost,
}

/// Official model ids are `owner/name`.
pub fn valid_model(id: &str) -> bool {
    let ok = |s: &str| {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && s != "." && s != ".."
    };
    matches!(id.split_once('/'), Some((o, n)) if ok(o) && ok(n))
}

fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() < 100 && id.chars().all(|c| c.is_ascii_alphanumeric())
}

pub fn build_body(kind: MediaKind, req: &MediaRequest) -> Value {
    let mut input = json!({ "prompt": req.prompt });
    if let Some(a) = &req.aspect_ratio {
        input["aspect_ratio"] = json!(a);
    }
    match kind {
        MediaKind::Image if req.count > 1 => input["num_outputs"] = json!(req.count.min(4)),
        MediaKind::Video => {
            if let Some(d) = req.duration {
                input["duration"] = json!(d);
            }
        }
        _ => {}
    }
    if let Some(extra) = &req.options {
        for (k, v) in extra {
            input[k] = v.clone();
        }
    }
    json!({ "input": input })
}

/// File URLs in `output`: a string, a list of strings, or nested in objects.
pub fn output_urls(v: &Value) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) if s.starts_with("http://") || s.starts_with("https://") => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(m) => m.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, &mut out);
    out
}

impl Replicate {
    fn headers(&self) -> reqwest::header::HeaderMap {
        let mut h = self.endpoint.base_headers();
        self.endpoint.bearer(&mut h);
        h
    }

    async fn cancel(&self, id: &str) {
        let e = &self.endpoint;
        if let Ok(r) = e
            .client
            .request(reqwest::Method::POST, &e.url(&format!("predictions/{id}/cancel")))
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
        running: &mut Option<String>,
    ) -> Result<MediaResult, ProviderError> {
        let e = &self.endpoint;
        let r = e
            .client
            .request(
                reqwest::Method::POST,
                &e.url(&format!("models/{}/predictions", req.model)),
            )
            .map(|r| r.headers(self.headers()).json(&build_body(kind, req)));
        let mut p = send_json(e, r, cancel).await?;
        let id = p
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| safe_id(id))
            .map(String::from)
            .ok_or_else(|| {
                ProviderError::Other(super::json_error(&p).unwrap_or_else(|| "no prediction id in the answer".into()))
            })?;
        *running = Some(id.clone());
        let started = tokio::time::Instant::now();
        loop {
            match p.get("status").and_then(Value::as_str).unwrap_or("starting") {
                "succeeded" => break,
                s @ ("failed" | "canceled") => {
                    *running = None;
                    let why = super::json_error(&p).unwrap_or_else(|| s.to_string());
                    return Err(ProviderError::Other(format!("the prediction {s}: {why}")));
                }
                s => progress(s.to_string()),
            }
            if started.elapsed() > self.polling.max {
                return Err(ProviderError::Timeout);
            }
            pause(self.polling.every, cancel).await?;
            let r = e
                .client
                .request(reqwest::Method::GET, &e.url(&format!("predictions/{id}")))
                .map(|r| r.headers(self.headers()));
            p = send_json(e, r, cancel).await?;
        }
        *running = None;
        let urls = output_urls(p.get("output").unwrap_or(&Value::Null));
        if urls.is_empty() {
            return Err(ProviderError::Other("the prediction has no output files".into()));
        }
        progress("downloading".into());
        let mut outputs = Vec::new();
        for u in urls {
            let host = self.files.check(&u)?;
            let r = e
                .client
                .request_once_to_no_redirect(reqwest::Method::GET, &u, &host)
                .map(|r| r.headers(self.headers()));
            let (resp, _) = send(e, r, cancel).await?;
            outputs.push(output(read_capped(resp, max_bytes(kind), cancel).await?, kind)?);
        }
        Ok(MediaResult { outputs, cost: None })
    }
}

#[async_trait]
impl MediaProvider for Replicate {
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
                "{:?} is not a Replicate model id (owner/name)",
                req.model
            )));
        }
        let mut running = None;
        let out = self.run(kind, req, cancel, progress, &mut running).await;
        if let Some(id) = running.filter(|_| out.is_err()) {
            self.cancel(&id).await;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ids_are_owner_and_name() {
        assert!(valid_model("black-forest-labs/flux-schnell"));
        assert!(!valid_model("flux"));
        assert!(!valid_model("a/b/c"));
        assert!(!valid_model("../x"));
        assert!(!valid_model("a/b?x"));
    }

    #[test]
    fn body_wraps_the_input() {
        let req = MediaRequest {
            prompt: "a lamp".into(),
            aspect_ratio: Some("16:9".into()),
            count: 1,
            ..Default::default()
        };
        assert_eq!(
            build_body(MediaKind::Image, &req),
            json!({"input":{"prompt":"a lamp","aspect_ratio":"16:9"}})
        );
    }

    #[test]
    fn output_urls_cover_strings_lists_and_objects() {
        assert_eq!(output_urls(&json!("https://replicate.delivery/a.png")).len(), 1);
        assert_eq!(
            output_urls(&json!([
                "https://replicate.delivery/a.png",
                "https://replicate.delivery/b.png"
            ]))
            .len(),
            2
        );
        assert_eq!(
            output_urls(&json!({"video":"https://replicate.delivery/v.mp4","seed":3})).len(),
            1
        );
        assert!(output_urls(&json!(null)).is_empty());
    }
}
