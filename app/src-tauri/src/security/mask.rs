//! Removes known secret values from output before anyone sees it (Milestone 7.6). Unlike
//! `redact`, which guesses by shape, this knows the exact values, so it also finds them encoded
//! (base64, hex, URL, JSON) and broken up by line wraps or terminal color codes. A command that
//! transforms a value in another way can still leak it, which is why every use is approved.

use crate::pty::base64;
use age::secrecy::{ExposeSecret, SecretString};

/// Shorter pieces would match ordinary text.
const MIN_NEEDLE: usize = 6;

struct Needle {
    bytes: Vec<u8>,
    label: String,
    any_case: bool,
}

#[derive(Default)]
pub struct Mask {
    /// Longest first, so a value wins over its own parts.
    needles: Vec<Needle>,
    first: Vec<u8>,
}

impl std::fmt::Debug for Mask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Mask({} patterns)", self.needles.len())
    }
}

fn url_encode(v: &str) -> String {
    let keep = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    v.bytes()
        .map(|b| {
            if keep(b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn encodings(v: &str) -> Vec<(String, bool)> {
    let mut out = vec![(v.to_string(), false)];
    // Output drops line breaks before matching; so must the value.
    out.push((v.replace(['\r', '\n'], ""), false));
    out.extend(v.lines().filter(|l| l.len() >= 16).map(|l| (l.to_string(), false)));
    let json = serde_json::to_string(v).unwrap_or_default();
    out.push((json.trim_matches('"').to_string(), false));
    out.push((url_encode(v), true));
    out.push((v.bytes().map(|b| format!("{b:02x}")).collect(), true));
    // Inside a longer text a value can start at any of three positions of a base64 group; only
    // the groups made of nothing but the value are looked for.
    let bytes = v.as_bytes();
    for skip in 0..3 {
        let rest = &bytes[skip.min(bytes.len())..];
        let whole = base64(&rest[..rest.len() / 3 * 3]);
        out.push((whole.replace('+', "-").replace('/', "_"), false));
        out.push((whole, false));
    }
    out
}

/// Output without line breaks and terminal codes, with the place each byte came from. The last
/// value is where an unfinished terminal code starts, if one does.
fn skeleton(text: &[u8]) -> (Vec<u8>, Vec<usize>, Option<usize>) {
    let (mut out, mut at) = (Vec::with_capacity(text.len()), Vec::with_capacity(text.len()));
    let mut i = 0;
    while i < text.len() {
        match text[i] {
            b'\r' | b'\n' => i += 1,
            0x1b => {
                let start = i;
                let end = match text.get(i + 1) {
                    None => None,
                    Some(b'[') => text[i + 2..]
                        .iter()
                        .position(|b| (0x40..=0x7e).contains(b))
                        .map(|p| i + 3 + p),
                    Some(b']') => text[i + 2..].iter().position(|b| *b == 7 || *b == 0x1b).map(|p| {
                        let e = i + 2 + p;
                        if text[e] == 7 { e + 1 } else { e + 2 }
                    }),
                    Some(_) => Some(i + 2),
                };
                match end {
                    Some(e) => i = e,
                    // A real code is short; anything longer is text.
                    None if text.len() - start < 256 => return (out, at, Some(start)),
                    None => i += 1,
                }
            }
            b => {
                out.push(b);
                at.push(i);
                i += 1;
            }
        }
    }
    (out, at, None)
}

impl Mask {
    pub fn new(values: &[(String, SecretString)]) -> Self {
        let mut needles: Vec<Needle> = Vec::new();
        for (name, value) in values {
            for (text, any_case) in encodings(value.expose_secret()) {
                let bytes = text.into_bytes();
                if bytes.len() >= MIN_NEEDLE && !needles.iter().any(|n| n.bytes == bytes) {
                    needles.push(Needle {
                        bytes,
                        label: format!("[vault:{name}]"),
                        any_case,
                    });
                }
            }
        }
        needles.sort_by_key(|n| std::cmp::Reverse(n.bytes.len()));
        let mut first: Vec<u8> = Vec::new();
        for n in &needles {
            first.push(n.bytes[0]);
            if n.any_case {
                first.push(n.bytes[0].to_ascii_uppercase());
                first.push(n.bytes[0].to_ascii_lowercase());
            }
        }
        first.sort_unstable();
        first.dedup();
        Self { needles, first }
    }

    pub fn is_empty(&self) -> bool {
        self.needles.is_empty()
    }

    fn eq(n: &Needle, a: &[u8], b: &[u8]) -> bool {
        if n.any_case { a.eq_ignore_ascii_case(b) } else { a == b }
    }

    /// Matches as (first, last) byte positions in the original text plus the label, and where
    /// the text ends in something that could still become a match.
    fn scan(&self, text: &str) -> (Vec<(usize, usize, &str)>, usize) {
        let (skel, at, open) = skeleton(text.as_bytes());
        let mut found = Vec::new();
        let mut held = open.unwrap_or(text.len());
        let mut i = 0;
        while i < skel.len() {
            if self.first.binary_search(&skel[i]).is_err() {
                i += 1;
                continue;
            }
            let rest = &skel[i..];
            if let Some(n) = self
                .needles
                .iter()
                .find(|n| rest.len() >= n.bytes.len() && Self::eq(n, &rest[..n.bytes.len()], &n.bytes))
            {
                let end = i + n.bytes.len() - 1;
                found.push((at[i], at[end], n.label.as_str()));
                i = end + 1;
                continue;
            }
            let partial = |n: &&Needle| rest.len() < n.bytes.len() && Self::eq(n, rest, &n.bytes[..rest.len()]);
            if self.needles.iter().any(|n| partial(&n)) {
                held = held.min(at[i]);
                break;
            }
            i += 1;
        }
        (found, held)
    }

    fn replace(text: &str, found: &[(usize, usize, &str)]) -> String {
        let mut out = String::with_capacity(text.len());
        let mut from = 0;
        for (start, last, label) in found {
            out.push_str(&text[from..*start]);
            out.push_str(label);
            from = last + 1;
        }
        out.push_str(&text[from..]);
        out
    }

    pub fn apply(&self, text: &str) -> String {
        if self.is_empty() {
            return text.to_string();
        }
        // `scan` stops at a possible beginning of a match; in a finished text that is not one, so
        // go on after it.
        let mut out = String::new();
        let mut rest = text;
        loop {
            let (found, held) = self.scan(rest);
            out.push_str(&Self::replace(&rest[..held], &found));
            let Some(c) = rest[held..].chars().next() else {
                return out;
            };
            out.push(c);
            rest = &rest[held + c.len_utf8()..];
        }
    }
}

/// Masks output that arrives in pieces: an end that could be the start of a secret waits for
/// the next piece.
pub struct MaskStream {
    mask: std::sync::Arc<Mask>,
    pending: String,
}

impl MaskStream {
    pub fn new(mask: std::sync::Arc<Mask>) -> Self {
        Self {
            mask,
            pending: String::new(),
        }
    }

    pub fn push(&mut self, text: &str) -> String {
        if self.mask.is_empty() {
            return text.to_string();
        }
        self.pending.push_str(text);
        let (found, held) = self.mask.scan(&self.pending);
        let out = Mask::replace(&self.pending[..held], &found);
        self.pending.drain(..held);
        out
    }

    pub fn finish(&mut self) -> String {
        self.mask.apply(&std::mem::take(&mut self.pending))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const SECRET: &str = "s3cr3t/Va+lue \"q\"&x=9";

    fn mask() -> Arc<Mask> {
        Arc::new(Mask::new(&[("TOKEN".into(), SecretString::from(SECRET))]))
    }

    fn forms() -> Vec<String> {
        let hex: String = SECRET.bytes().map(|b| format!("{b:02x}")).collect();
        vec![
            SECRET.into(),
            hex.to_uppercase(),
            hex,
            url_encode(SECRET),
            url_encode(SECRET).to_lowercase(),
            serde_json::to_string(SECRET).unwrap(),
            // What `echo "$TOKEN" | base64` and a Basic auth header produce.
            base64(format!("{SECRET}\n").as_bytes()),
            base64(format!("u:{SECRET}").as_bytes()),
            base64(format!("user:{SECRET}").as_bytes()),
            base64(SECRET.as_bytes()).replace('+', "-").replace('/', "_"),
        ]
    }

    #[test]
    fn every_encoding_is_found() {
        for f in forms() {
            let out = mask().apply(&format!("before {f} after"));
            assert!(out.contains("[vault:TOKEN]"), "{f} -> {out}");
            assert!(out.starts_with("before ") && out.ends_with(" after"), "{out}");
        }
        assert_eq!(mask().apply("nothing s3cr here"), "nothing s3cr here");
        assert_eq!(Mask::default().apply(SECRET), SECRET);
    }

    #[test]
    fn wraps_and_color_codes_do_not_hide_a_value() {
        let (a, b) = SECRET.split_at(7);
        for sep in [
            "\r\n",
            "\n",
            "\x1b[31m",
            "\x1b[0m\x1b[1;32m",
            "\x1b]0;t\x07",
            "\x1b]0;t\x1b\\",
        ] {
            let out = mask().apply(&format!("x {a}{sep}{b} y"));
            assert_eq!(out, "x [vault:TOKEN] y", "{sep:?}");
        }
    }

    #[test]
    fn a_value_split_across_chunks_never_comes_out() {
        for f in forms() {
            let text = format!("é one {f}\r\ntwo {f}{f} s3cr3t é");
            let want = mask().apply(&text);
            for size in 1..text.len() {
                let mut s = MaskStream::new(mask());
                let mut out = String::new();
                let chars: Vec<char> = text.chars().collect();
                for c in chars.chunks(size) {
                    out.push_str(&s.push(&c.iter().collect::<String>()));
                }
                out.push_str(&s.finish());
                assert_eq!(out, want, "chunks of {size}");
            }
        }
    }

    #[test]
    fn ordinary_output_is_not_held_back() {
        let mut s = MaskStream::new(mask());
        assert_eq!(s.push("Continue? "), "Continue? ");
        assert_eq!(s.push("a\x1b[3"), "a");
        assert_eq!(s.push("1mb"), "\x1b[31mb");
    }

    #[test]
    fn a_key_with_several_lines_is_found_whole_and_by_line() {
        let key = "-----BEGIN X-----\nabcdefghijklmnopqrstuvwx\nyzabcdefghijklmnopqrstuv\n-----END X-----";
        let m = Mask::new(&[("K".into(), SecretString::from(key))]);
        assert_eq!(m.apply(&key.replace('\n', "\r\n")), "[vault:K]");
        assert_eq!(m.apply("got abcdefghijklmnopqrstuvwx ok"), "got [vault:K] ok");
        assert!(!format!("{m:?}").contains("abcdef"));
    }
}
