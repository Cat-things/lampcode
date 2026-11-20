//! AWS Signature Version 4 request signing (header based, non-S3).
//!
//! Written in-tree on top of `aws-lc-rs` (already part of the build through
//! rustls) instead of pulling in the `aws-sigv4` crate and its smithy runtime
//! tree. Verified against AWS's published signing test suite, see
//! `tests/sigv4_suite.rs`.
//!
//! Docs: https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv4-create-signed-request.html
//! (checked 2026-11-20).

use crate::providers::creds::AwsCreds;
use aws_lc_rs::{digest, hmac};
use chrono::{DateTime, Utc};

/// One request to sign. `path` and `query` are exactly as they will be sent
/// on the wire (the path is encoded once more when canonicalised, which is how
/// non-S3 services expect it). `headers` must include `host`.
pub struct SignRequest<'a> {
    pub creds: &'a AwsCreds,
    pub region: &'a str,
    pub service: &'a str,
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
    pub time: DateTime<Utc>,
    /// Also send and sign `x-amz-content-sha256` (required by S3 only).
    pub content_sha256_header: bool,
}

/// Headers to add to the outgoing request, plus the intermediate values the
/// test suite compares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub amz_date: String,
    pub authorization: String,
    pub security_token: Option<String>,
    pub content_sha256: Option<String>,
    pub canonical_request: String,
    pub string_to_sign: String,
}

const ALGORITHM: &str = "AWS4-HMAC-SHA256";

fn sha256_hex(data: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, data).as_ref())
}

