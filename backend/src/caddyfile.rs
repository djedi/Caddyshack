//! Minimal Caddyfile block locator: finds the lines belonging to a site so they can be removed.

use std::collections::HashMap;
use std::ops::Range;

#[derive(Debug)]
pub struct Target {
    /// Line ranges (0-based, end exclusive) to delete.
    pub ranges: Vec<Range<usize>>,
    pub hosts: Vec<String>,
    pub parent: Option<String>,
    pub text: String,
}

/// Brace depth change for one line, ignoring comments and quoted strings.
pub(crate) fn brace_delta(line: &str) -> i32 {
    let mut d = 0;
    let mut quote: Option<char> = None;
    let mut prev_ws = true;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == '\\' && q == '"' {
                    chars.next();
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '`' => quote = Some(c),
                '#' if prev_ws => break,
                '{' => d += 1,
                '}' => d -= 1,
                _ => {}
            },
        }
        prev_ws = c.is_whitespace();
    }
    d
}

/// Split a line into its code and trailing `#` comment (from the `#` to the end of the line),
/// using `brace_delta`'s scanning rules: a `#` starts a comment only outside quotes and after
/// whitespace or at the start of the line.
pub(crate) fn split_comment(line: &str) -> (&str, Option<&str>) {
    let mut quote: Option<char> = None;
    let mut prev_ws = true;
    let mut chars = line.char_indices();
    while let Some((i, c)) = chars.next() {
        match quote {
            Some(q) => {
                if c == '\\' && q == '"' {
                    chars.next();
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '`' => quote = Some(c),
                '#' if prev_ws => return (&line[..i], Some(&line[i..])),
                _ => {}
            },
        }
        prev_ws = c.is_whitespace();
    }
    (line, None)
}

pub fn normalize_host(a: &str) -> String {
    // Caddy removes enclosing quotes when tokenizing, so `"a.com"` is the address a.com.
    let a = a.trim();
    let a = ['"', '`'].iter().find_map(|q| a.strip_prefix(*q).and_then(|r| r.strip_suffix(*q))).unwrap_or(a);
    let a = a.trim().trim_start_matches("https://").trim_start_matches("http://");
    let a = a.split('/').next().unwrap_or(a);
    let a = match a.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => a,
    };
    a.to_ascii_lowercase()
}

/// Index of the line where the block opened at `start` closes.
pub(crate) fn block_end(lines: &[&str], start: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, l) in lines.iter().enumerate().skip(start) {
        depth += brace_delta(l);
        if depth <= 0 {
            return Some(i);
        }
    }
    None
}

/// Extend a start line upwards over directly-attached comment lines.
fn with_comments(lines: &[&str], mut start: usize) -> usize {
    while start > 0 && lines[start - 1].trim_start().starts_with('#') {
        start -= 1;
    }
    start
}

pub(crate) struct Site {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) hosts: Vec<String>,
    pub(crate) header: String,
    pub(crate) nested: Vec<Nested>,
}

pub(crate) fn parse(lines: &[&str]) -> Vec<Site> {
    let mut sites = vec![];
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        let opens = brace_delta(lines[i]) > 0;
        if t.is_empty() || t.starts_with('#') || !opens {
            i += 1;
            continue;
        }
        let Some(end) = block_end(lines, i) else { break };
        let header = t[..t.find('{').unwrap_or(t.len())].trim().to_string();
        if !header.is_empty() && !header.starts_with('(') {
            let hosts = header_line_hosts(lines[i]);
            sites.push(Site { start: i, end, hosts, header, nested: nested_hosts(lines, i, end) });
        }
        i = end + 1;
    }
    sites
}

/// A nested site: a host matcher and its `handle @name { ... }` directly inside a site block.
/// Line indices are inclusive.
pub(crate) struct Nested {
    pub(crate) matcher: (usize, usize),
    pub(crate) handle: (usize, usize),
    pub(crate) hosts: Vec<String>,
}

/// `@name host a b` (or `@name { host a b }`) + `handle @name { ... }` pairs directly inside a
/// site block. Uses the same word and matcher parsing as validation (`single_nested_hosts`).
fn nested_hosts(lines: &[&str], start: usize, end: usize) -> Vec<Nested> {
    let mut matchers: HashMap<String, ((usize, usize), Vec<String>)> = HashMap::new();
    let mut out = vec![];
    let mut i = start + 1;
    while i < end {
        let ws = tokens(lines[i]);
        let opens = brace_delta(lines[i]) > 0;
        let close = if opens { block_end(lines, i).filter(|e| *e < end) } else { Some(i) };
        let Some(e) = close else { break };
        if ws.first().is_some_and(|w| w.starts_with('@')) {
            let hosts = matcher_hosts(&lines[i..=e].join("\n"));
            if !hosts.is_empty() {
                matchers.insert(ws[0].clone(), ((i, e), hosts));
            }
        } else if ws.len() == 3 && ws[0] == "handle" && ws[2] == "{" {
            if let Some((m, hosts)) = matchers.get(&ws[1]) {
                out.push(Nested { matcher: *m, handle: (i, e), hosts: hosts.clone() });
            }
        }
        i = e + 1;
    }
    out
}

