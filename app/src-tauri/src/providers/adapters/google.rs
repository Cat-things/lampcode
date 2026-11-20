//! Pieces shared by the Gemini (Interactions API) and Vertex AI adapters.
//!
//! Both services use Google's "thought signature" mechanism: the model hands
//! back opaque signatures that must be returned with the conversation history
//! on the next turn, or the request can be rejected. [`ChatMessage`] has no
//! field for them, so they travel inside the tool call id, which the session
//! stores and replays verbatim: `"{call_id}|{sig1},{sig2}"`. Base64 signatures
//! contain neither `|` nor `,`, so the packing is unambiguous.

use crate::providers::{ChatMessage, Role};
use serde_json::Value;

const ID_SEP: char = '|';
const SIG_SEP: char = ',';

/// Build the id handed to the agent: the provider's call id plus signatures.
pub fn pack_call_id(id: &str, signatures: &[String]) -> String {
    if signatures.is_empty() {
        id.to_string()
    } else {
        format!("{id}{ID_SEP}{}", signatures.join(&SIG_SEP.to_string()))
    }
}

/// Split a packed id into the provider's call id and its signatures.
pub fn unpack_call_id(packed: &str) -> (&str, Vec<&str>) {
    match packed.split_once(ID_SEP) {
        Some((id, sigs)) => (id, sigs.split(SIG_SEP).filter(|s| !s.is_empty()).collect()),
        None => (packed, Vec::new()),
    }
}

/// Name of the function the tool result at `result_at` answers. Providers want
/// the name next to the result, and Vertex ids restart every turn, so the
/// lookup only considers the nearest preceding assistant turn that made a call
/// with this id, never an older turn.
pub fn tool_name_for<'a>(messages: &'a [ChatMessage], result_at: usize, packed_id: &str) -> Option<&'a str> {
    messages[..result_at.min(messages.len())]
        .iter()
        .rev()
        .filter(|m| m.role == Role::Assistant)
        .find_map(|m| m.tool_calls.iter().find(|c| c.id == packed_id))
        .map(|c| c.name.as_str())
}

/// Arguments JSON text to a value; an unparseable string becomes `{}`.
pub fn args_value(arguments: &str) -> Value {
    serde_json::from_str(arguments).unwrap_or_else(|_| serde_json::json!({}))
}

/// Vertex function declarations take an OpenAPI subset of JSON Schema, which
/// rejects some keywords agents commonly emit. Strip them recursively.
pub fn openapi_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, _)| !matches!(k.as_str(), "$schema" | "additionalProperties" | "$id"))
                .map(|(k, v)| (k.clone(), openapi_schema(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(openapi_schema).collect()),
        other => other.clone(),
    }
}

/// Map a Google error status name or code (`RESOURCE_EXHAUSTED`, 429, ...) to
/// the HTTP status the shared error mapping understands.
pub fn error_status(code: Option<&Value>, status_name: Option<&str>) -> u16 {
    if let Some(n) = code.and_then(Value::as_u64)
        && (400..600).contains(&n)
    {
        return n as u16;
    }
    let name = status_name
        .or_else(|| code.and_then(Value::as_str))
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.contains("exhausted") || name.contains("rate") || name.contains("quota") {
        429
    } else if name.contains("unauth") {
        401
    } else if name.contains("permission") {
        403
    } else if name.contains("invalid") || name.contains("bad_request") {
        400
    } else if name.contains("not_found") {
        404
    } else {
        500
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn call_ids_round_trip_with_and_without_signatures() {
        assert_eq!(pack_call_id("c1", &[]), "c1");
        assert_eq!(unpack_call_id("c1"), ("c1", vec![]));
        let packed = pack_call_id("c1", &["YWJj+/=".into(), "ZGVm".into()]);
        assert_eq!(unpack_call_id(&packed), ("c1", vec!["YWJj+/=", "ZGVm"]));
    }

    #[test]
    fn tool_name_comes_from_the_nearest_preceding_turn() {
        let call = |name: &str| crate::providers::ToolCall {
            id: "call_0".into(),
            name: name.into(),
            arguments: "{}".into(),
        };
        let asst = |name: &str| ChatMessage {
            tool_calls: vec![call(name)],
            ..ChatMessage::assistant("")
        };
        let msgs = vec![
            asst("ls"),
            ChatMessage::tool_result("call_0", "a"),
            asst("read_file"),
            ChatMessage::tool_result("call_0", "b"),
        ];
        assert_eq!(tool_name_for(&msgs, 1, "call_0"), Some("ls"));
        assert_eq!(tool_name_for(&msgs, 3, "call_0"), Some("read_file"));
        assert_eq!(tool_name_for(&msgs, 3, "other"), None);
    }

    #[test]
    fn openapi_schema_drops_unsupported_keywords_everywhere() {
        let s = json!({"$schema":"x","type":"object","additionalProperties":false,
            "properties":{"a":{"type":"object","additionalProperties":true,"items":[{"$schema":"y"}]}}});
        assert_eq!(
            openapi_schema(&s),
            json!({"type":"object","properties":{"a":{"type":"object","items":[{}]}}})
        );
    }

    #[test]
    fn error_status_understands_numbers_and_names() {
        assert_eq!(error_status(Some(&json!(429)), None), 429);
        assert_eq!(error_status(None, Some("RESOURCE_EXHAUSTED")), 429);
        assert_eq!(error_status(Some(&json!("invalid_request")), None), 400);
        assert_eq!(error_status(Some(&json!("gateway_timeout")), None), 500);
    }
}
