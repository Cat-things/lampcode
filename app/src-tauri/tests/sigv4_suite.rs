//! The signer against AWS's published SigV4 signing test suite (awslabs/aws-c-auth,
//! tests/aws-signing-test-suite/v4, Apache-2.0 test data, see THIRD_PARTY_NOTICES.md).
//! Each case folder holds the request, the signing context and the expected
//! canonical request, string to sign and Authorization header.

use chrono::{DateTime, Utc};
use lampcode_lib::providers::adapters::sigv4::{SignRequest, sign};
use lampcode_lib::providers::creds::AwsCreds;
use std::path::PathBuf;

fn suite_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sigv4")
}

struct Case {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: String,
}

fn parse_request(text: &str) -> Case {
    let text = text.replace("\r\n", "\n");
    let (head, body) = text.split_once("\n\n").unwrap_or((text.trim_end(), ""));
    let mut lines = head.lines();
    let first = lines.next().unwrap();
    let (method, rest) = first.split_once(' ').unwrap();
    let target = rest.strip_suffix(" HTTP/1.1").unwrap();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if line.starts_with([' ', '\t']) {
            // Folded continuation of the previous header value.
            headers.last_mut().unwrap().1.push_str(&format!("\n{line}"));
        } else {
            let (k, v) = line.split_once(':').unwrap();
            headers.push((k.to_string(), v.to_string()));
        }
    }
    Case {
        method: method.into(),
        path: path.into(),
        query: query.into(),
        headers,
        body: body.into(),
    }
}

#[test]
fn signer_matches_every_case_of_the_aws_suite() {
    let mut names: Vec<_> = std::fs::read_dir(suite_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert!(names.len() >= 15, "fixtures missing: {names:?}");
    for name in names {
        let dir = suite_dir().join(&name);
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap().replace("\r\n", "\n");
        let ctx: serde_json::Value = serde_json::from_str(&read("context.json")).unwrap();
        let case = parse_request(&read("request.txt"));
        let c = &ctx["credentials"];
        let creds = AwsCreds::new(
            c["access_key_id"].as_str().unwrap().into(),
            c["secret_access_key"].as_str().unwrap().into(),
            c["token"].as_str().map(String::from),
        );
        let time: DateTime<Utc> = ctx["timestamp"].as_str().unwrap().parse().unwrap();
        let signed = sign(&SignRequest {
            creds: &creds,
            region: ctx["region"].as_str().unwrap(),
            service: ctx["service"].as_str().unwrap(),
            method: &case.method,
            path: &case.path,
            query: &case.query,
            headers: &case.headers,
            body: case.body.as_bytes(),
            time,
            content_sha256_header: ctx["sign_body"].as_bool().unwrap(),
        });
        assert_eq!(
            signed.canonical_request,
            read("header-canonical-request.txt").trim_end(),
            "{name}: canonical request"
        );
        assert_eq!(
            signed.string_to_sign,
            read("header-string-to-sign.txt").trim_end(),
            "{name}: string to sign"
        );
        let expected_auth = read("header-signed-request.txt")
            .lines()
            .find_map(|l| l.strip_prefix("Authorization:").map(String::from))
            .unwrap();
        assert_eq!(signed.authorization, expected_auth, "{name}: authorization");
    }
}
