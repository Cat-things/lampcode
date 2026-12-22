//! Tools that work on the conversation itself: load a skill, ask the user, hand a question to a
//! helper agent. The agent loop answers `ask_user` and `task`, because they need its state.

use super::{Effect, Tool, ToolCtx, ToolOutput, parse};
use crate::agent::skills::{self, Skill};
use crate::providers::ToolSpec;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub const ASK_USER: &str = "ask_user";
pub const TASK: &str = "task";
pub const SKILL: &str = "skill";
const MAX_OPTIONS: usize = 6;

pub struct LoadSkill(pub Vec<Skill>);

#[derive(Deserialize)]
struct SkillArgs {
    name: String,
}

#[async_trait]
impl Tool for LoadSkill {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SKILL.into(),
            description: "Load the full instructions of one of the skills listed in the system prompt.".into(),
            parameters: json!({
                "type": "object",
                "properties": {"name": {"type": "string", "description": "The skill's name from the list"}},
                "required": ["name"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, _: &Value, _: &ToolCtx) -> Result<Effect, String> {
        Ok(Effect::None)
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let r = parse::<SkillArgs>(&args).and_then(|a| {
            let s = self.0.iter().find(|s| s.name.eq_ignore_ascii_case(a.name.trim()));
            let s = s.ok_or_else(|| {
                let names: Vec<&str> = self.0.iter().map(|s| s.name.as_str()).collect();
                format!("There is no skill named {}. There are: {}.", a.name, names.join(", "))
            })?;
            skills::read(s, &ctx.guard)
        });
        r.map_or_else(ToolOutput::err, ToolOutput::ok)
    }
}

pub struct AskUser;

#[derive(Deserialize)]
struct AskArgs {
    question: String,
    #[serde(default)]
    options: Vec<String>,
}

#[async_trait]
impl Tool for AskUser {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ASK_USER.into(),
            description: "Ask the user one question and wait for the answer. Use it when you can't go on without \
                          a decision only they can make, not for things you can find out yourself and not to ask \
                          for permission: edits and commands ask on their own. The user can pick an option or \
                          write something else."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "question": {"type": "string"},
                    "options": {"type": "array", "items": {"type": "string"}, "maxItems": MAX_OPTIONS,
                        "description": "Short answers to choose from, the one you recommend first"}
                },
                "required": ["question"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, args: &Value, _: &ToolCtx) -> Result<Effect, String> {
        let a: AskArgs = parse(args)?;
        if a.question.trim().is_empty() {
            return Err("question is empty".into());
        }
        Ok(Effect::Question {
            question: a.question.trim().to_string(),
            options: a
                .options
                .iter()
                .map(|o| o.trim().to_string())
                .filter(|o| !o.is_empty())
                .take(MAX_OPTIONS)
                .collect(),
        })
    }
    async fn run(&self, _: Value, _: &ToolCtx) -> ToolOutput {
        ToolOutput::err("Questions can't be asked here.")
    }
}

pub struct Task;

#[derive(Deserialize)]
pub struct TaskArgs {
    pub prompt: String,
}

/// What a helper agent may use: only tools that look.
pub const TASK_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "glob",
    "grep",
    SKILL,
    "web_fetch",
    "web_search",
];

#[async_trait]
impl Tool for Task {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TASK.into(),
            description: "Give a research question to a helper agent. It starts with a fresh context, can only read \
                          and search, and returns a short report, so its file reads don't fill up this chat. Use \
                          it for broad searches; read files yourself when you know which ones matter. Several \
                          independent tasks in one reply run at the same time."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "prompt": {"type": "string", "description": "The full question with everything the helper \
                        needs to know. It can't see this chat."}
                },
                "required": ["prompt"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, args: &Value, _: &ToolCtx) -> Result<Effect, String> {
        let a: TaskArgs = parse(args)?;
        if a.prompt.trim().is_empty() {
            return Err("prompt is empty".into());
        }
        Ok(Effect::None)
    }
    async fn run(&self, _: Value, _: &ToolCtx) -> ToolOutput {
        ToolOutput::err("Tasks can't be started here.")
    }
}