pub fn find(content: &str, host: &str) -> Result<Target, String> {
    let host = normalize_host(host);
    let lines: Vec<&str> = content.lines().collect();
    let sites = parse(&lines);
    let text = |rs: &[Range<usize>]| rs.iter().map(|r| lines[r.clone()].join("\n")).collect::<Vec<_>>().join("\n…\n");

    for s in &sites {
        for n in &s.nested {
            if n.hosts.contains(&host) {
                let ((ms, me), (hs, he)) = (n.matcher, n.handle);
                let mut ranges = vec![with_comments(&lines, ms)..me + 1, hs..he + 1];
                if me + 1 == hs {
                    ranges = vec![ranges[0].start..he + 1];
                }
                return Ok(Target { text: text(&ranges), ranges, hosts: n.hosts.clone(), parent: Some(s.header.clone()) });
            }
        }
    }
    for s in &sites {
        if s.hosts.contains(&host) {
            if !s.nested.is_empty() {
                return Err(format!("{} contains {} nested site(s); remove those first", s.header, s.nested.len()));
            }
            let ranges = vec![with_comments(&lines, s.start)..s.end + 1];
            return Ok(Target { text: text(&ranges), ranges, hosts: s.hosts.clone(), parent: None });
        }
    }
    Err(format!("No block for {host} found in the Caddyfile"))
}

/// Remove the target's lines, tidying up doubled blank lines left behind.
pub fn remove(content: &str, t: &Target) -> String {
    let lines: Vec<&str> = content.lines().collect();
    let mut out: Vec<&str> = vec![];
    let removed = |i: usize| t.ranges.iter().any(|r| r.contains(&i));
    for (i, l) in lines.iter().enumerate() {
        if removed(i) {
            continue;
        }
        // Only collapse a blank line left doubled by the removal, not elsewhere in the file.
        let after_removal = i > 0 && removed(i - 1);
        if after_removal && l.trim().is_empty() && out.last().is_none_or(|p| p.trim().is_empty()) {
            continue;
        }
        out.push(l);
    }
    if removed(lines.len().saturating_sub(1)) {
        while out.last().is_some_and(|l| l.trim().is_empty()) {
            out.pop();
        }
    }
    let mut s = out.join("\n");
    if content.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// Names of top-level `(name) { ... }` snippet blocks, in file order.
pub fn snippets(content: &str) -> Vec<String> {
    let lines: Vec<&str> = content.lines().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        if t.is_empty() || t.starts_with('#') || brace_delta(lines[i]) <= 0 {
            i += 1;
            continue;
        }
        let Some(end) = block_end(&lines, i) else { break };
        let header = t[..t.find('{').unwrap_or(t.len())].trim();
        if let Some(name) = header.strip_prefix('(').and_then(|h| h.strip_suffix(')')) {
            out.push(name.trim().to_string());
        }
        i = end + 1;
    }
    out
}

/// Top-level `(name) { ... }` snippets as (name, body), body being the lines between the
/// braces with their common leading whitespace removed.
pub fn snippet_bodies(content: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = content.lines().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        if t.is_empty() || t.starts_with('#') || brace_delta(lines[i]) <= 0 {
            i += 1;
            continue;
        }
        let Some(end) = block_end(&lines, i) else { break };
        let header = t[..t.find('{').unwrap_or(t.len())].trim();
        if let Some(name) = header.strip_prefix('(').and_then(|h| h.strip_suffix(')')) {
            let body = if end > i + 1 { &lines[i + 1..end] } else { &[][..] };
            let min = body.iter().filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
            let text: Vec<&str> = body.iter().map(|l| if l.len() >= min { &l[min..] } else { l.trim_start() }).collect();
            out.push((name.trim().to_string(), text.join("\n")));
        }
        i = end + 1;
    }
    out
}

/// Whether the global options block (a leading `{ ... }` block with no site address) has an
/// `order` line at any depth. Such lines change Caddy's directive order, which the visual
/// editor's safety checks assume.
pub fn global_order_overrides(content: &str) -> bool {
    let lines: Vec<&str> = content.lines().collect();
    // Skip leading snippet definitions `(name) { ... }`; the global block may follow them.
    let mut i = 0;
    let start = loop {
        let Some(off) = lines[i.min(lines.len())..].iter().position(|l| !split_comment(l).0.trim().is_empty()) else {
            return false;
        };
        let at = i + off;
        let t = split_comment(lines[at]).0.trim();
        if t.starts_with('(') {
            i = block_end(&lines, at).unwrap_or(lines.len()) + 1;
            continue;
        }
        // A leading top-level import may pull in global options we cannot see.
        if tokens(t).first().is_some_and(|w| w == "import") {
            return true;
        }
        break at;
    };
    if split_comment(lines[start]).0.trim() != "{" {
        return false;
    }
    let end = block_end(&lines, start).unwrap_or(lines.len().saturating_sub(1));
    // `order` changes directive order; an `import` is unknown content, so assume it might.
    lines[start + 1..=end.max(start)]
        .iter()
        .any(|l| tokens(split_comment(l).0).first().is_some_and(|t| t == "order" || t == "import"))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    pub indent: String,
    pub import_defaults: Vec<String>,
    /// "bare" if existing `reverse_proxy` lines use `host:port`, "url" if they use a scheme, "" if none.
    pub proxy_form: String,
}

