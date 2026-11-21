//! Guards for the ScoutCode integration: LampCode never reads another app's
//! config directory, and the vendored logo carries nothing active.

use std::path::{Path, PathBuf};

fn app_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if p.is_dir() {
            if matches!(name.as_str(), "node_modules" | "target" | "dist" | ".git" | "gen") {
                continue;
            }
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// Greps `app/` for the ScoutCode config directory name. Only this test file may
/// contain it (docs live outside `app/`).
#[test]
fn no_code_references_scoutcode_config() {
    let needle = ".scoutcode";
    let this = Path::new(file!()).file_name().unwrap().to_owned();
    let mut files = Vec::new();
    walk(&app_dir(), &mut files);
    let mut hits = Vec::new();
    for f in files {
        if f.file_name() == Some(this.as_os_str()) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&f)
            && text.to_lowercase().contains(needle)
        {
            hits.push(f.display().to_string());
        }
    }
    assert!(hits.is_empty(), "references to the ScoutCode config dir: {hits:?}");
}

#[test]
fn scoutcode_logo_has_nothing_active() {
    let svg = std::fs::read_to_string(app_dir().join("src/assets/providers/scoutcode.svg")).expect("logo bundled");
    let lower = svg.to_lowercase();
    assert!(lower.contains("<svg"));
    assert!(!lower.contains("<script"), "script tag");
    assert!(!lower.contains("<foreignobject"), "foreignObject");
    assert!(!lower.contains("javascript:"), "javascript url");
    assert!(!lower.contains("<image"), "embedded or linked image");
    // No event handler attributes such as onload= or onclick=.
    let bytes = lower.as_bytes();
    let mut i = 0;
    while let Some(pos) = lower[i..].find("on") {
        let at = i + pos;
        let prev_ws = at > 0 && bytes[at - 1].is_ascii_whitespace();
        if prev_ws {
            let rest = &lower[at..];
            let end = rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len());
            if rest[end..].starts_with('=') {
                panic!("event handler attribute: {}", &rest[..end]);
            }
        }
        i = at + 2;
    }
    // Only same-document references are allowed in href attributes; none are expected.
    for attr in ["href=\"", "xlink:href=\"", "src=\""] {
        let mut s = lower.as_str();
        while let Some(pos) = s.find(attr) {
            let v = &s[pos + attr.len()..];
            assert!(v.starts_with('#'), "external reference via {attr}");
            s = v;
        }
    }
    // Only the SVG namespace URL may appear as a URL.
    for part in lower.split("http").skip(1) {
        assert!(
            part.starts_with("://www.w3.org/2000/svg"),
            "external url: http{part:.40}"
        );
    }
}
