//! `generate_image` and `generate_video` (Milestone 3.5). Every call asks first: the approval card
//! shows the provider, model, prompt and estimated cost before anything is sent. Results are kept
//! in the app's media store and shown in the chat; `save_as` also writes them into the project
//! (inside it only, checkpointed like any other edit).

use super::{Effect, ToolCtx, ToolOutput, parse};
use crate::media::{MediaChoice, MediaItem, MediaKind, MediaRequest, MediaSet, MediaSpend, estimate, extension};
use crate::providers::ToolSpec;
use crate::security::guard::PathCheck;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub struct Generate {
    pub kind: MediaKind,
    pub set: Arc<MediaSet>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    prompt: String,
    provider: String,
    model: String,
    #[serde(default)]
    aspect_ratio: Option<String>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    count: Option<u32>,
    #[serde(default)]
    duration: Option<u32>,
    #[serde(default)]
    save_as: Option<String>,
    #[serde(default)]
    options: Option<serde_json::Map<String, Value>>,
}

/// What a generate call would do, for the permission decision and the approval card.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerateEffect {
    pub kind: MediaKind,
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    pub prompt: String,
    pub count: u32,
    pub duration: Option<u32>,
    /// USD, when the price is documented.
    pub estimate: Option<f64>,
    /// Where `save_as` points (display path), when given.
    pub save_display: Option<String>,
    /// Every path the outputs could be written to, checked, for the checkpoint.
    pub save: Vec<PathCheck>,
}

pub const MAX_COUNT: u32 = 4;
pub const MAX_DURATION: u32 = 60;

/// Project paths for `n` outputs saved as `save_as` with extension `ext`: `hero.png`, or
/// `hero-1.png`, `hero-2.png` for several. A known media extension on `save_as` is replaced
/// by the real format's.
pub fn save_paths(save_as: &str, kind: MediaKind, n: usize, ext: &str) -> Vec<String> {
    let s = save_as.trim();
    let stem = match s.rsplit_once('.') {
        Some((stem, e)) if kind.extensions().contains(&e.to_ascii_lowercase().as_str()) => stem,
        _ => s,
    };
    if n <= 1 {
        vec![format!("{stem}.{ext}")]
    } else {
        (1..=n).map(|i| format!("{stem}-{i}.{ext}")).collect()
    }
}

impl Generate {
    fn name(&self) -> &'static str {
        match self.kind {
            MediaKind::Image => "generate_image",
            MediaKind::Video => "generate_video",
        }
    }

    fn args(&self, args: &Value) -> Result<(Args, MediaChoice), String> {
        let a: Args = parse(args)?;
        if a.prompt.trim().is_empty() {
            return Err("prompt is empty".into());
        }
        let choice = self.set.resolve(a.provider.trim(), a.model.trim(), self.kind)?;
        if a.options.is_some() && !self.set.takes_options(&choice) {
            return Err(format!(
                "`options` is only for fal and Replicate models; {} takes the standard fields",
                choice.provider_name
            ));
        }
        match self.kind {
            MediaKind::Image => {
                if a.duration.is_some() {
                    return Err("duration is for videos".into());
                }
                if a.count.is_some_and(|c| c == 0 || c > MAX_COUNT) {
                    return Err(format!("count must be 1 to {MAX_COUNT}"));
                }
            }
            MediaKind::Video => {
                if a.count.is_some_and(|c| c != 1) {
                    return Err("one video per call".into());
                }
                if a.duration.is_some_and(|d| d == 0 || d > MAX_DURATION) {
                    return Err(format!("duration must be 1 to {MAX_DURATION} seconds"));
                }
            }
        }
        Ok((a, choice))
    }

    fn request(&self, a: &Args, choice: &MediaChoice) -> MediaRequest {
        MediaRequest {
            model: choice.model_id.clone(),
            prompt: a.prompt.clone(),
            aspect_ratio: a.aspect_ratio.clone().filter(|s| !s.trim().is_empty()),
            size: a.size.clone().filter(|s| !s.trim().is_empty()),
            count: if self.kind == MediaKind::Image {
                a.count.unwrap_or(1)
            } else {
                1
            },
            duration: a.duration,
            options: a.options.clone(),
        }
    }
}

