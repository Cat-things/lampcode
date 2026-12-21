//! A small HTML to text converter for `web_fetch`: headings, lists, links, code and tables come
//! out as light Markdown; scripts, styles and hidden parts are dropped. It never fails: broken
//! markup only makes the text less tidy.

/// Elements whose whole content is dropped.
const SKIP: &[&str] = &[
    "script", "style", "noscript", "svg", "template", "iframe", "head", "select", "canvas",
];
const BLOCK: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "main",
    "header",
    "footer",
    "nav",
    "aside",
    "ul",
    "ol",
    "dl",
    "dt",
    "dd",
    "table",
    "blockquote",
    "figure",
    "figcaption",
    "form",
    "fieldset",
    "details",
    "summary",
    "address",
    "hr",
];

struct Out {
    text: String,
    pre: usize,
}

impl Out {
    /// End the current line; `blank` asks for an empty line too.
    fn brk(&mut self, blank: bool) {
        while self.text.ends_with(' ') {
            self.text.pop();
        }
        if self.text.is_empty() {
            return;
        }
        let have = self.text.len() - self.text.trim_end_matches('\n').len();
        for _ in have..if blank { 2 } else { 1 } {
            self.text.push('\n');
        }
    }

    fn push(&mut self, s: &str) {
        if self.pre > 0 {
            self.text.push_str(s);
            return;
        }
        for c in s.chars() {
            if !c.is_whitespace() {
                self.text.push(c);
            } else if !self.text.is_empty() && !self.text.ends_with([' ', '\n']) {
                self.text.push(' ');
            }
        }
    }
}

fn entity(name: &str) -> Option<String> {
    if let Some(n) = name.strip_prefix('#') {
        let code = match n.strip_prefix(['x', 'X']) {
            Some(h) => u32::from_str_radix(h, 16).ok()?,
            None => n.parse().ok()?,
        };
        return char::from_u32(code).map(String::from);
    }
    Some(
        match name {
            "amp" => "&",
            "lt" => "<",
            "gt" => ">",
            "quot" => "\"",
            "apos" => "'",
            "nbsp" => " ",
            "ndash" => "–",
            "mdash" => "—",
            "hellip" => "…",
            "lsquo" => "‘",
            "rsquo" => "’",
            "ldquo" => "“",
            "rdquo" => "”",
            "copy" => "©",
            "reg" => "®",
            "trade" => "™",
            "times" => "×",
            "middot" => "·",
            "bull" => "•",
            "larr" => "←",
            "rarr" => "→",
            "laquo" => "«",
            "raquo" => "»",
            "para" => "¶",
            _ => return None,
        }
        .to_string(),
    )
}

fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        match end.and_then(|e| entity(&rest[1..e]).map(|t| (e, t))) {
            Some((e, t)) => {
                out.push_str(&t);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// End of the tag that starts at the beginning of `s`, quotes respected.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, b) in s.bytes().enumerate() {
        match (quote, b) {
            (Some(q), _) if q == b => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') if s[..i].trim_end().ends_with('=') => quote = Some(b),
            (None, b'>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before = lower[..at].chars().next_back().is_some_and(char::is_whitespace);
        let Some(v) = tag[from..].trim_start().strip_prefix('=').filter(|_| before) else {
            continue;
        };
        let v = v.trim_start();
        let v = match v.chars().next() {
            Some(q @ ('"' | '\'')) => v[1..].split(q).next()?,
            _ => v.split_whitespace().next()?,
        };
        return Some(decode(v));
    }
    None
}

pub fn title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let start = start + lower[start..].find('>')? + 1;
    let end = start + lower[start..].find("</title")?;
    let t = decode(&html[start..end])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!t.is_empty()).then_some(t)
}

