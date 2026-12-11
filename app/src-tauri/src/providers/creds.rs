//! Multi-part provider credentials. A provider whose login is more than one
//! string (a Google service account, AWS access keys) still has exactly one
//! secret in the key store: a JSON document. These types parse that document.
//!
//! Nothing here prints secret material: `Debug` redacts it and parse errors
//! name only the offending field, never its value.

use age::secrecy::{ExposeSecret, SecretString};
use serde_json::Value;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CredsError {
    #[error("the saved credentials are not valid JSON")]
    NotJson,
    #[error("the saved credentials are missing \"{0}\"")]
    Missing(&'static str),
}

fn parse_object(text: &str) -> Result<Value, CredsError> {
    match serde_json::from_str::<Value>(text) {
        Ok(v) if v.is_object() => Ok(v),
        _ => Err(CredsError::NotJson),
    }
}

fn field(v: &Value, name: &'static str) -> Result<String, CredsError> {
    v.get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .ok_or(CredsError::Missing(name))
}

fn optional(v: &Value, name: &str) -> Option<String> {
    v.get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Google service account key file, as downloaded from the Cloud console.
/// Extra fields in the file are ignored.
#[derive(Clone)]
pub struct ServiceAccount {
    pub client_email: String,
    pub token_uri: String,
    pub project_id: Option<String>,
    private_key: SecretString,
}

impl ServiceAccount {
    pub fn parse(text: &str) -> Result<Self, CredsError> {
        let v = parse_object(text)?;
        Ok(Self {
            client_email: field(&v, "client_email")?,
            token_uri: field(&v, "token_uri")?,
            project_id: optional(&v, "project_id"),
            private_key: SecretString::from(field(&v, "private_key")?),
        })
    }

    /// PEM text of the signing key.
    pub fn private_key_pem(&self) -> &str {
        self.private_key.expose_secret()
    }
}

impl fmt::Debug for ServiceAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceAccount")
            .field("client_email", &"[REDACTED]")
            .field("token_uri", &self.token_uri)
            .field("project_id", &self.project_id)
            .field("private_key", &"[REDACTED]")
            .finish()
    }
}

/// AWS access keys, saved as
/// `{"access_key_id": "...", "secret_access_key": "...", "session_token": "..."}`
/// where `session_token` is optional.
#[derive(Clone)]
pub struct AwsCreds {
    access_key_id: SecretString,
    secret_access_key: SecretString,
    session_token: Option<SecretString>,
}

impl AwsCreds {
    pub fn parse(text: &str) -> Result<Self, CredsError> {
        let v = parse_object(text)?;
        Ok(Self {
            access_key_id: SecretString::from(field(&v, "access_key_id")?),
            secret_access_key: SecretString::from(field(&v, "secret_access_key")?),
            session_token: optional(&v, "session_token").map(SecretString::from),
        })
    }

    pub fn new(access_key_id: String, secret_access_key: String, session_token: Option<String>) -> Self {
        Self {
            access_key_id: SecretString::from(access_key_id),
            secret_access_key: SecretString::from(secret_access_key),
            session_token: session_token.map(SecretString::from),
        }
    }

    /// The same JSON document `parse` reads, for handing resolved credentials
    /// to an adapter through the endpoint's single key slot.
    pub fn to_secret_json(&self) -> SecretString {
        let mut v = serde_json::json!({
            "access_key_id": self.access_key_id(),
            "secret_access_key": self.secret_access_key(),
        });
        if let Some(t) = self.session_token() {
            v["session_token"] = t.into();
        }
        SecretString::from(v.to_string())
    }

    pub fn access_key_id(&self) -> &str {
        self.access_key_id.expose_secret()
    }

    pub fn secret_access_key(&self) -> &str {
        self.secret_access_key.expose_secret()
    }

    pub fn session_token(&self) -> Option<&str> {
        self.session_token.as_ref().map(|t| t.expose_secret())
    }
}

impl fmt::Debug for AwsCreds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsCreds")
            .field("access_key_id", &"[REDACTED]")
            .field("secret_access_key", &"[REDACTED]")
            .field("session_token", &self.session_token.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEM: &str = "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkq\n-----END PRIVATE KEY-----\n";

    fn sa_json() -> String {
        serde_json::json!({
            "type": "service_account",
            "project_id": "my-proj",
            "private_key_id": "abc",
            "private_key": PEM,
            "client_email": "bot@my-proj.iam.gserviceaccount.com",
            "token_uri": "https://oauth2.example.com/token",
        })
        .to_string()
    }

    #[test]
    fn service_account_parses_and_ignores_extra_fields() {
        let sa = ServiceAccount::parse(&sa_json()).unwrap();
        assert_eq!(sa.client_email, "bot@my-proj.iam.gserviceaccount.com");
        assert_eq!(sa.token_uri, "https://oauth2.example.com/token");
        assert_eq!(sa.project_id.as_deref(), Some("my-proj"));
        assert_eq!(sa.private_key_pem(), PEM.trim(), "surrounding whitespace is trimmed");
    }

    #[test]
    fn service_account_debug_hides_key_and_email() {
        let sa = ServiceAccount::parse(&sa_json()).unwrap();
        let shown = format!("{sa:?} {sa:#?}");
        assert!(!shown.contains("MIIEvQIBADANBgkq"), "{shown}");
        assert!(!shown.contains("bot@my-proj"), "{shown}");
        assert!(shown.contains("[REDACTED]"));
    }

    #[test]
    fn aws_creds_parse_with_and_without_session_token() {
        let a = AwsCreds::parse(r#"{"access_key_id":"AKIDEXAMPLE","secret_access_key":"wJalrXUtnFEMI"}"#).unwrap();
        assert_eq!(a.access_key_id(), "AKIDEXAMPLE");
        assert_eq!(a.secret_access_key(), "wJalrXUtnFEMI");
        assert_eq!(a.session_token(), None);
        let b = AwsCreds::parse(
            r#"{"access_key_id":"AKIDEXAMPLE","secret_access_key":"wJalrXUtnFEMI","session_token":"tok123"}"#,
        )
        .unwrap();
        assert_eq!(b.session_token(), Some("tok123"));
    }

    #[test]
    fn aws_debug_hides_every_secret() {
        let a = AwsCreds::parse(
            r#"{"access_key_id":"AKIDEXAMPLE","secret_access_key":"wJalrXUtnFEMI","session_token":"tok123"}"#,
        )
        .unwrap();
        let shown = format!("{a:?} {a:#?}");
        for secret in ["AKIDEXAMPLE", "wJalrXUtnFEMI", "tok123"] {
            assert!(!shown.contains(secret), "{shown}");
        }
    }

    #[test]
    fn errors_name_the_field_but_never_echo_values() {
        assert_eq!(AwsCreds::parse("nope").unwrap_err(), CredsError::NotJson);
        assert_eq!(AwsCreds::parse("[1]").unwrap_err(), CredsError::NotJson);
        assert_eq!(
            AwsCreds::parse(r#"{"access_key_id":"AKIDEXAMPLE"}"#).unwrap_err(),
            CredsError::Missing("secret_access_key")
        );
        // A wrongly typed secret must not leak through the error text.
        let err = AwsCreds::parse(r#"{"access_key_id":"AKIDEXAMPLE","secret_access_key":12345}"#).unwrap_err();
        assert!(!err.to_string().contains("12345"));
        assert_eq!(
            ServiceAccount::parse(r#"{"client_email":"a@b","token_uri":"https://x"}"#).unwrap_err(),
            CredsError::Missing("private_key")
        );
    }
}