pub fn infer_style(content: &str) -> Style {
    let lines: Vec<&str> = content.lines().collect();
    let sites = parse(&lines);
    let known = snippets(content);
    let mut indents: HashMap<String, usize> = HashMap::new();
    // name -> (blocks containing it, sum of positions, first seen order)
    let mut imports: HashMap<String, (usize, usize, usize)> = HashMap::new();
    let (mut bare, mut url) = (0, 0);
    for s in &sites {
        let mut depth = brace_delta(lines[s.start]);
        let mut seen: Vec<String> = vec![];
        for l in &lines[s.start + 1..s.end] {
            let t = l.trim();
            if depth == 1 && !t.is_empty() && !t.starts_with('#') && !t.starts_with('}') {
                let ws: String = l.chars().take_while(|c| c.is_whitespace()).collect();
                if !ws.is_empty() {
                    *indents.entry(ws).or_default() += 1;
                }
                let words: Vec<&str> = t.split_whitespace().collect();
                if words.len() == 2 && words[0] == "import" && known.iter().any(|k| k == words[1]) && !seen.iter().any(|x| x == words[1]) {
                    seen.push(words[1].to_string());
                }
            }
            if let Some(rest) = t.strip_prefix("reverse_proxy ") {
                match rest.split_whitespace().next() {
                    Some(u) if u.contains("://") => url += 1,
                    Some(u) if !u.starts_with('@') && !u.starts_with('{') => bare += 1,
                    _ => {}
                }
            }
            depth += brace_delta(l);
        }
        for (pos, name) in seen.into_iter().enumerate() {
            let n = imports.len();
            let e = imports.entry(name).or_insert((0, 0, n));
            e.0 += 1;
            e.1 += pos;
        }
    }
    let indent = indents.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.len().cmp(&a.0.len()))).map(|(k, _)| k).unwrap_or_else(|| "\t".into());
    let mut defaults: Vec<(String, (usize, usize, usize))> = imports.into_iter().filter(|(_, v)| !sites.is_empty() && v.0 * 2 >= sites.len()).collect();
    // Order by average position (cross-multiplied to stay in integers), then first appearance.
    defaults.sort_by(|a, b| (a.1 .1 * b.1 .0).cmp(&(b.1 .1 * a.1 .0)).then(a.1 .2.cmp(&b.1 .2)));
    let proxy_form = if bare == 0 && url == 0 { "" } else if bare >= url { "bare" } else { "url" };
    Style { indent, import_defaults: defaults.into_iter().map(|d| d.0).collect(), proxy_form: proxy_form.into() }
}

/// Render a new top-level site block (no trailing newline).
pub fn render_site(hosts: &[String], imports: &[String], upstream: &str, extra: &[String], style: &Style) -> String {
    let mut out = vec![format!("{} {{", hosts.join(", "))];
    out.extend(imports.iter().map(|i| format!("{}import {i}", style.indent)));
    if !upstream.trim().is_empty() {
        out.push(format!("{}reverse_proxy {}", style.indent, upstream.trim()));
    }
    out.extend(extra.iter().map(|e| format!("{}{e}", style.indent)));
    out.push("}".into());
    out.join("\n")
}

/// Append a block at the end, separated by exactly one blank line.
pub fn append(content: &str, block: &str) -> String {
    let body = content.trim_end();
    let block = block.trim_end_matches(['\n', '\r']);
    let mut s = if body.is_empty() { block.to_string() } else { format!("{body}\n\n{block}") };
    if content.is_empty() || content.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// Replace a single-range target with `new_text`.
pub fn replace(content: &str, t: &Target, new_text: &str) -> Result<String, String> {
    if t.ranges.len() != 1 {
        return Err("This site is split across non-adjacent lines; edit the Caddyfile directly".into());
    }
    let new_text = new_text.trim_end_matches(['\n', '\r']);
    if new_text.lines().map(brace_delta).sum::<i32>() != 0 {
        return Err("Unbalanced braces in the new block".into());
    }
    let lines: Vec<&str> = content.lines().collect();
    let r = &t.ranges[0];
    if r.start > r.end || r.end > lines.len() {
        return Err("Target is out of date; reload and try again".into());
    }
    let mut out: Vec<&str> = lines[..r.start].to_vec();
    out.extend(new_text.lines());
    out.extend(&lines[r.end..]);
    let mut s = out.join("\n");
    if content.ends_with('\n') {
        s.push('\n');
    }
    Ok(s)
}

/// Whether braces in `text` balance, ignoring comments and quoted strings.
pub fn balanced(text: &str) -> bool {
    text.lines().map(brace_delta).sum::<i32>() == 0
}

/// Tokens of one Caddyfile line, following Caddy's lexer: split on whitespace; a token
/// starting with `"` runs to the closing `"` (with `\"` escapes) and one starting with a
/// backtick runs to the closing backtick, both with the quotes removed; a `#` starting a
/// token begins a comment that runs to the end of the line. Callers reject continuation
/// lines and heredocs first (`unsupported_syntax`), since those span lines.
pub fn tokens(line: &str) -> Vec<String> {
    let mut out = vec![];
    let mut chars = line.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let Some(&first) = chars.peek() else { break };
        if first == '#' {
            break;
        }
        let mut tok = String::new();
        if first == '"' || first == '`' {
            chars.next();
            while let Some(c) = chars.next() {
                if c == first {
                    break;
                }
                if c == '\\' && first == '"' {
                    match chars.next() {
                        Some('"') => tok.push('"'),
                        Some(n) => {
                            tok.push('\\');
                            tok.push(n);
                        }
                        None => tok.push('\\'),
                    }
                } else {
                    tok.push(c);
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                chars.next();
                if c == '\\' && chars.peek() == Some(&'"') {
                    tok.push('"');
                    chars.next();
                } else {
                    tok.push(c);
                }
            }
        }
        out.push(tok);
    }
    out
}

/// Error if `text` uses syntax that spans lines (a trailing `\` continuation or a `<<`
/// heredoc), which the line-based checks here can't follow.
pub fn unsupported_syntax(text: &str) -> Result<(), String> {
    if text.lines().any(|l| l.trim_end().ends_with('\\') || l.contains("<<")) {
        return Err("Line continuations (`\\`) and heredocs (`<<`) aren't supported here; edit the Caddyfile directly".into());
    }
    Ok(())
}

// --- disable / enable site blocks ---

const DISABLED_OPEN: &str = "# [caddyshack:disabled ";
const DISABLED_CLOSE: &str = "# [/caddyshack:disabled]";

#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct DisabledSite {
    pub hosts: Vec<String>,
    pub text: String,
}