/// Convert a page. `base` makes relative links absolute.
pub fn to_text(html: &str, base: &url::Url) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = Out {
        text: String::new(),
        pre: 0,
    };
    // Open links: where their text starts, and their address.
    let mut links: Vec<(usize, String)> = Vec::new();
    let mut i = 0;
    while i < html.len() {
        let Some(lt) = html[i..].find('<').map(|p| p + i) else {
            out.push(&decode(&html[i..]));
            break;
        };
        out.push(&decode(&html[i..lt]));
        let rest = &html[lt..];
        if rest.starts_with("<!--") {
            i = rest.find("-->").map_or(html.len(), |e| lt + e + 3);
            continue;
        }
        let closing = rest.starts_with("</");
        let name_at = lt + 1 + usize::from(closing);
        let name: &str = {
            let n = &lower[name_at..];
            &n[..n.bytes().position(|b| !b.is_ascii_alphanumeric()).unwrap_or(n.len())]
        };
        // A lone `<` is text.
        if name.is_empty() && !rest.starts_with("<!") && !rest.starts_with("<?") {
            out.push("<");
            i = lt + 1;
            continue;
        }
        let Some(end) = tag_end(rest) else { break };
        let tag = &rest[..end];
        i = lt + end + 1;
        if !closing && SKIP.contains(&name) && !tag.ends_with('/') {
            i = lower[i..].find(&format!("</{name}")).map_or(html.len(), |e| i + e);
            continue;
        }
        match name {
            "br" => {
                if out.pre > 0 {
                    out.text.push('\n');
                } else {
                    out.brk(false);
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                out.brk(true);
                if !closing {
                    let n = usize::from(name.as_bytes()[1] - b'0');
                    out.text.push_str(&"#".repeat(n));
                    out.text.push(' ');
                }
            }
            "li" => {
                out.brk(false);
                if !closing {
                    out.text.push_str("- ");
                }
            }
            "tr" => out.brk(false),
            "td" | "th" if closing => out.text.push_str(" | "),
            "pre" => {
                if closing {
                    if out.pre > 0 {
                        out.pre -= 1;
                        out.brk(false);
                        out.text.push_str("```");
                        out.brk(true);
                    }
                } else {
                    out.brk(true);
                    out.text.push_str("```\n");
                    out.pre += 1;
                }
            }
            "code" if out.pre == 0 => out.text.push('`'),
            "img" => {
                if let Some(alt) = attr(tag, "alt").filter(|a| !a.trim().is_empty()) {
                    out.push(&format!("[image: {}]", alt.trim()));
                }
            }
            "a" if !closing => links.push((out.text.len(), attr(tag, "href").unwrap_or_default())),
            "a" => {
                if let Some((from, href)) = links.pop()
                    && out.text.is_char_boundary(from)
                    && !out.text[from..].trim().is_empty()
                    && !href.is_empty()
                    && !href.starts_with('#')
                    && let Ok(u) = base.join(&href)
                    && matches!(u.scheme(), "http" | "https")
                {
                    let text = out.text.split_off(from);
                    let lead = text.len() - text.trim_start().len();
                    out.text.push_str(&text[..lead]);
                    out.text.push_str(&format!("[{}]({u})", text.trim()));
                    if text.ends_with(' ') {
                        out.text.push(' ');
                    }
                }
            }
            n if BLOCK.contains(&n) => out.brk(n == "p" || n == "table" || n == "blockquote"),
            _ => {}
        }
    }
    out.text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(h: &str) -> String {
        to_text(h, &url::Url::parse("https://docs.example/guide/").unwrap())
    }

    #[test]
    fn a_page_becomes_readable_markdown() {
        let html = r##"<!DOCTYPE html><html><head><title>A &amp; B</title><style>p{color:red}</style></head>
<body><nav><a href="/home">Home</a></nav><h1>Install</h1>
<p>Run <code>npm i</code> &mdash; it&#39;s   fast.<br>Then <a href="next.html" class="x">go on</a>.</p>
<script>if (a < b) { alert("</p>") }</script>
<pre><code>line 1
  line &lt;2&gt;</code></pre><ul><li>one</li><li>two <b>bold</b></li></ul>
<table><tr><th>K</th><th>V</th></tr><tr><td>a</td><td>1</td></tr></table><!-- secret --><a href="#top">top</a>
<a href="javascript:alert(1)">bad</a></body></html>"##;
        assert_eq!(title(html).unwrap(), "A & B");
        let t = conv(html);
        for want in [
            "[Home](https://docs.example/home)",
            "# Install\n\n",
            "Run `npm i` — it's fast.\nThen [go on](https://docs.example/guide/next.html).",
            "```\nline 1\n  line <2>\n```",
            "- one\n- two bold",
            "K | V |\na | 1 |",
        ] {
            assert!(t.contains(want), "missing {want:?} in:\n{t}");
        }
        for no in ["alert", "color", "secret", "#top", "javascript"] {
            assert!(!t.contains(no), "{no} in:\n{t}");
        }
    }

    #[test]
    fn broken_and_hostile_markup_does_not_panic() {
        for h in [
            "",
            "<",
            "a < b && c",
            "<a href=\"x",
            "<p",
            "</",
            "<script>never closed",
            "<!-- open",
            "&#xD800; &#99999999; &nope; &",
            "<a><a></a></a></a>",
            "</pre></pre>x",
            "é<é>ü</é>",
            "<a href='x'>é</a>",
            "<pre><br>İ<BR/>",
            "<p title='>'>x</p>",
            "<title>x",
        ] {
            conv(h);
            title(h);
        }
        assert_eq!(conv("a < b && c"), "a < b && c");
        assert_eq!(conv("<p title='>'>x</p>"), "x");
        let deep = "<a href=x>y".repeat(5000);
        conv(&deep);
    }
}
