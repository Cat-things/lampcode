//! Image and video generation (Milestone 3.5).
//!
//! A [`MediaProvider`] turns one [`MediaRequest`] into finished files: it submits the job, polls
//! when the API is asynchronous, downloads the outputs through the guarded client and cancels the
//! remote job when the user cancels (where the API has a cancel call). Which API a provider speaks
//! comes from its preset's `media` block, so a preset or a user pack opts in explicitly.
//!
//! Every request goes through [`GuardedClient`](crate::security::net::GuardedClient). Output files
//! on a separate download host (fal, Replicate) are fetched with a one-call host exception limited
//! to that API's documented storage domain, never added to the allowlist.

pub mod fal;
pub mod gemini;
pub mod meta_videos;
pub mod openai_images;
pub mod openrouter_videos;
pub mod replicate;
pub mod set;
pub mod store;

use crate::providers::ProviderError;
use crate::providers::adapters::{Endpoint, send};
use async_trait::async_trait;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub use set::{MediaChoice, MediaSet};
pub use store::MediaStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
    Video,
}

impl MediaKind {
    pub fn noun(self) -> &'static str {
        match self {
            MediaKind::Image => "image",
            MediaKind::Video => "video",
        }
    }
    /// File extensions a file of this kind may be saved with.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            MediaKind::Image => &["png", "jpg", "jpeg", "webp", "gif"],
            MediaKind::Video => &["mp4", "webm", "mov"],
        }
    }
}

/// The wire API a provider uses for one kind of media. Set per preset in its `media` block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MediaApi {
    /// `POST {base}/images/generations`, base64 results (OpenAI, Meta Muse Image).
    OpenaiImages,
    /// `POST {base}/images`, base64 results (OpenRouter).
    OpenrouterImages,
    /// `POST {base}/videos`, then the returned `polling_url` (OpenRouter).
    OpenrouterVideos,
    /// `POST {base}/videos`, `GET {base}/videos/{id}`, `GET .../content` (Meta Muse Video).
    MetaVideos,
    /// `POST {base}/interactions` with an image or video `response_format` (Gemini).
    GeminiInteractions,
    /// fal's queue: submit, status, result, cancel.
    FalQueue,
    /// Replicate predictions on official models.
    Replicate,
}

impl MediaApi {
    /// Whether the agent may pass model-specific input fields through (`options`).
    pub fn takes_options(self) -> bool {
        matches!(self, MediaApi::FalQueue | MediaApi::Replicate)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PriceUnit {
    Image,
    Second,
}

/// A documented list price.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct MediaPrice {
    pub usd: f64,
    pub per: PriceUnit,
}

/// A media model a preset lists, with its documented price when there is one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct MediaModelSpec {
    pub id: String,
    pub kind: MediaKind,
    #[serde(default)]
    pub price: Option<MediaPrice>,
    /// Shown next to the price, for example the resolution it applies to.
    #[serde(default)]
    pub note: Option<String>,
}

/// A preset's `media` block: which APIs it speaks and the models it documents.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct MediaSpec {
    #[serde(default)]
    pub image: Option<MediaApi>,
    #[serde(default)]
    pub video: Option<MediaApi>,
    #[serde(default)]
    pub models: Vec<MediaModelSpec>,
    /// The provider hosts many more models than it lists (fal, Replicate, OpenRouter): the agent
    /// may name any model id, at an unknown price.
    #[serde(default)]
    pub any_model: bool,
}