fn hmac(key: &[u8], data: &[u8]) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Percent-encode everything except RFC 3986 unreserved characters (and `/`
/// when `keep_slash`), with upper case hex.
fn encode(input: &[u8], keep_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') || (keep_slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Remove `.`, `..` and empty segments, keeping a trailing slash.
fn normalize_path(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(s),
        }
    }
    let mut out = format!("/{}", segments.join("/"));
    if path.ends_with('/') && !out.ends_with('/') {
        out.push('/');
    }
    out
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (
            b[i],
            b.get(i + 1).and_then(|&c| hex(c)),
            b.get(i + 2).and_then(|&c| hex(c)),
        ) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, _, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn canonical_query(query: &str) -> String {
    let mut pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            let dec = |s: &str| percent_decode(s);
            (encode(&dec(k), false), encode(&dec(v), false))
        })
        .collect();
    pairs.sort();
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// Trim and collapse runs of whitespace (including folded continuation lines).
fn clean_value(v: &str) -> String {
    v.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn sign(r: &SignRequest) -> Signed {
    let amz_date = r.time.format("%Y%m%dT%H%M%SZ").to_string();
    let date = &amz_date[..8];
    let payload_hash = sha256_hex(r.body);

    let mut all: Vec<(String, String)> = r.headers.to_vec();
    all.push(("x-amz-date".into(), amz_date.clone()));
    if let Some(t) = r.creds.session_token() {
        all.push(("x-amz-security-token".into(), t.to_string()));
    }
    if r.content_sha256_header {
        all.push(("x-amz-content-sha256".into(), payload_hash.clone()));
    }
    let mut canon: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for (k, v) in &all {
        canon
            .entry(k.trim().to_ascii_lowercase())
            .or_default()
            .push(clean_value(v));
    }
    let canonical_headers: String = canon
        .iter()
        .map(|(k, v)| {
            format!(
                "{k}:{}
",
                v.join(",")
            )
        })
        .collect();
    let signed_headers = canon.keys().cloned().collect::<Vec<_>>().join(";");

    let canonical_request = format!(
        "{}
{}
{}
{}
{}
{}",
        r.method,
        encode(normalize_path(r.path).as_bytes(), true),
        canonical_query(r.query),
        canonical_headers,
        signed_headers,
        payload_hash
    );
    let scope = format!("{date}/{}/{}/aws4_request", r.region, r.service);
    let string_to_sign = format!(
        "{ALGORITHM}
{amz_date}
{scope}
{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let k_date = hmac(
        format!("AWS4{}", r.creds.secret_access_key()).as_bytes(),
        date.as_bytes(),
    );
    let k_region = hmac(k_date.as_ref(), r.region.as_bytes());
    let k_service = hmac(k_region.as_ref(), r.service.as_bytes());
    let k_signing = hmac(k_service.as_ref(), b"aws4_request");
    let signature = hex(hmac(k_signing.as_ref(), string_to_sign.as_bytes()).as_ref());

    Signed {
        authorization: format!(
            "{ALGORITHM} Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            r.creds.access_key_id()
        ),
        amz_date,
        security_token: r.creds.session_token().map(String::from),
        content_sha256: r.content_sha256_header.then_some(payload_hash),
        canonical_request,
        string_to_sign,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn creds(token: Option<&str>) -> AwsCreds {
        // These are AWS's published documentation values, assembled at runtime.
        let secret = ["wJalrXUtnFEMI/K7MDENG", "+bPxRfiCYEXAMPLEKEY"].concat();
        let mut j = serde_json::json!({"access_key_id": "AKIDEXAMPLE", "secret_access_key": secret});
        if let Some(t) = token {
            j["session_token"] = t.into();
        }
        AwsCreds::parse(&j.to_string()).unwrap()
    }

    fn base<'a>(c: &'a AwsCreds, headers: &'a [(String, String)]) -> SignRequest<'a> {
        SignRequest {
            creds: c,
            region: "us-east-1",
            service: "service",
            method: "GET",
            path: "/",
            query: "",
            headers,
            body: b"",
            time: Utc.with_ymd_and_hms(2015, 8, 30, 12, 36, 0).unwrap(),
            content_sha256_header: false,
        }
    }

    /// The worked example from the SigV4 documentation (IAM ListUsers).
    #[test]
    fn documented_iam_list_users_example() {
        let c = creds(None);
        let headers = vec![
            (
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded; charset=utf-8".to_string(),
            ),
            ("Host".to_string(), "iam.amazonaws.com".to_string()),
        ];
        let s = sign(&SignRequest {
            service: "iam",
            query: "Action=ListUsers&Version=2010-05-08",
            ..base(&c, &headers)
        });
        assert_eq!(
            s.canonical_request,
            "GET\n/\nAction=ListUsers&Version=2010-05-08\ncontent-type:application/x-www-form-urlencoded; charset=utf-8\nhost:iam.amazonaws.com\nx-amz-date:20150830T123600Z\n\ncontent-type;host;x-amz-date\ne3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert!(
            s.string_to_sign
                .ends_with("\nf536975d06c0309214f805bb90ccff089219ecd68b2577efef23edd43b7e1a59")
        );
        assert_eq!(
            s.authorization,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, SignedHeaders=content-type;host;x-amz-date, Signature=5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7"
        );
    }

    #[test]
    fn pre_encoded_path_is_encoded_again() {
        // Bedrock model ids carry ':'; the wire path has %3A and the canonical
        // path must have %253A.
        let c = creds(None);
        let headers = vec![(
            "host".to_string(),
            "bedrock-runtime.us-east-1.amazonaws.com".to_string(),
        )];
        let s = sign(&SignRequest {
            method: "POST",
            path: "/model/anthropic.claude-v2%3A1/converse-stream",
            body: b"{}",
            ..base(&c, &headers)
        });
        assert!(
            s.canonical_request
                .starts_with("POST\n/model/anthropic.claude-v2%253A1/converse-stream\n\n"),
            "{}",
            s.canonical_request
        );
    }

    #[test]
    fn session_token_is_signed_and_returned() {
        let c = creds(Some("tok"));
        let headers = vec![("host".to_string(), "example.amazonaws.com".to_string())];
        let s = sign(&base(&c, &headers));
        assert_eq!(s.security_token.as_deref(), Some("tok"));
        assert!(
            s.authorization
                .contains("SignedHeaders=host;x-amz-date;x-amz-security-token")
        );
    }

    #[test]
    fn query_is_sorted_and_strictly_encoded() {
        let c = creds(None);
        let headers = vec![("host".to_string(), "example.amazonaws.com".to_string())];
        let s = sign(&SignRequest {
            query: "b=2&a=x y&a=1&c=%2F+",
            ..base(&c, &headers)
        });
        let line = s.canonical_request.lines().nth(2).unwrap();
        assert_eq!(line, "a=1&a=x%20y&b=2&c=%2F%2B");
    }
}
