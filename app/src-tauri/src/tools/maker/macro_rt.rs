//! The macro runtime: a list of calls to other tools, with values filled in from the arguments
//! and from earlier results. The agent loop runs each step like a call the model made, so a
//! macro never gets past a permission check.

use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_STEPS: usize = 20;
/// Tools that make no sense in a macro, or that would let one approve things.
const NOT_IN_MACROS: &[&str] = &["task", "ask_user", "skill", "todo_write"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroStep {
    pub tool: String,
    #[serde(default = "empty")]
    pub args: Value,
}
fn empty() -> Value {
    Value::Object(Default::default())
}

/// A piece of a template string.
enum Part<'a> {
    Text(&'a str),
    /// `args.x.y`
    Arg(Vec<&'a str>),
    /// `steps.2.output`, counted from 1.
    Step(usize),
}

fn parts(s: &str) -> Result<Vec<Part<'_>>, String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find("{{") {
        if i > 0 {
            out.push(Part::Text(&rest[..i]));
        }
        let end = rest[i..]
            .find("}}")
            .ok_or_else(|| format!("A {{{{ has no }}}} in \"{s}\"."))?;
        let path: Vec<&str> = rest[i + 2..i + end].trim().split('.').collect();
        out.push(match path.as_slice() {
            ["args", keys @ ..] if !keys.is_empty() => Part::Arg(keys.to_vec()),
            ["steps", n, "output"] => Part::Step(n.parse().ok().filter(|n| *n > 0).ok_or("Steps are counted from 1.")?),
            _ => {
                return Err(format!(
                    "{{{{{}}}}} is not {{{{args.name}}}} or {{{{steps.1.output}}}}.",
                    path.join(".")
                ));
            }
        });
        rest = &rest[i + end + 2..];
    }
    if !rest.is_empty() {
        out.push(Part::Text(rest));
    }
    Ok(out)
}

fn strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| strings(x, out)),
        _ => {}
    }
}

pub fn check(steps: &[MacroStep]) -> Result<(), String> {
    if steps.is_empty() || steps.len() > MAX_STEPS {
        return Err(format!("A macro has 1 to {MAX_STEPS} steps."));
    }
    for (i, step) in steps.iter().enumerate() {
        let here = |e: String| format!("Step {}: {e}", i + 1);
        if NOT_IN_MACROS.contains(&step.tool.as_str()) || super::NAMES.contains(&step.tool.as_str()) {
            return Err(here(format!("{} can't be used in a macro.", step.tool)));
        }
        if !step.args.is_object() {
            return Err(here("args must be an object.".into()));
        }
        let mut all = Vec::new();
        strings(&step.args, &mut all);
        for s in all {
            for p in parts(s).map_err(here)? {
                if matches!(p, Part::Step(n) if n > i) {
                    return Err(here("a step can only use results of steps before it.".into()));
                }
            }
        }
        // A value in a command line would be read by the shell. Scripts get JSON instead.
        let command = step.args.get("command").and_then(Value::as_str).unwrap_or_default();
        if step.tool == "shell" && command.contains("{{") {
            return Err(here(
                "values can't be put into a shell command. Use a fixed command, or a script tool, which gets its \
                 arguments as JSON."
                    .into(),
            ));
        }
    }
    Ok(())
}

/// Fill in one step's arguments. A string that is only a placeholder becomes the value itself.
pub fn fill(template: &Value, args: &Value, outputs: &[String]) -> Result<Value, String> {
    Ok(match template {
        Value::String(s) => {
            let value = |p: &Part| -> Result<Value, String> {
                Ok(match p {
                    Part::Text(t) => Value::String(t.to_string()),
                    Part::Step(n) => Value::String(outputs.get(n - 1).cloned().ok_or("That step has not run.")?),
                    Part::Arg(keys) => keys
                        .iter()
                        .try_fold(args, |v, k| v.get(k))
                        .cloned()
                        .unwrap_or(Value::Null),
                })
            };
            let ps = parts(s)?;
            if let [one] = ps.as_slice() {
                return value(one);
            }
            let mut out = String::new();
            for p in &ps {
                match value(p)? {
                    Value::String(t) => out.push_str(&t),
                    Value::Null => {}
                    v => out.push_str(&v.to_string()),
                }
            }
            Value::String(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|v| fill(v, args, outputs)).collect::<Result<_, _>>()?),
        // An argument the caller left out stays left out.
        Value::Object(o) => {
            let mut out = serde_json::Map::new();
            for (k, v) in o {
                let filled = fill(v, args, outputs)?;
                if !filled.is_null() || v.is_null() {
                    out.insert(k.clone(), filled);
                }
            }
            Value::Object(out)
        }
        v => v.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(tool: &str, args: Value) -> MacroStep {
        MacroStep {
            tool: tool.into(),
            args,
        }
    }

    #[test]
    fn templates_keep_types_and_drop_missing_values() {
        let args = json!({"path": "a b", "n": 3, "deep": {"x": [1]}});
        let out = ["one".to_string()];
        let t = json!({"p": "{{args.path}}", "n": "{{ args.n }}", "d": "{{args.deep.x}}", "gone": "{{args.nope}}",
            "s": "<{{args.n}}|{{steps.1.output}}|{{args.nope}}>", "k": true});
        assert_eq!(
            fill(&t, &args, &out).unwrap(),
            json!({"p": "a b", "n": 3, "d": [1], "s": "<3|one|>", "k": true})
        );
        // Filled-in text is not read again as a template.
        let args = json!({"path": "{{steps.1.output}}"});
        assert_eq!(
            fill(&json!("{{args.path}}"), &args, &out).unwrap(),
            json!("{{steps.1.output}}")
        );
    }

    #[test]
    fn unsafe_or_impossible_steps_are_refused() {
        check(&[
            step("grep", json!({"pattern": "{{args.x}}"})),
            step("write_file", json!({"content": "{{steps.1.output}}"})),
        ])
        .unwrap();
        check(&[step("shell", json!({"command": "cargo test"}))]).unwrap();
        for (bad, why) in [
            (vec![], "1 to"),
            (
                vec![step("shell", json!({"command": "git log {{args.x}}"}))],
                "shell command",
            ),
            (
                vec![step("grep", json!({"pattern": "{{steps.1.output}}"}))],
                "before it",
            ),
            (vec![step("grep", json!({"pattern": "{{env.HOME}}"}))], "is not"),
            (vec![step("grep", json!({"pattern": "{{args.x"}))], "has no"),
            (vec![step("create_tool", json!({}))], "can't be used"),
            (vec![step("ask_user", json!({}))], "can't be used"),
        ] {
            assert!(check(&bad).unwrap_err().contains(why), "{bad:?}");
        }
    }
}