impl MediaSpec {
    pub fn api(&self, kind: MediaKind) -> Option<MediaApi> {
        match kind {
            MediaKind::Image => self.image,
            MediaKind::Video => self.video,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaRequest {
    pub model: String,
    pub prompt: String,
    /// `16:9`, `1:1`, ... when the agent asked for one.
    pub aspect_ratio: Option<String>,
    /// Pixel size `WIDTHxHEIGHT` (images), when asked for.
    pub size: Option<String>,
    /// Images to make (1 to 4).
    pub count: u32,
    /// Video length in seconds.
    pub duration: Option<u32>,
    /// Model-specific input fields (fal and Replicate only), merged into the request.
    pub options: Option<serde_json::Map<String, serde_json::Value>>,
}

/// A generated file, as the transcript keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MediaItem {
    /// File name in the session's media folder (`<uuid>.<ext>`).
    pub file: String,
    pub mime: String,
    pub kind: MediaKind,
    pub provider_id: String,
    pub model_id: String,
    /// Project path it was also saved to.
    #[serde(default)]
    pub saved_to: Option<String>,
}

/// What a generation cost, for the spend table.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaSpend {
    pub provider_id: String,
    pub model_id: String,
    pub kind: MediaKind,
    /// Images made, or seconds of video (0 when the length is unknown).
    pub units: f64,
    /// USD: reported by the provider, else computed from the listed price; `None` when unknown.
    pub cost: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaOutput {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaResult {
    pub outputs: Vec<MediaOutput>,
    /// USD, when the provider reported what it charged.
    pub cost: Option<f64>,
}

/// Progress lines for the live tool output ("queued", "in progress 40%").
pub type Progress<'a> = &'a (dyn Fn(String) + Send + Sync);

#[async_trait]
pub trait MediaProvider: Send + Sync {
    async fn generate(
        &self,
        kind: MediaKind,
        req: &MediaRequest,
        cancel: &CancellationToken,
        progress: Progress<'_>,
    ) -> Result<MediaResult, ProviderError>;
}

/// How often asynchronous jobs are polled, and for how long at most.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Polling {
    pub every: Duration,
    pub max: Duration,
}

impl Default for Polling {
    fn default() -> Self {
        Self {
            every: Duration::from_secs(5),
            max: Duration::from_secs(30 * 60),
        }
    }
}

pub fn build(endpoint: Endpoint, api: MediaApi, polling: Polling) -> Box<dyn MediaProvider> {
    match api {
        MediaApi::OpenaiImages => Box::new(openai_images::OpenAiImages {
            endpoint,
            path: "images/generations",
        }),
        MediaApi::OpenrouterImages => Box::new(openai_images::OpenAiImages {
            endpoint,
            path: "images",
        }),
        MediaApi::OpenrouterVideos => Box::new(openrouter_videos::OpenRouterVideos { endpoint, polling }),
        MediaApi::MetaVideos => Box::new(meta_videos::MetaVideos { endpoint, polling }),
        MediaApi::GeminiInteractions => Box::new(gemini::GeminiMedia { endpoint }),
        MediaApi::FalQueue => Box::new(fal::Fal {
            endpoint,
            polling,
            files: FileHost::https(fal::FILE_DOMAIN),
        }),
        MediaApi::Replicate => Box::new(replicate::Replicate {
            endpoint,
            polling,
            files: FileHost::https(replicate::FILE_DOMAIN),
        }),
    }
}

/// Largest output file accepted, per kind.
pub fn max_bytes(kind: MediaKind) -> usize {
    match kind {
        MediaKind::Image => 64 << 20,
        MediaKind::Video => 512 << 20,
    }
}

/// The format of a file, from its first bytes. Only formats the viewer can show are accepted;
/// anything else (SVG, HTML, an error page) is refused.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    let b = bytes;
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[4..8] == b"ftyp" {
        if &b[8..10] == b"qt" {
            Some("video/quicktime")
        } else {
            Some("video/mp4")
        }
    } else if b.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        Some("video/webm")
    } else {
        None
    }
}

pub fn extension(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        _ => "mp4",
    }
}

pub fn kind_of(mime: &str) -> MediaKind {
    if mime.starts_with("video/") {
        MediaKind::Video
    } else {
        MediaKind::Image
    }
}

/// Check that downloaded or decoded bytes are a file of the expected kind.
pub fn output(bytes: Vec<u8>, kind: MediaKind) -> Result<MediaOutput, ProviderError> {
    if bytes.len() > max_bytes(kind) {
        return Err(ProviderError::Other(format!("the {} is too large", kind.noun())));
    }
    match sniff(&bytes) {
        Some(mime) if kind_of(mime) == kind => Ok(MediaOutput { bytes, mime }),
        Some(mime) => Err(ProviderError::Other(format!("expected an {}, got {mime}", kind.noun()))),
        None => Err(ProviderError::Other(format!(
            "the provider returned a file that is not a supported {} format",
            kind.noun()
        ))),
    }
}

pub fn decode_b64(data: &str, kind: MediaKind) -> Result<MediaOutput, ProviderError> {
    use base64::Engine as _;
    // Some APIs send data URLs (`data:image/png;base64,...`).
    let raw = data.split_once(";base64,").map(|(_, d)| d).unwrap_or(data);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(raw.trim())
        .map_err(|_| ProviderError::Other("the provider returned invalid base64".into()))?;
    output(bytes, kind)
}