/// Find all site blocks paused by Caddyshack via `# [caddyshack:disabled ...]`.
pub fn list_disabled(content: &str) -> Vec<DisabledSite> {
    let lines: Vec<&str> = content.lines().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if let Some(rest) = trimmed.strip_prefix(DISABLED_OPEN).and_then(|s| s.strip_suffix(']')) {
            let hosts: Vec<String> = rest.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            let mut body = vec![];
            let mut j = i + 1;
            let mut closed = false;
            while j < lines.len() {
                if lines[j].trim() == DISABLED_CLOSE {
                    closed = true;
                    break;
                }
                let raw = lines[j];
                let ws_len = raw.len() - raw.trim_start().len();
                let (indent, after) = raw.split_at(ws_len);
                let uncommented = after.strip_prefix("# ").or_else(|| after.strip_prefix('#')).unwrap_or(after);
                body.push(format!("{indent}{uncommented}"));
                j += 1;
            }
            if closed && !hosts.is_empty() {
                out.push(DisabledSite { hosts, text: body.join("\n") });
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Comment out a single-range site block so Caddy stops serving it while preserving its exact text.
pub fn disable_block(content: &str, t: &Target) -> Result<String, String> {
    if t.ranges.len() != 1 {
        return Err("This site is split across non-adjacent lines; edit the Caddyfile directly".into());
    }
    let lines: Vec<&str> = content.lines().collect();
    let r = &t.ranges[0];
    if r.start >= r.end || r.end > lines.len() {
        return Err("Target is out of date; reload and try again".into());
    }
    let indent: String = lines[r.start].chars().take_while(|c| c.is_whitespace()).collect();
    let mut wrapped = Vec::with_capacity(r.end - r.start + 2);
    wrapped.push(format!("{indent}{DISABLED_OPEN}{}]", t.hosts.join(",")));
    for l in &lines[r.start..r.end] {
        if l.trim().is_empty() {
            wrapped.push(format!("{indent}#"));
        } else if let Some(rest) = l.strip_prefix(&indent) {
            wrapped.push(format!("{indent}# {rest}"));
        } else {
            wrapped.push(format!("# {l}"));
        }
    }
    wrapped.push(format!("{indent}{DISABLED_CLOSE}"));
    let mut out: Vec<String> = lines[..r.start].iter().map(|s| s.to_string()).collect();
    out.extend(wrapped);
    out.extend(lines[r.end..].iter().map(|s| s.to_string()));
    let mut s = out.join("\n");
    if content.ends_with('\n') {
        s.push('\n');
    }
    Ok(s)
}

/// Restore a previously disabled site block matching `host`.
pub fn enable_site(content: &str, host: &str) -> Result<String, String> {
    let target = normalize_host(host);
    let lines: Vec<&str> = content.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if let Some(rest) = trimmed.strip_prefix(DISABLED_OPEN).and_then(|s| s.strip_suffix(']')) {
            let hosts: Vec<String> = rest.split(',').map(|s| normalize_host(s.trim())).filter(|s| !s.is_empty()).collect();
            let mut j = i + 1;
            let mut closed = false;
            while j < lines.len() {
                if lines[j].trim() == DISABLED_CLOSE {
                    closed = true;
                    break;
                }
                j += 1;
            }
            if closed && hosts.iter().any(|h| h == &target) {
                let mut restored = Vec::with_capacity(j - i);
                for raw in &lines[i + 1..j] {
                    let ws_len = raw.len() - raw.trim_start().len();
                    let (indent, after) = raw.split_at(ws_len);
                    let uncommented = after.strip_prefix("# ").or_else(|| after.strip_prefix('#')).unwrap_or(after);
                    if uncommented.is_empty() {
                        restored.push(String::new());
                    } else {
                        restored.push(format!("{indent}{uncommented}"));
                    }
                }
                let mut out: Vec<String> = lines[..i].iter().map(|s| s.to_string()).collect();
                out.extend(restored);
                out.extend(lines[j + 1..].iter().map(|s| s.to_string()));
                let mut s = out.join("\n");
                if content.ends_with('\n') {
                    s.push('\n');
                }
                return Ok(s);
            }
        }
        i += 1;
    }
    Err(format!("No disabled block for {host} found in the Caddyfile"))
}

// --- global options & snippet editing ---

/// Return the global options `{ ... }` block's line range and inner text, if present.
pub fn get_globals(content: &str) -> Option<(std::ops::Range<usize>, String)> {
    let lines: Vec<&str> = content.lines().collect();
    let mut i = 0;
    let start = loop {
        let off = lines[i.min(lines.len())..].iter().position(|l| !split_comment(l).0.trim().is_empty())?;
        let at = i + off;
        let t = split_comment(lines[at]).0.trim();
        if t.starts_with('(') {
            i = block_end(&lines, at).unwrap_or(lines.len()) + 1;
            continue;
        }
        break at;
    };
    if split_comment(lines[start]).0.trim() != "{" {
        return None;
    }
    let end = block_end(&lines, start)?;
    let body = if end > start + 1 { &lines[start + 1..end] } else { &[][..] };
    let min = body.iter().filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
    let text: Vec<&str> = body.iter().map(|l| if l.len() >= min { &l[min..] } else { l.trim_start() }).collect();
    Some((start..end + 1, text.join("\n")))
}

/// Replace (or prepend) the global options `{ ... }` block with `body` (inner lines without outer braces).
pub fn save_globals(content: &str, body: &str) -> Result<String, String> {
    let style = infer_style(content);
    let trimmed = body.trim();
    if !trimmed.is_empty() && !balanced(trimmed) {
        return Err("Unbalanced braces in global options".into());
    }
    let formatted: Vec<String> = if trimmed.is_empty() {
        vec![]
    } else {
        let mut v = vec!["{".to_string()];
        for l in trimmed.lines() {
            if l.trim().is_empty() {
                v.push(String::new());
            } else {
                v.push(format!("{}{l}", style.indent));
            }
        }
        v.push("}".to_string());
        v
    };
    let lines: Vec<&str> = content.lines().collect();
    let mut out: Vec<String> = if let Some((r, _)) = get_globals(content) {
        let mut v: Vec<String> = lines[..r.start].iter().map(|s| s.to_string()).collect();
        v.extend(formatted);
        v.extend(lines[r.end..].iter().map(|s| s.to_string()));
        v
    } else if formatted.is_empty() {
        lines.iter().map(|s| s.to_string()).collect()
    } else {
        let mut v = formatted;
        v.push(String::new());
        v.extend(lines.iter().map(|s| s.to_string()));
        v
    };
    while out.first().is_some_and(|l| l.trim().is_empty()) {
        out.remove(0);
    }
    let mut s = out.join("\n");
    if content.is_empty() || content.ends_with('\n') {
        s.push('\n');
    }
    Ok(s)
}

fn find_snippet_range(lines: &[&str], name: &str) -> Option<std::ops::Range<usize>> {
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        if t.is_empty() || t.starts_with('#') || brace_delta(lines[i]) <= 0 {
            i += 1;
            continue;
        }
        let end = block_end(lines, i)?;
        let header = t[..t.find('{').unwrap_or(t.len())].trim();
        if let Some(n) = header.strip_prefix('(').and_then(|h| h.strip_suffix(')')) {
            if n.trim() == name {
                return Some(i..end + 1);
            }
        }
        i = end + 1;
    }
    None
}

/// Update an existing `(name) { ... }` snippet or insert a new one after globals/snippets.
pub fn save_snippet(content: &str, name: &str, body: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(|c| c.is_whitespace() || c == '(' || c == ')' || c == '{' || c == '}') {
        return Err("Invalid snippet name".into());
    }
    let trimmed = body.trim();
    if !balanced(trimmed) {
        return Err("Unbalanced braces in snippet".into());
    }
    let style = infer_style(content);
    let mut block = vec![format!("({name}) {{")];
    for l in trimmed.lines() {
        if l.trim().is_empty() {
            block.push(String::new());
        } else {
            block.push(format!("{}{l}", style.indent));
        }
    }
    block.push("}".to_string());

    let lines: Vec<&str> = content.lines().collect();
    let out: Vec<String> = if let Some(r) = find_snippet_range(&lines, name) {
        let mut v: Vec<String> = lines[..r.start].iter().map(|s| s.to_string()).collect();
        v.extend(block);
        v.extend(lines[r.end..].iter().map(|s| s.to_string()));
        v
    } else {
        // Insert right after the global block if present, otherwise at the top.
        let insert_at = get_globals(content).map(|(r, _)| r.end).unwrap_or(0);
        let mut v: Vec<String> = lines[..insert_at].iter().map(|s| s.to_string()).collect();
        if !v.is_empty() && !v.last().unwrap().trim().is_empty() {
            v.push(String::new());
        }
        v.extend(block);
        if insert_at < lines.len() && !lines[insert_at].trim().is_empty() {
            v.push(String::new());
        }
        v.extend(lines[insert_at..].iter().map(|s| s.to_string()));
        v
    };
    let mut s = out.join("\n");
    if content.is_empty() || content.ends_with('\n') {
        s.push('\n');
    }
    Ok(s)
}

/// Remove a `(name) { ... }` snippet definition from the Caddyfile.
pub fn delete_snippet(content: &str, name: &str) -> Result<String, String> {
    let lines: Vec<&str> = content.lines().collect();
    let Some(r) = find_snippet_range(&lines, name.trim()) else {
        return Err(format!("Snippet ({name}) not found"));
    };
    let mut end = r.end;
    if end < lines.len() && lines[end].trim().is_empty() {
        end += 1;
    }
    let mut out: Vec<&str> = lines[..r.start].to_vec();
    out.extend(&lines[end..]);
    let mut s = out.join("\n");
    if content.ends_with('\n') {
        s.push('\n');
    }
    Ok(s)
}

/// Hosts in a site header line: the tokens before `{`, split on commas.
fn header_line_hosts(line: &str) -> Vec<String> {
    tokens(line).iter().take_while(|t| *t != "{").flat_map(|t| t.split(',').map(str::to_string).collect::<Vec<_>>()).filter(|s| !s.trim().is_empty()).map(|s| normalize_host(&s)).collect()
}

/// Hosts named by `host` matchers in a block: `@name host ...` lines and `host ...` lines
/// inside `@name { ... }` matcher blocks. Quotes around hosts are removed.
pub fn matcher_hosts(block: &str) -> Vec<String> {
    let mut out = vec![];
    // Brace depth inside a named matcher block; None when not in one.
    let mut in_matcher: Option<i32> = None;
    for l in block.lines() {
        let words = tokens(l);
        let hosts = |ws: &[String]| -> Vec<String> {
            ws.iter().filter(|w| *w != "{").map(|h| normalize_host(h)).filter(|h| !h.is_empty()).collect()
        };
        if let Some(depth) = in_matcher.as_mut() {
            if *depth == 1 && words.first().is_some_and(|w| w == "host") {
                out.extend(hosts(&words[1..]));
            }
            *depth += brace_delta(l);
            if *depth <= 0 {
                in_matcher = None;
            }
        } else if words.len() >= 3 && words[0].starts_with('@') && words[1] == "host" {
            out.extend(hosts(&words[2..]));
        } else if words.len() == 2 && words[0].starts_with('@') && words[1] == "{" {
            in_matcher = Some(1);
        }
    }
    out
}

/// Whether a `@name { ... }` matcher block in `block` uses `import`. The imported snippet
/// could add host restrictions that `matcher_hosts` can't see.
pub fn matcher_imports(block: &str) -> bool {
    let mut in_matcher: Option<i32> = None;
    for l in block.lines() {
        let words = tokens(l);
        if let Some(depth) = in_matcher.as_mut() {
            if words.first().is_some_and(|w| w == "import") {
                return true;
            }
            *depth += brace_delta(l);
            if *depth <= 0 {
                in_matcher = None;
            }
        } else if words.len() == 2 && words[0].starts_with('@') && words[1] == "{" {
            in_matcher = Some(1);
        }
    }
    false
}

/// Top-level items in `text` (comments and blank lines skipped): the line index and words of
/// the first line of each statement or block, and whether it opens a block.
fn top_items(text: &str) -> Vec<(usize, Vec<String>, bool)> {
    let mut out = vec![];
    let mut depth = 0;
    for (i, l) in text.lines().enumerate() {
        let ws = tokens(l);
        if depth == 0 && !ws.is_empty() {
            out.push((i, ws, brace_delta(l) > 0));
        }
        depth += brace_delta(l);
    }
    out
}

/// Check that `text` is exactly one site block. Returns every host it names: header hosts
/// and hosts in nested `host` matchers.
pub fn single_site_hosts(text: &str) -> Result<Vec<String>, String> {
    let items = top_items(text);
    if items.len() != 1 || !items[0].2 {
        return Err("The submission must be exactly one site block".into());
    }
    let mut hs = header_hosts(text)?;
    hs.extend(matcher_hosts(text));
    Ok(hs)
}

/// Check that `text` is exactly one `@name` matcher, restricted to at least one host, followed
/// by one `handle @name { ... }`. Returns the hosts its matcher names.
pub fn single_nested_hosts(text: &str) -> Result<Vec<String>, String> {
    let items = top_items(text);
    let handle_at = match items.as_slice() {
        [(_, m, _), (i, h, true)] if m[0].starts_with('@') && h.len() == 3 && h[0] == "handle" && h[1] == m[0] && h[2] == "{" => *i,
        _ => return Err("The replacement must be exactly one `@name` matcher and its `handle @name { ... }` block".into()),
    };
    let matcher: Vec<&str> = text.lines().take(handle_at).collect();
    let hs = matcher_hosts(&matcher.join("\n"));
    if hs.is_empty() {
        return Err("The `@name` matcher must restrict requests with `host` and at least one host".into());
    }
    Ok(hs)
}

/// Hosts named on the first (header) line of a site block.
pub fn header_hosts(block: &str) -> Result<Vec<String>, String> {
    let line = block.lines().find(|l| !tokens(l).is_empty()).ok_or("Block is empty")?;
    let ts = tokens(line);
    if ts.last().map(String::as_str) != Some("{") {
        return Err("Block header must end with `{`".into());
    }
    if ts.len() == 1 {
        return Err("Global options blocks can't be edited here".into());
    }
    if ts[0].starts_with('(') {
        return Err("Snippets can't be edited here".into());
    }
    Ok(header_line_hosts(line))
}

#[cfg(test)]
mod tests {
    #[test]
    fn snippet_bodies_dedent() {
        let c = "(a) {\n\theader X 1\n\n\tencode gzip\n}\n\n(b) {\n}\nx.com {\n\timport a\n}\n";
        let b = super::snippet_bodies(c);
        assert_eq!(b, vec![("a".to_string(), "header X 1\n\nencode gzip".to_string()), ("b".to_string(), String::new())]);
        let c2 = "(s) {\n    a {\n        b\n    }\n}\n";
        assert_eq!(super::snippet_bodies(c2)[0].1, "a {\n    b\n}");
    }

    use super::*;

    #[test]
    fn detects_global_order() {
        assert!(global_order_overrides("# top\n{\n\torder reverse_proxy before respond\n}\na.com {\n}\n"));
        assert!(global_order_overrides("{\n\tservers {\n\t}\n\torder x after y # c\n}\n"));
        assert!(!global_order_overrides("{\n\tadmin off\n\t# order x before y\n}\na.com {\n\torder_thing\n}\n"));
        assert!(!global_order_overrides("a.com {\n\torder x before y\n}\n"));
        assert!(!global_order_overrides(""));
        // Snippets before the global block are skipped; imports inside it are unknown.
        assert!(global_order_overrides("(s) {\n\trespond 1\n}\n{\n\torder a before b\n}\n"));
        assert!(global_order_overrides("{\n\timport global-options\n}\na.com {\n}\n"));
        assert!(!global_order_overrides("(s) {\n\timport x\n}\n{\n\tadmin off\n}\n"));
        assert!(!global_order_overrides("(s) {\n}\na.com {\n}\n"));
    }

    const CF: &str = "{\n  admin 0.0.0.0:2019\n}\n\n(snip) {\n  header X 1\n}\n\n# the wildcard\n*.ex.com {\n  import snip\n\n  @a host a.ex.com\n  handle @a {\n    reverse_proxy a:80\n  }\n\n  @b host b.ex.com c.ex.com\n  handle @b {\n    respond \"}\" 200\n  }\n\n  handle {\n    respond 404\n  }\n}\n\n# plain site\nfoo.ex.com, https://bar.ex.com:443 {\n  reverse_proxy x:1 # comment {\n}\n\nlast.ex.com {\n  respond ok\n}\n";

    #[test]
    fn tokenizer_follows_caddy() {
        assert_eq!(tokens(r#"  "host" a.com `b c` "d\"e" f#g # c"#), vec!["host", "a.com", "b c", "d\"e", "f#g"]);
        assert!(tokens("   # only a comment").is_empty());
    }

    #[test]
    fn removes_top_level_with_comment() {
        let t = find(CF, "bar.ex.com").unwrap();
        assert_eq!(t.hosts, vec!["foo.ex.com", "bar.ex.com"]);
        let out = remove(CF, &t);
        assert!(!out.contains("plain site") && !out.contains("foo.ex.com"));
        assert!(out.contains("last.ex.com {") && out.contains("*.ex.com {"));
        assert!(!out.contains("\n\n\n"));
    }

    #[test]
    fn removes_nested() {
        let t = find(CF, "c.ex.com").unwrap();
        assert_eq!(t.parent.as_deref(), Some("*.ex.com"));
        let out = remove(CF, &t);
        assert!(!out.contains("@b") && !out.contains("respond \"}\""));
        assert!(out.contains("@a host") && out.contains("handle {\n    respond 404"));
        assert_eq!(out.lines().map(brace_delta).sum::<i32>(), 0);
    }

    #[test]
    fn refuses_wildcard_with_children_and_unknown() {
        assert!(find(CF, "*.ex.com").unwrap_err().contains("nested"));
        assert!(find(CF, "nope.ex.com").is_err());
        assert!(find(CF, "snip").is_err());
    }

    #[test]
    fn lists_snippets() {
        assert_eq!(snippets(CF), vec!["snip"]);
        assert!(snippets("a.com {\n}\n").is_empty());
    }

    #[test]
    fn infers_style() {
        let cf = "(a) {\n}\n(b) {\n}\n\nx.com {\n    import b\n    import a\n    reverse_proxy x:1\n}\n\ny.com {\n    import b\n    import a\n    reverse_proxy y:2\n}\n\nz.com {\n    import a\n    respond ok\n}\n";
        let s = infer_style(cf);
        assert_eq!(s.indent, "    ");
        assert_eq!(s.import_defaults, vec!["b", "a"]);
        assert_eq!(s.proxy_form, "bare");
        assert_eq!(infer_style("").indent, "\t");
        assert_eq!(infer_style(CF).indent, "  ");
    }

    #[test]
    fn renders_and_appends() {
        let st = Style { indent: "  ".into(), import_defaults: vec![], proxy_form: "bare".into() };
        let b = render_site(&["h.ex.com".into()], &["dns_cf".into(), "proxy_headers".into()], "app:80", &[], &st);
        assert_eq!(b, "h.ex.com {\n  import dns_cf\n  import proxy_headers\n  reverse_proxy app:80\n}");
        assert_eq!(append("a {\n}\n\n\n", &b), format!("a {{\n}}\n\n{b}\n"));
        assert_eq!(append("a {\n}", &b), format!("a {{\n}}\n\n{b}"));
        assert_eq!(append("", &b), format!("{b}\n"));
        let out = append(CF, &b);
        assert!(find(&out, "h.ex.com").is_ok() && find(&out, "last.ex.com").is_ok());
    }

    #[test]
    fn replaces_single_range() {
        let t = find(CF, "foo.ex.com").unwrap();
        let out = replace(CF, &t, "foo.ex.com {\n  reverse_proxy y:2\n}\n").unwrap();
        assert!(out.contains("foo.ex.com {\n  reverse_proxy y:2\n}\n\nlast.ex.com"));
        assert!(!out.contains("plain site") && out.ends_with('\n'));
        assert!(replace(CF, &t, "foo.ex.com {\n").unwrap_err().contains("Unbalanced"));
        let split = find(CF, "a.ex.com").unwrap();
        let multi = Target { ranges: vec![0..1, 3..4], ..split };
        assert!(replace(CF, &multi, "x {\n}").unwrap_err().contains("non-adjacent"));
    }

    #[test]
    fn quoted_headers_round_trip() {
        let cf = "\"Q.ex.com\", \"https://r.ex.com:443\" {\n  respond ok\n}\n\nz.ex.com {\n}\n";
        assert_eq!(header_hosts(cf).unwrap(), vec!["q.ex.com", "r.ex.com"]);
        let t = find(cf, "q.ex.com").unwrap();
        assert_eq!(remove(cf, &t).trim(), "z.ex.com {\n}");
        assert_eq!(find(cf, "r.ex.com").unwrap().ranges, t.ranges);
    }

    #[test]
    fn parses_header_hosts() {
        assert_eq!(header_hosts("# c\nA.com, https://b.com:443 {\n}").unwrap(), vec!["a.com", "b.com"]);
        assert!(header_hosts("{\n admin off\n}").is_err());
        assert!(header_hosts("(snip) {\n}").is_err());
        assert!(header_hosts("a.com").is_err());
    }

    #[test]
    fn replacement_must_be_one_block() {
        assert_eq!(single_site_hosts("# c\na.com {\n  @x host b.com\n  handle @x {\n  }\n}\n").unwrap(), vec!["a.com", "b.com"]);
        assert!(single_site_hosts("a.com {\n}\ncs.ex.com {\n}").is_err());
        assert!(single_site_hosts("a.com {\n}\nimport x").is_err());
        assert_eq!(single_nested_hosts("@a host a.ex.com\nhandle @a {\n  respond ok\n}").unwrap(), vec!["a.ex.com"]);
        assert_eq!(single_nested_hosts("@a {\n  host a.ex.com\n}\nhandle @a {\n}").unwrap(), vec!["a.ex.com"]);
        assert!(single_nested_hosts("@a host a.ex.com\nhandle @a {\n}\n@b host cs.ex.com\nhandle @b {\n}").is_err());
        assert!(single_nested_hosts("@a host a.ex.com\nhandle @b {\n}").is_err());
        assert!(single_nested_hosts("@a host a.ex.com\nhandle @a {\n}\n}\ncs.ex.com {").is_err());
        // The matcher must name hosts; hosts inside the handle body don't count.
        assert!(single_nested_hosts("@a method GET\nhandle @a {\n  respond ok\n}").is_err());
        assert!(single_nested_hosts("@a {\n  method GET\n}\nhandle @a {\n  @b host x.ex.com\n}").is_err());
        assert_eq!(single_nested_hosts("@a {\n  method GET\n  host a.ex.com\n}\nhandle @a {\n}").unwrap(), vec!["a.ex.com"]);
        // Trailing comments are allowed.
        assert_eq!(
            single_nested_hosts("@a host a.ex.com # app\nhandle @a { # application\n  respond \"#\" 200\n}").unwrap(),
            vec!["a.ex.com"]
        );
        assert_eq!(single_site_hosts("a.com { # site\n}\n# trailing").unwrap(), vec!["a.com"]);
    }

    #[test]
    fn accepted_nested_edits_round_trip() {
        let base = "*.ex.com {\n\t@a host a.ex.com\n\thandle @a {\n\t\trespond a\n\t}\n\thandle {\n\t\tabort\n\t}\n}\n";
        let forms = [
            "\t@a {\n\t\thost a.ex.com\n\t\tpath /x\n\t}\n\thandle @a {\n\t\trespond a\n\t}",
            "\t@a host \"a.ex.com\" # app\n\thandle @a { # application\n\t\trespond a\n\t}",
            "\t@a host a.ex.com\n\thandle @a { # c\n\t\trespond \"}\"\n\t}",
        ];
        for new in forms {
            assert_eq!(single_nested_hosts(new).unwrap(), vec!["a.ex.com"], "{new}");
            let t = find(base, "a.ex.com").unwrap();
            let saved = replace(base, &t, new).unwrap();
            // Found again after reload, with the whole matcher in the target.
            let t = find(&saved, "a.ex.com").unwrap();
            assert_eq!(t.text, new, "{new}");
            assert_eq!(t.parent.as_deref(), Some("*.ex.com"));
            assert!(find(&saved, "*.ex.com").unwrap_err().contains("1 nested"));
            // Replace back, and remove.
            assert_eq!(replace(&saved, &t, &lines_of(base, 1..5)).unwrap(), base);
            let removed = remove(&saved, &t);
            assert!(balanced(&removed) && !removed.contains("a.ex.com"), "{removed}");
            assert!(find(&removed, "*.ex.com").is_ok());
        }
    }

    fn lines_of(s: &str, r: std::ops::Range<usize>) -> String {
        s.lines().collect::<Vec<_>>()[r].join("\n")
    }

    #[test]
    fn balances_and_finds_matcher_hosts() {
        assert!(balanced("a.com {\n  respond \"{\" 200 # }\n}"));
        assert!(!balanced("a.com {\n"));
        assert_eq!(matcher_hosts("# c\n@a host A.ex.com b.ex.com\nhandle @a {\n}"), vec!["a.ex.com", "b.ex.com"]);
        assert!(matcher_hosts("handle {\n}").is_empty());
        assert_eq!(matcher_hosts("@a host \"A.ex.com\"\nhandle @a {\n}"), vec!["a.ex.com"]);
        assert_eq!(
            matcher_hosts("@a {\n  host a.ex.com \"b.ex.com\"\n  path /x\n}\nhandle @a {\n  host z.ex.com\n}"),
            vec!["a.ex.com", "b.ex.com"]
        );
    }
}

#[cfg(test)]
mod real_file {
    /// CADDYFILE_TEST=path CADDYFILE_OUT=dir cargo test real_file -- --ignored
    #[test]
    #[ignore]
    fn every_site_removes_cleanly() {
        let content = std::fs::read_to_string(std::env::var("CADDYFILE_TEST").unwrap()).unwrap();
        let out_dir = std::env::var("CADDYFILE_OUT").unwrap();
        let lines: Vec<&str> = content.lines().collect();
        let mut n = 0;
        for s in super::parse(&lines) {
            let mut hosts = vec![s.hosts[0].clone()];
            hosts.extend(s.nested.iter().map(|x| x.hosts[0].clone()));
            for h in hosts {
                match super::find(&content, &h) {
                    Ok(t) => {
                        let out = super::remove(&content, &t);
                        assert_eq!(out.lines().map(super::brace_delta).sum::<i32>(), 0, "{h}");
                        assert!(!out.lines().any(|l| l.trim() == format!("{h} {{")), "{h}");
                        std::fs::write(format!("{out_dir}/{n}"), &out).unwrap();
                        println!("{n} OK {h}: -{} lines", content.lines().count() - out.lines().count());
                        n += 1;
                    }
                    Err(e) => println!("SKIP {h}: {e}"),
                }
            }
        }
    }

    /// CADDYFILE_TEST=path cargo test real_file -- --ignored --nocapture
    #[test]
    #[ignore]
    fn append_and_replace_round_trip() {
        let content = std::fs::read_to_string(std::env::var("CADDYFILE_TEST").unwrap()).unwrap();
        let style = super::infer_style(&content);
        println!("{style:?}");
        let block = super::render_site(&["caddyshack-test.example.com".into()], &style.import_defaults, "test:80", &[], &style);
        let added = super::append(&content, &block);
        assert_eq!(added.lines().map(super::brace_delta).sum::<i32>(), 0);
        let t = super::find(&added, "caddyshack-test.example.com").unwrap();
        assert_eq!(t.text, block);
        let replaced = super::replace(&added, &t, &block.replace("test:80", "test:81")).unwrap();
        assert!(replaced.contains("reverse_proxy test:81"));
        let t = super::find(&replaced, "caddyshack-test.example.com").unwrap();
        assert_eq!(super::remove(&replaced, &t).trim_end(), content.trim_end());
        let lines: Vec<&str> = content.lines().collect();
        for s in super::parse(&lines) {
            if let Ok(t) = super::find(&content, &s.hosts[0]) {
                if t.ranges.len() == 1 {
                    let text = lines[t.ranges[0].clone()].join("\n");
                    assert_eq!(super::replace(&content, &t, &text).unwrap(), content, "{}", s.hosts[0]);
                }
            }
        }
    }
}