#[async_trait]
impl super::Tool for Generate {
    fn spec(&self) -> ToolSpec {
        let noun = self.kind.noun();
        let mut props = json!({
            "prompt": { "type": "string", "description": format!("What the {noun} should show, in detail.") },
            "provider": { "type": "string", "description": "Provider id from the list in this description." },
            "model": { "type": "string", "description": "Model id from the list in this description." },
            "aspect_ratio": { "type": "string", "description": "For example 16:9, 9:16 or 1:1. Omit for the model's default." },
            "save_as": { "type": "string", "description": format!(
                "Optional project-relative path to also save the {noun} to, e.g. `assets/hero.{}`. The extension is set to the real format; several outputs get -1, -2 suffixes.",
                self.kind.extensions()[0]) },
            "options": { "type": "object", "description": "fal and Replicate only: extra input fields for that model, as documented on its page." },
        });
        match self.kind {
            MediaKind::Image => {
                props["size"] = json!({ "type": "string", "description": "Pixel size WIDTHxHEIGHT, when the model takes one. Omit to use aspect_ratio." });
                props["count"] = json!({ "type": "integer", "minimum": 1, "maximum": MAX_COUNT, "description": "How many images (default 1)." });
            }
            MediaKind::Video => {
                props["duration"] = json!({ "type": "integer", "minimum": 1, "maximum": MAX_DURATION, "description": "Length in seconds. Omit for the model's default (then the cost estimate is unknown)." });
            }
        }
        ToolSpec {
            name: self.name().into(),
            description: format!(
                "Generate {noun}s with an image or video model. It costs money: every call is shown to the user with its estimated cost and runs only if they approve. \
                 The result is shown to the user in the chat; you get the file names, not the pixels, so describe what you asked for rather than what you see. \
                 Use it only when the user asked for {noun}s or the task clearly needs one.\n\nAvailable:\n{}",
                self.set.describe(self.kind)
            ),
            parameters: json!({
                "type": "object",
                "properties": props,
                "required": ["prompt", "provider", "model"],
                "additionalProperties": false,
            }),
        }
    }

