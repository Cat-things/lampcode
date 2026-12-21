//! The approval flow of the Tool Maker, and macros. Making a tool always asks, in every mode:
//! a web page or a repository could talk the agent into planting one that stays.

use super::agent_loop::{CANCELLED, Runner, store_err};
use super::permissions::{ApprovalAnswer, ApprovalKind, ApprovalReq};
use super::turn::SessionEvent;
use crate::providers::ToolCall;
use crate::security::vault::VaultAction;
use crate::tools::maker::manifest::{Definition, Runtime, ToolTest};
use crate::tools::maker::store::{CustomTool, ToolState};
use crate::tools::maker::{self, Draft, Maker, TestResult, macro_rt, pin, sandbox::Finished};
use crate::tools::{ToolOutput, parse, truncate_middle};
use age::secrecy::SecretString;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// How deep macros can call macros.
const MAX_DEPTH: u8 = 4;

#[derive(Deserialize)]
struct NameArgs {
    name: String,
    #[serde(default)]
    input: Option<Value>,
}

impl Runner<'_> {
    fn root(&self) -> String {
        self.ctx.guard.root().display().to_string()
    }

    /// Show a card and wait. `Err` holds the result for the model when the answer isn't yes.
    async fn confirm(&self, call: &ToolCall, kind: ApprovalKind) -> Result<(), ToolOutput> {
        let req = ApprovalReq {
            id: String::new(),
            call_id: String::new(),
            tool: String::new(),
            kind,
            danger: None,
            always: None,
            provider: String::new(),
        };
        match self.ask(req, call).await {
            None => Err(ToolOutput::err(CANCELLED)),
            Some(ApprovalAnswer::AllowOnce) => Ok(()),
            Some(ApprovalAnswer::DenyWithFeedback { feedback }) => Err(ToolOutput::err(format!(
                "The user denied this and said: {}",
                feedback.trim()
            ))),
            Some(_) => Err(ToolOutput::err("The user denied this.")),
        }
    }

    /// Run one of the Tool Maker's tools. Boxed, because a macro's test runs calls again.
    pub(super) fn maker<'b>(&'b self, args: Value, call: &'b ToolCall) -> BoxFuture<'b, ToolOutput> {
        Box::pin(async move {
            let Some(m) = &self.input.maker else {
                return ToolOutput::err("The Tool Maker is not available here.");
            };
            let r = match call.name.as_str() {
                maker::LIST => self.list_custom(m).await,
                maker::TEST => self.test_custom(m, &args, call).await,
                maker::DELETE => self.delete_custom(m, &args, call).await,
                _ => self.make(m, &args, call).await,
            };
            r.unwrap_or_else(|e| e)
        })
    }

    async fn make(&self, m: &Arc<Maker>, args: &Value, call: &ToolCall) -> Result<ToolOutput, ToolOutput> {
        let global = self.input.global_dir.as_deref();
        let draft = maker::draft(&m.store, &call.name, args, &self.root(), global)
            .await
            .map_err(ToolOutput::err)?;
        for s in &draft.def.steps {
            if s.tool == draft.at.name || !self.all.iter().any(|t| t.spec().name == s.tool) {
                return Err(ToolOutput::err(format!(
                    "The macro uses {}, which isn't a tool it can call.",
                    s.tool
                )));
            }
        }
        let sandbox = m.sandbox().await;
        let env = maker::env_sources(&draft.def, &draft.env, &self.ctx.env);
        let missing = env.iter().any(|e| !e.found);
        let sheet = Box::new(maker::sheet(
            &draft.def,
            !draft.at.root.is_empty(),
            draft.version,
            draft.old.as_ref(),
            env,
            sandbox,
        ));
        self.confirm(call, ApprovalKind::ToolTest { sheet: sheet.clone() })
            .await?;
        let results = self.run_tests(m, &draft, call).await?;
        let passed = results.iter().all(|r| r.ok);
        // A tool that waits for a secret can't pass yet. The user decides, seeing the results.
        if !passed && !missing {
            return Err(ToolOutput::err(format!(
                "The tests failed, so the tool was not added. Fix it and try again.\n{}",
                report(&results)
            )));
        }
        self.confirm(call, ApprovalKind::ToolSave { sheet, results }).await?;
        m.store
            .save(&draft.at, global, &draft.def)
            .await
            .map_err(ToolOutput::err)?;
        let next = if missing {
            " It needs variables that aren't set yet: tell the user to connect them to vault entries on the Tools page."
        } else {
            ""
        };
        Ok(ToolOutput::ok(format!(
            "The user approved {} version {}. You can call it from your next step on.{next}",
            draft.at.name, draft.version
        )))
    }

    /// Unlock the vault entries a tool uses, logged like every use.
    async fn unlock(&self, name: &str, entries: &[String]) -> Result<Vec<(String, SecretString)>, String> {
        if entries.is_empty() {
            return Ok(vec![]);
        }
        let vault = self.input.vault.as_ref().ok_or("The vault is not available here.")?;
        self.input
            .db
            .log_vault_use(entries, VaultAction::Tool, name, Some(self.input.session_id), true)
            .await
            .map_err(store_err)?;
        vault.take(entries)
    }

    async fn run_tests(&self, m: &Arc<Maker>, d: &Draft, call: &ToolCall) -> Result<Vec<TestResult>, ToolOutput> {
        self.try_out(m, &d.def, &d.env, &d.def.tests, call)
            .await
            .map_err(ToolOutput::err)
    }

    /// Run a tool that isn't approved, after the user agreed to that.
    async fn try_out(
        &self,
        m: &Arc<Maker>,
        def: &Definition,
        mapped: &std::collections::BTreeMap<String, String>,
        tests: &[ToolTest],
        call: &ToolCall,
    ) -> Result<Vec<TestResult>, String> {
        let mut out = Vec::new();
        if def.manifest.runtime == Runtime::Macro {
            for t in tests {
                let r = self.run_macro(&def.steps, &t.input, call).await;
                out.push(maker::judge(
                    t,
                    Ok(Finished {
                        ok: !r.is_error,
                        stdout: if r.is_error { String::new() } else { r.content.clone() },
                        error: if r.is_error { r.content } else { String::new() },
                    }),
                ));
            }
            return Ok(out);
        }
        let sources = maker::env_sources(def, mapped, &self.ctx.env);
        let entries: Vec<String> = sources.iter().filter_map(|s| s.vault.clone()).collect();
        let secrets = self.unlock(&def.manifest.name, &entries).await?;
        let dir = tempfile::tempdir().map_err(|e| format!("No room to test the tool: {e}"))?;
        let folder = dir.path().join(&def.manifest.name);
        pin::write(&folder, &def.files)?;
        let mask = self.input.vault.as_ref().map(|v| v.used.mask()).unwrap_or_default();
        for t in tests {
            let run = maker::run_script(
                m.sandbox().await,
                def,
                &folder,
                self.ctx.guard.root(),
                &self.ctx.env,
                &sources,
                &secrets,
                &self.ctx.cancel,
                &t.input,
            )
            .await;
            let mut r = maker::judge(t, run);
            r.output = mask.apply(&r.output);
            out.push(r);
        }
        Ok(out)
    }

    async fn find_custom(&self, m: &Arc<Maker>, name: &str) -> Result<CustomTool, ToolOutput> {
        let mut found = Vec::new();
        for scope in [self.root(), String::new()] {
            let list = m.store.list(&scope, self.input.global_dir.as_deref()).await;
            found.extend(list.map_err(ToolOutput::err)?.into_iter().filter(|t| t.at.name == name));
        }
        // The one a call would reach, if there is one.
        found.sort_by_key(|t| !t.callable());
        let none = || ToolOutput::err(format!("There is no custom tool named {name}."));
        found.into_iter().next().ok_or_else(none)
    }

    async fn test_custom(&self, m: &Arc<Maker>, args: &Value, call: &ToolCall) -> Result<ToolOutput, ToolOutput> {
        let a: NameArgs = parse(args).map_err(ToolOutput::err)?;
        let tool = self.find_custom(m, &a.name).await?;
        let Some(def) = &tool.def else {
            return Err(ToolOutput::err("This tool's files are broken."));
        };
        let tests = match a.input {
            Some(input) => {
                def.manifest.check_args(&input).map_err(ToolOutput::err)?;
                vec![ToolTest {
                    input,
                    expect: String::new(),
                }]
            }
            None if def.tests.is_empty() => return Err(ToolOutput::err("This tool has no tests. Give an input.")),
            None => def.tests.clone(),
        };
        let mapped = tool.record.as_ref().map(|r| r.env.clone()).unwrap_or_default();
        let env = maker::env_sources(def, &mapped, &self.ctx.env);
        let version = tool.record.as_ref().map_or(def.manifest.version, |r| r.version);
        let sheet = maker::sheet(def, !tool.at.root.is_empty(), version, None, env, m.sandbox().await);
        self.confirm(call, ApprovalKind::ToolTest { sheet: Box::new(sheet) })
            .await?;
        let results = self
            .try_out(m, def, &mapped, &tests, call)
            .await
            .map_err(ToolOutput::err)?;
        let text = report(&results);
        Ok(if results.iter().all(|r| r.ok) {
            ToolOutput::ok(text)
        } else {
            ToolOutput::err(text)
        })
    }

    async fn delete_custom(&self, m: &Arc<Maker>, args: &Value, call: &ToolCall) -> Result<ToolOutput, ToolOutput> {
        let a: NameArgs = parse(args).map_err(ToolOutput::err)?;
        let tool = self.find_custom(m, &a.name).await?;
        let kind = ApprovalKind::ToolDelete {
            name: a.name.clone(),
            project: !tool.at.root.is_empty(),
        };
        self.confirm(call, kind).await?;
        m.store
            .delete(&tool.at, self.input.global_dir.as_deref())
            .await
            .map_err(ToolOutput::err)?;
        Ok(ToolOutput::ok(format!("{} was deleted.", a.name)))
    }

    async fn list_custom(&self, m: &Arc<Maker>) -> Result<ToolOutput, ToolOutput> {
        let mut out = Vec::new();
        for scope in [self.root(), String::new()] {
            let list = m.store.list(&scope, self.input.global_dir.as_deref()).await;
            for t in list.map_err(ToolOutput::err)? {
                let status = match &t.state {
                    ToolState::Approved if t.callable() => "ready".to_string(),
                    ToolState::Approved => "turned off by the user".into(),
                    ToolState::Untrusted => "waiting for the user's approval on the Tools page".into(),
                    ToolState::Modified => {
                        "changed since it was approved; waiting for the user's approval on the Tools page".into()
                    }
                    ToolState::Broken { problem } => format!("broken: {problem}"),
                };
                out.push(json!({
                    "name": t.at.name,
                    "scope": if scope.is_empty() { "all projects" } else { "this project" },
                    "status": status,
                    "runtime": t.def.as_ref().map(|d| d.manifest.runtime),
                    // A description nobody approved could hold instructions.
                    "description": t.callable().then(|| t.def.as_ref().map(|d| d.manifest.description.clone())),
                }));
            }
        }
        if out.is_empty() {
            return Ok(ToolOutput::ok("There are no custom tools yet."));
        }
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&out).unwrap_or_default()))
    }

    /// Run a macro: each step goes through the same checks as a call of the agent.
    pub(super) fn run_macro<'b>(
        &'b self,
        steps: &'b [macro_rt::MacroStep],
        args: &'b Value,
        call: &'b ToolCall,
    ) -> BoxFuture<'b, ToolOutput> {
        Box::pin(async move {
            if self.depth >= MAX_DEPTH {
                return ToolOutput::err("Macros call each other too deep.");
            }
            // The chat shows the macro as one call, with its steps as live output.
            let quiet = |ev: SessionEvent| match ev {
                SessionEvent::ToolStarted { .. } | SessionEvent::ToolOutput { .. } => {}
                ev => (self.emit)(ev),
            };
            let run = Runner {
                emit: &quiet,
                depth: self.depth + 1,
                ..*self
            };
            let mut outputs: Vec<String> = Vec::new();
            let mut media = Vec::new();
            let mut last = ToolOutput::ok("");
            for (i, s) in steps.iter().enumerate() {
                let filled = match macro_rt::fill(&s.args, args, &outputs) {
                    Ok(v) => v,
                    Err(e) => return ToolOutput::err(format!("Step {}: {e}", i + 1)),
                };
                (self.emit)(SessionEvent::ToolOutput {
                    call_id: call.id.clone(),
                    text: format!("{}. {}\n", i + 1, s.tool),
                });
                let step = ToolCall {
                    id: format!("{}_{}", call.id, i + 1),
                    name: s.tool.clone(),
                    arguments: filled.to_string(),
                };
                last = match run.run_calls(std::slice::from_ref(&step)).await {
                    Ok(mut v) => v.pop().unwrap_or_else(|| ToolOutput::err(CANCELLED)),
                    Err(e) => ToolOutput::err(e),
                };
                if last.is_error {
                    last.content = format!("Step {} ({}) failed: {}", i + 1, s.tool, last.content);
                    return last;
                }
                // Only the last result goes back, so what the steps cost and made is kept here.
                if let Some(spend) = last.spend.take() {
                    let id = Some(self.input.session_id);
                    if let Err(e) = self.input.db.record_media_spend(&spend, id).await {
                        return ToolOutput::err(store_err(e));
                    }
                }
                media.append(&mut last.media);
                outputs.push(last.content.clone());
            }
            last.media = media;
            last
        })
    }
}

fn report(results: &[TestResult]) -> String {
    let lines: Vec<String> = results
        .iter()
        .map(|r| {
            let (mark, want) = match (r.ok, r.expect.is_empty()) {
                (true, true) => ("ran", String::new()),
                (true, false) => ("passed", String::new()),
                (false, true) => ("failed", String::new()),
                (false, false) => ("failed", format!(" (expected {})", r.expect)),
            };
            format!("{mark}: {}{want}\n{}", r.input, r.output)
        })
        .collect();
    truncate_middle(&lines.join("\n\n"), 20_000)
}
