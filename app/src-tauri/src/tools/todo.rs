//! `todo_write`: the agent's task list, shown in the workspace panel's Todo tab. The tool only
//! checks and echoes the list; the agent loop stores it on the session and sends it to the UI.

use super::{Effect, Tool, ToolCtx, ToolOutput, parse};
use crate::providers::ToolSpec;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use specta::Type;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Todo {
    pub content: String,
    pub status: TodoStatus,
}

#[derive(Deserialize)]
struct Args {
    todos: Vec<Todo>,
}

pub const MAX_TODOS: usize = 50;

/// The list a `todo_write` call sets, or why it is invalid.
pub fn parse_todos(args: &Value) -> Result<Vec<Todo>, String> {
    let a: Args = parse(args)?;
    if a.todos.len() > MAX_TODOS {
        return Err(format!("A todo list holds at most {MAX_TODOS} items."));
    }
    let mut todos = Vec::with_capacity(a.todos.len());
    for t in a.todos {
        let content: String = t.content.trim().chars().take(300).collect();
        if content.is_empty() {
            return Err("Every todo needs some text.".into());
        }
        todos.push(Todo {
            content,
            status: t.status,
        });
    }
    if todos.iter().filter(|t| t.status == TodoStatus::InProgress).count() > 1 {
        return Err("Only one todo can be in_progress at a time.".into());
    }
    Ok(todos)
}

pub struct TodoWrite;

#[async_trait]
impl Tool for TodoWrite {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "todo_write".into(),
            description: "Replace your task list for this chat. Use it for work with three or more steps: \
                          add the steps, mark one in_progress before starting it and completed as soon as \
                          it's done. The user sees the list."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": {"type": "string"},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}
                            },
                            "required": ["content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        }
    }
    /// It changes nothing in the project, so Plan mode can use it to lay out a plan.
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, _args: &Value, _ctx: &ToolCtx) -> Result<Effect, String> {
        Ok(Effect::None)
    }
    async fn run(&self, args: Value, _ctx: &ToolCtx) -> ToolOutput {
        match parse_todos(&args) {
            Ok(todos) => {
                let done = todos.iter().filter(|t| t.status == TodoStatus::Completed).count();
                let lines: Vec<String> = todos
                    .iter()
                    .map(|t| {
                        let mark = match t.status {
                            TodoStatus::Pending => "[ ]",
                            TodoStatus::InProgress => "[>]",
                            TodoStatus::Completed => "[x]",
                        };
                        format!("{mark} {}", t.content)
                    })
                    .collect();
                ToolOutput::ok(format!(
                    "Todo list updated ({done}/{} done):\n{}",
                    todos.len(),
                    lines.join("\n")
                ))
            }
            Err(e) => ToolOutput::err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_a_list_and_rejects_two_in_progress() {
        let ok = parse_todos(&json!({"todos": [
            {"content": "read code", "status": "completed"},
            {"content": " fix bug ", "status": "in_progress"},
            {"content": "test", "status": "pending"}
        ]}))
        .unwrap();
        assert_eq!(ok[1].content, "fix bug");
        assert_eq!(ok[1].status, TodoStatus::InProgress);
        let two = parse_todos(&json!({"todos": [
            {"content": "a", "status": "in_progress"}, {"content": "b", "status": "in_progress"}
        ]}));
        assert!(two.unwrap_err().contains("Only one"));
        assert!(parse_todos(&json!({"todos": [{"content": " ", "status": "pending"}]})).is_err());
        assert!(parse_todos(&json!({"todos": [{"content": "x", "status": "doing"}]})).is_err());
    }

    #[tokio::test]
    async fn run_echoes_the_list() {
        let d = tempfile::tempdir().unwrap();
        let c = crate::tools::fs::tests::ctx(d.path());
        let out = TodoWrite
            .run(
                json!({"todos": [{"content": "a", "status": "completed"}, {"content": "b", "status": "pending"}]}),
                &c,
            )
            .await;
        assert!(!out.is_error);
        assert_eq!(out.content, "Todo list updated (1/2 done):\n[x] a\n[ ] b");
    }
}