    fn read_only(&self) -> bool {
        false
    }

    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String> {
        let (a, choice) = self.args(args)?;
        let req = self.request(&a, &choice);
        let mut save = Vec::new();
        let mut save_display = None;
        if let Some(path) = a.save_as.as_deref().filter(|p| !p.trim().is_empty()) {
            let first = ctx.check(path)?;
            save_display = Some(first.display.clone());
            // Every name the outputs could get, so the checkpoint covers whichever is written.
            for ext in self.kind.extensions() {
                for p in save_paths(path, self.kind, req.count as usize, ext) {
                    save.push(ctx.check(&p)?);
                }
            }
        }
        Ok(Effect::Generate(Box::new(GenerateEffect {
            kind: self.kind,
            provider_id: choice.provider_id.clone(),
            provider_name: choice.provider_name.clone(),
            model: choice.model_id.clone(),
            prompt: req.prompt.clone(),
            count: req.count,
            duration: req.duration,
            estimate: estimate(choice.price, self.kind, req.count, req.duration),
            save_display,
            save,
        })))
    }

    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let (a, choice) = match self.args(&args) {
            Ok(x) => x,
            Err(e) => return ToolOutput::err(e),
        };
        let req = self.request(&a, &choice);
        let provider = match self.set.provider(&choice) {
            Ok(p) => p,
            Err(e) => return ToolOutput::err(e),
        };
        let progress = |s: String| (ctx.on_output)(format!("{s}\n"));
        let result = match provider.generate(self.kind, &req, &ctx.cancel, &progress).await {
            Ok(r) => r,
            Err(e) => return ToolOutput::err(format!("{} failed: {}", self.name(), e.display_redacted())),
        };
        if result.outputs.is_empty() {
            return ToolOutput::err(format!("{} returned nothing", choice.provider_name));
        }
        let reported = result.cost;
        let units = match self.kind {
            MediaKind::Image => result.outputs.len() as f64,
            MediaKind::Video => req.duration.map(f64::from).unwrap_or(0.0),
        };
        let cost = reported.or_else(|| estimate(choice.price, self.kind, result.outputs.len() as u32, req.duration));
        let mut items = Vec::new();
        let mut notes = Vec::new();
        let paths = a
            .save_as
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .map(|p| {
                // All outputs share one format in practice; name them by the first one's.
                let ext = extension(result.outputs[0].mime);
                save_paths(p, self.kind, result.outputs.len(), ext)
            })
            .unwrap_or_default();
        for (i, out) in result.outputs.iter().enumerate() {
            let file = match self.set.store.save(&ctx.session_id, out) {
                Ok(f) => f,
                Err(e) => return ToolOutput::err(e),
            };
            let mut saved_to = None;
            if let Some(target) = paths.get(i) {
                let target = if extension(out.mime) == extension(result.outputs[0].mime) {
                    target.clone()
                } else {
                    save_paths(target, self.kind, 1, extension(out.mime)).remove(0)
                };
                match write_into_project(ctx, &target, &out.bytes) {
                    Ok(display) => saved_to = Some(display),
                    Err(e) => notes.push(format!("Could not save to {target}: {e}")),
                }
            }
            items.push(MediaItem {
                file,
                mime: out.mime.to_string(),
                kind: self.kind,
                provider_id: choice.provider_id.clone(),
                model_id: choice.model_id.clone(),
                saved_to,
            });
        }
        let n = items.len();
        let mut text = format!(
            "Generated {n} {}{} with {} ({}). The user can see {}.",
            self.kind.noun(),
            if n == 1 { "" } else { "s" },
            choice.model_id,
            choice.provider_name,
            if n == 1 { "it" } else { "them" }
        );
        let saved: Vec<&str> = items.iter().filter_map(|i| i.saved_to.as_deref()).collect();
        if !saved.is_empty() {
            text.push_str(&format!(" Saved to {}.", saved.join(", ")));
        }
        match cost {
            Some(c) if reported.is_some() => text.push_str(&format!(" Cost ${c:.4}.")),
            Some(c) => text.push_str(&format!(" Cost about ${c:.4} at the listed price.")),
            None => text.push_str(" Cost unknown."),
        }
        for n in notes {
            text.push(' ');
            text.push_str(&n);
        }
        ToolOutput {
            content: text,
            is_error: false,
            diff: None,
            media: items,
            spend: Some(MediaSpend {
                provider_id: choice.provider_id,
                model_id: choice.model_id,
                kind: self.kind,
                units,
                cost,
            }),
        }
    }
}

/// Write generated bytes to a project path, through the file guard: inside the project only,
/// never over a file that looks like it holds secrets.
pub fn write_into_project(ctx: &ToolCtx, path: &str, bytes: &[u8]) -> Result<String, String> {
    let check = ctx.check(path)?;
    if !check.inside {
        return Err("generated files can only be saved inside the project folder".into());
    }
    if check.secret.is_some() {
        return Err("that path looks like a secrets file".into());
    }
    if let Some(dir) = check.path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&check.path, bytes).map_err(|e| e.to_string())?;
    Ok(check.display)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_paths_follow_the_real_format_and_number_several() {
        assert_eq!(
            save_paths("assets/hero.png", MediaKind::Image, 1, "webp"),
            ["assets/hero.webp"]
        );
        assert_eq!(
            save_paths("assets/hero", MediaKind::Image, 1, "png"),
            ["assets/hero.png"]
        );
        assert_eq!(
            save_paths("hero.PNG", MediaKind::Image, 2, "png"),
            ["hero-1.png", "hero-2.png"]
        );
        assert_eq!(save_paths("clip.mp4", MediaKind::Video, 1, "mp4"), ["clip.mp4"]);
        // An unrelated dot stays part of the name.
        assert_eq!(save_paths("v1.2/logo", MediaKind::Image, 1, "png"), ["v1.2/logo.png"]);
    }
}