/// Read a response body, refusing more than `cap` bytes.
pub async fn read_capped(
    resp: reqwest::Response,
    cap: usize,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, ProviderError> {
    if resp.content_length().is_some_and(|n| n as usize > cap) {
        return Err(ProviderError::Other("the file is too large".into()));
    }
    let mut out = Vec::new();
    let mut body = resp.bytes_stream();
    loop {
        let chunk = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            c = body.next() => c,
        };
        let Some(chunk) = chunk else { break };
        let chunk = chunk.map_err(ProviderError::from_reqwest)?;
        if out.len() + chunk.len() > cap {
            return Err(ProviderError::Other("the file is too large".into()));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Send a JSON request and parse the JSON answer.
pub async fn send_json(
    endpoint: &Endpoint,
    req: Result<reqwest::RequestBuilder, crate::security::net::NetError>,
    cancel: &CancellationToken,
) -> Result<serde_json::Value, ProviderError> {
    let (resp, _) = send(endpoint, req, cancel).await?;
    // JSON answers can hold base64 images: allow as much as the largest image times four.
    let bytes = read_capped(resp, 4 * max_bytes(MediaKind::Image) + (1 << 20), cancel).await?;
    serde_json::from_slice(&bytes)
        .map_err(|_| ProviderError::Other("the provider sent an answer that is not JSON".into()))
}

/// Wait between polls, or stop early on cancel.
pub async fn pause(every: Duration, cancel: &CancellationToken) -> Result<(), ProviderError> {
    tokio::select! {
        _ = cancel.cancelled() => Err(ProviderError::Cancelled),
        _ = tokio::time::sleep(every) => Ok(()),
    }
}

/// A host that output files or job URLs may live on: a domain and its subdomains, over one scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHost {
    pub scheme: String,
    pub domain: String,
}

impl FileHost {
    pub fn https(domain: &str) -> Self {
        Self {
            scheme: "https".into(),
            domain: domain.into(),
        }
    }

    /// The configured endpoint's own host and scheme.
    pub fn of(endpoint: &Endpoint) -> Self {
        let u = url::Url::parse(&endpoint.base_url).ok();
        Self {
            scheme: u
                .as_ref()
                .map(|u| u.scheme().to_string())
                .unwrap_or_else(|| "https".into()),
            domain: u
                .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
                .unwrap_or_default(),
        }
    }

    /// The host of `url`, lowercase, when it is this domain or one of its subdomains.
    pub fn check(&self, url: &str) -> Result<String, ProviderError> {
        let parsed =
            url::Url::parse(url).map_err(|_| ProviderError::Other("the provider sent an invalid link".into()))?;
        let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
        let base = self.domain.trim_end_matches('.').to_ascii_lowercase();
        let ok =
            parsed.scheme() == self.scheme && !base.is_empty() && (host == base || host.ends_with(&format!(".{base}")));
        if ok {
            Ok(host)
        } else {
            Err(ProviderError::Blocked(host))
        }
    }
}

/// Error text from a JSON error body, bounded and redacted.
pub fn json_error(v: &serde_json::Value) -> Option<String> {
    let msg = v
        .pointer("/error/message")
        .or_else(|| v.get("error"))
        .or_else(|| v.get("detail"))?;
    let text = msg.as_str().map(String::from).unwrap_or_else(|| msg.to_string());
    Some(crate::security::redact(&text).chars().take(500).collect())
}

/// What one request costs at a documented price, when it can be computed.
pub fn estimate(price: Option<MediaPrice>, kind: MediaKind, count: u32, duration: Option<u32>) -> Option<f64> {
    let p = price?;
    match (p.per, kind) {
        (PriceUnit::Image, MediaKind::Image) => Some(p.usd * f64::from(count.max(1))),
        (PriceUnit::Second, MediaKind::Video) => duration.map(|d| p.usd * f64::from(d)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_knows_the_formats_the_viewer_shows() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff(b"GIF89a.."), Some("image/gif"));
        assert_eq!(sniff(b"\0\0\0\x18ftypmp42"), Some("video/mp4"));
        assert_eq!(sniff(b"\0\0\0\x14ftypqt  "), Some("video/quicktime"));
        assert_eq!(sniff(&[0x1A, 0x45, 0xDF, 0xA3, 0]), Some("video/webm"));
        assert_eq!(sniff(b"<svg xmlns="), None);
        assert_eq!(sniff(b"<html>error</html>"), None);
    }

    #[test]
    fn output_checks_the_kind() {
        assert!(output(b"\x89PNG\r\n\x1a\n".to_vec(), MediaKind::Image).is_ok());
        assert!(output(b"\x89PNG\r\n\x1a\n".to_vec(), MediaKind::Video).is_err());
        assert!(output(b"not an image".to_vec(), MediaKind::Image).is_err());
    }

    #[test]
    fn base64_and_data_urls_decode() {
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nxx");
        assert_eq!(decode_b64(&png, MediaKind::Image).unwrap().mime, "image/png");
        let url = format!("data:image/png;base64,{png}");
        assert_eq!(decode_b64(&url, MediaKind::Image).unwrap().mime, "image/png");
        assert!(decode_b64("!!!", MediaKind::Image).is_err());
    }

    #[test]
    fn file_hosts_accept_the_domain_and_its_subdomains_only() {
        let fal = FileHost::https("fal.media");
        assert_eq!(fal.check("https://v3.fal.media/files/a.png").unwrap(), "v3.fal.media");
        assert!(fal.check("https://fal.media/x").is_ok());
        assert!(fal.check("https://evilfal.media/x").is_err());
        assert!(fal.check("https://fal.media.evil.net/x").is_err());
        assert!(fal.check("http://v3.fal.media/x").is_err(), "https only");
    }

    #[test]
    fn estimates_use_the_matching_unit() {
        let per_image = Some(MediaPrice {
            usd: 0.01,
            per: PriceUnit::Image,
        });
        let per_second = Some(MediaPrice {
            usd: 0.08,
            per: PriceUnit::Second,
        });
        assert_eq!(estimate(per_image, MediaKind::Image, 3, None), Some(0.03));
        assert_eq!(estimate(per_second, MediaKind::Video, 1, Some(10)), Some(0.8));
        assert_eq!(estimate(per_second, MediaKind::Video, 1, None), None);
        assert_eq!(estimate(None, MediaKind::Image, 1, None), None);
        assert_eq!(estimate(per_image, MediaKind::Video, 1, Some(5)), None);
    }
}
