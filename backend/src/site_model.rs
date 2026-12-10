//! Structured model of one site block for the visual editor.
//!
//! `parse_block` turns a site block (or a nested `@name host ...` + `handle @name { ... }`
//! pair) into a `SiteModel`; `render_block` turns it back into text. Every parsed line keeps
//! its original text in `raw`, and rendering emits `raw` when present, so an unedited model
//! renders byte-for-byte as the input. The editor sets `raw` to null on anything it changes,
//! and that part is then synthesized from the structured fields.
#![allow(dead_code)] // the endpoints that use this land in V2

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::caddyfile::{self, block_end, brace_delta, split_comment, tokens};

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Site,
    Nested,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Header {
    #[serde(default)]
    pub raw: Option<String>,
    #[serde(default)]
    pub addresses: Vec<String>,
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct HostMatcher {
    #[serde(default)]
    pub raw: Option<String>,
    pub name: String,
    pub hosts: Vec<String>,
    #[serde(default)]
    pub comment: Option<String>,
}

/// A structural line that has no fields beyond its text (the nested `handle @name {` line).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Line {
    #[serde(default)]
    pub raw: Option<String>,
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct BlockStyle {
    pub indent: String,
    pub base: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct SiteModel {
    pub kind: Kind,
    #[serde(default)]
    pub leading: Vec<String>,
    #[serde(default)]
    pub header: Header,
    #[serde(default)]
    pub matcher: Option<HostMatcher>,
    /// Nested kind only: the `handle @name {` line.
    #[serde(default)]
    pub handle: Option<Line>,
    /// The block's closing `}` line, raw.
    #[serde(default)]
    pub close: Option<String>,
    pub style: BlockStyle,
    #[serde(default)]
    pub items: Vec<Item>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Item {
    /// Original lines verbatim. For `route` items, only the opening line (see `close`).
    #[serde(default)]
    pub raw: Option<String>,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub matcher: Option<String>,
    #[serde(flatten)]
    pub kind: ItemKind,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum RouteForm {
    Handle,
    #[serde(rename = "handle_path")]
    HandlePath,
    Route,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    Up,
    Down,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ProxyHeader {
    pub dir: Dir,
    /// As written, e.g. `Host` or `-Server`.
    pub name: String,
    /// Raw token, quotes included; null for `-Name` deletes.
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum HeaderOp {
    Set,
    Add,
    Del,
    Defer,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct HeaderEntry {
    pub op: HeaderOp,
    /// Without the `+`/`-` prefix; null for `defer`.
    #[serde(default)]
    pub name: Option<String>,
    /// Raw token, quotes included (`"DENY"`, `"max-age=1; includeSubDomains"`), emitted as-is.
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum AuthDirective {
    #[serde(rename = "basic_auth")]
    BasicAuth,
    #[serde(rename = "basicauth")]
    Basicauth,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AuthUser {
    pub name: String,
    pub hash: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemKind {
    Blank,
    /// Full-line comment; the text (from `#`) is in the item's `comment`.
    Comment,
    Import { name: String, args: Vec<String> },
    Matcher { name: String, def: Vec<String> },
    Route {
        form: RouteForm,
        items: Vec<Item>,
        /// The closing `}` line, raw.
        #[serde(default)]
        close: Option<String>,
    },
    Proxy { upstreams: Vec<String>, tls_insecure: bool, headers: Vec<ProxyHeader>, extra: Vec<String> },
    Root { path: String },
    FileServer { browse: bool, extra: Vec<String> },
    TryFiles { args: Vec<String> },
    Redir { to: String, code: Option<String> },
    Respond { body: Option<String>, status: Option<u16>, extra: Vec<String> },
    Encode { args: Vec<String> },
    Header { entries: Vec<HeaderEntry> },
    BasicAuth { directive: AuthDirective, realm: Option<String>, users: Vec<AuthUser> },
    Log { args: Vec<String>, body: Vec<String> },
    Tls { args: Vec<String>, body: Vec<String> },
    Other { lines: Vec<String> },
}

fn leading_ws(l: &str) -> &str {
    &l[..l.len() - l.trim_start().len()]
}

/// Tokens of a line's code as written (quotes kept), split the way `tokens` splits.
fn raw_tokens(code: &str) -> Vec<&str> {
    let mut out = vec![];
    let b: Vec<(usize, char)> = code.char_indices().collect();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && b[i].1.is_whitespace() {
            i += 1;
        }
        if i >= b.len() || b[i].1 == '#' {
            break;
        }
        let start = b[i].0;
        let first = b[i].1;
        i += 1;
        if first == '"' || first == '`' {
            while i < b.len() {
                let c = b[i].1;
                i += 1;
                if c == '\\' && first == '"' {
                    i += 1;
                } else if c == first {
                    break;
                }
            }
        } else {
            while i < b.len() && !b[i].1.is_whitespace() {
                i += 1;
            }
        }
        let end = b.get(i).map(|x| x.0).unwrap_or(code.len());
        out.push(&code[start..end]);
    }
    out
}

/// Quote a token for synthesis when it would not survive as a bare word.
fn q(t: &str) -> String {
    // Caddy drops a bare `\` (`a\` lexes as `a`), so backslashes force quoting too.
    let bare = !t.is_empty() && !t.chars().any(|c| c.is_whitespace() || c == '"' || c == '`' || c == '\\') && !t.starts_with('#') && brace_delta(t) == 0 && t != "{" && t != "}";
    if bare {
        t.to_string()
    } else if !t.contains('`') {
        format!("`{t}`")
    } else {
        format!("\"{}\"", t.replace('"', "\\\""))
    }
}

/// `respond` body quoting: backticks when the body has `"`, `\` or whitespace and no backtick
/// (backtick tokens have no escapes), else double quotes with `\"` escapes. Inside double
/// quotes Caddy only unescapes `\"`, so a body with a backtick that ends in `\` or has `\"`
/// can't be written; `check_items` rejects those.
fn quote_body(b: &str) -> String {
    if (b.contains('"') || b.contains('\\') || b.chars().any(char::is_whitespace)) && !b.contains('`') {
        format!("`{b}`")
    } else {
        format!("\"{}\"", b.replace('"', "\\\""))
    }
}

/// Whether `quote_body` output lexes back to `b`.
fn body_representable(b: &str) -> bool {
    !b.contains('`') || !(b.ends_with('\\') || b.contains("\\\""))
}

/// Reject edits that can't be rendered faithfully (checked before rendering).
pub fn check_items(items: &[Item]) -> Result<(), String> {
    for it in items {
        match &it.kind {
            ItemKind::Route { items, .. } => check_items(items)?,
            ItemKind::Respond { body: Some(b), .. } if it.raw.is_none() && !body_representable(b) => {
                return Err("A response body can't contain a backtick together with a trailing backslash or `\\\"`".into());
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether a `"..."` or backtick token continues past the end of a line. Statement grouping
/// is line-based, so such blocks can't be parsed visually.
fn multiline_quote(lines: &[&str]) -> bool {
    let mut quote: Option<char> = None;
    for l in lines {
        let mut prev_ws = true;
        let mut chars = l.chars();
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
                    _ => {}
                },
            }
            prev_ws = c.is_whitespace();
        }
        if quote.is_some() {
            return true;
        }
    }
    false
}

/// Parse one site block (`nested == false`) or one nested `@name host ...` + `handle @name {}`
/// pair. `fallback_indent` is used when the block has no indented lines to learn from.
pub fn parse_block(text: &str, nested: bool, fallback_indent: &str) -> Result<SiteModel, String> {
    caddyfile::unsupported_syntax(text)?;
    let lines: Vec<&str> = text.lines().collect();
    if lines.iter().any(|l| l.trim() == "…") {
        return Err("This site is split across non-adjacent lines; edit it as text".into());
    }
    if multiline_quote(&lines) {
        return Err("A quoted value spans several lines; edit it as text".into());
    }
    let mut i = 0;
    let mut leading = vec![];
    while i < lines.len() && (lines[i].trim().is_empty() || lines[i].trim_start().starts_with('#')) {
        leading.push(lines[i].to_string());
        i += 1;
    }
    if i >= lines.len() {
        return Err("Block is empty".into());
    }
    let base = leading_ws(lines[i]).to_string();
    let cm = |l: &str| split_comment(l).1.map(|c| c.trim_end().to_string());
    let (header, matcher, handle) = if nested {
        let ml = lines[i];
        let ws = tokens(split_comment(ml).0);
        if brace_delta(ml) != 0 || ws.len() < 3 || !ws[0].starts_with('@') || ws[1] != "host" {
            return Err("Only a one-line `@name host ...` matcher can be edited visually (block-form matcher)".into());
        }
        let m = HostMatcher { raw: Some(ml.to_string()), name: ws[0].clone(), hosts: ws[2..].to_vec(), comment: cm(ml) };
        i += 1;
        let hl = *lines.get(i).ok_or("The matcher must be followed by `handle @name {`")?;
        if tokens(split_comment(hl).0) != ["handle", ws[0].as_str(), "{"] || brace_delta(hl) != 1 {
            return Err("The matcher must be followed directly by `handle @name {`".into());
        }
        (Header::default(), Some(m), Some(Line { raw: Some(hl.to_string()), comment: cm(hl) }))
    } else {
        let hl = lines[i];
        caddyfile::header_hosts(hl)?;
        let ws = tokens(split_comment(hl).0);
        if brace_delta(hl) != 1 {
            return Err("The site header must open exactly one block".into());
        }
        let addresses = ws[..ws.len() - 1].iter().flat_map(|t| t.split(',')).filter(|s| !s.trim().is_empty()).map(str::to_string).collect();
        (Header { raw: Some(hl.to_string()), addresses, comment: cm(hl) }, None, None)
    };
    let end = block_end(&lines, i).ok_or("Unbalanced braces in the block")?;
    if end != lines.len() - 1 {
        return Err("The block must be one site block ending at its closing brace".into());
    }
    let mut counts = HashMap::new();
    let items = parse_items(&lines[i + 1..end], lines[i], &mut counts, true)?;
    let indent = counts.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.len().cmp(&a.0.len()))).map(|(k, _)| k).unwrap_or_else(|| fallback_indent.to_string());
    Ok(SiteModel {
        kind: if nested { Kind::Nested } else { Kind::Site },
        leading,
        header,
        matcher,
        handle,
        close: Some(lines[end].to_string()),
        style: BlockStyle { indent, base },
        items,
    })
}

fn parse_items(lines: &[&str], parent: &str, counts: &mut HashMap<String, usize>, check: bool) -> Result<Vec<Item>, String> {
    let pws = leading_ws(parent);
    let mut out = vec![];
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        let t = l.trim();
        if t.is_empty() {
            out.push(Item { raw: Some(l.into()), comment: None, matcher: None, kind: ItemKind::Blank });
            i += 1;
            continue;
        }
        if t.starts_with('#') {
            out.push(Item { raw: Some(l.into()), comment: Some(t.into()), matcher: None, kind: ItemKind::Comment });
            i += 1;
            continue;
        }
        let d = brace_delta(l);
        if d < 0 {
            return Err(format!("Unexpected closing brace: {t}"));
        }
        let e = if d > 0 { block_end(lines, i).ok_or("Unbalanced braces in the block")? } else { i };
        if let Some(s) = leading_ws(l).strip_prefix(pws).filter(|s| !s.is_empty()) {
            *counts.entry(s.to_string()).or_default() += 1;
        }
        out.push(parse_item(&lines[i..=e], counts, check)?);
        i = e + 1;
    }
    Ok(out)
}

fn strip_item(it: &mut Item) {
    it.raw = None;
    if let ItemKind::Route { items, close, .. } = &mut it.kind {
        *close = None;
        items.iter_mut().for_each(strip_item);
    }
}

/// Clear every `raw` (and `close`) so the whole model is synthesized.
pub fn strip_raw(m: &mut SiteModel) {
    m.header.raw = None;
    if let Some(x) = &mut m.matcher {
        x.raw = None;
    }
    if let Some(h) = &mut m.handle {
        h.raw = None;
    }
    m.close = None;
    m.items.iter_mut().for_each(strip_item);
}

/// Split off an inline matcher token: `@name`, or a path / `*` followed by more arguments.
fn split_matcher(args: &[String]) -> (Option<String>, Vec<String>) {
    match args.first() {
        Some(f) if f.starts_with('@') || ((f.starts_with('/') || f == "*") && args.len() > 1) => (Some(f.clone()), args[1..].to_vec()),
        _ => (None, args.to_vec()),
    }
}

fn header_entry(raw: &[&str], toks: &[String], block: bool) -> Option<HeaderEntry> {
    if toks.len() != raw.len() || toks.is_empty() {
        return None;
    }
    if block && toks == ["defer"] {
        return Some(HeaderEntry { op: HeaderOp::Defer, name: None, value: None });
    }
    let n = &toks[0];
    let (op, name) = match n.chars().next()? {
        '+' => (HeaderOp::Add, &n[1..]),
        '-' => (HeaderOp::Del, &n[1..]),
        '>' | '?' => return None,
        _ => (HeaderOp::Set, n.as_str()),
    };
    // The name must have been written bare, so it renders back the same way.
    if name.is_empty() || raw[0] != n || q(name) != name {
        return None;
    }
    match (op, toks.len()) {
        (HeaderOp::Del, 1) => Some(HeaderEntry { op: HeaderOp::Del, name: Some(name.into()), value: None }),
        (op @ (HeaderOp::Add | HeaderOp::Set), 2) => Some(HeaderEntry { op, name: Some(name.into()), value: Some(raw[1].to_string()) }),
        _ => None,
    }
}

fn parse_item(ls: &[&str], counts: &mut HashMap<String, usize>, check: bool) -> Result<Item, String> {
    let first = ls[0];
    let (code, comment) = split_comment(first);
    let comment = comment.map(|c| c.trim_end().to_string());
    let mut ws = tokens(code);
    let raw = ls.join("\n");
    let other = Item { raw: Some(raw.clone()), comment: None, matcher: None, kind: ItemKind::Other { lines: ls.iter().map(|l| l.to_string()).collect() } };
    let is_block = ls.len() > 1;
    if is_block {
        if ws.last().map(String::as_str) != Some("{") || !code.trim_end().ends_with(" {") {
            return Ok(other);
        }
        ws.pop();
    }
    let body: &[&str] = if is_block { &ls[1..ls.len() - 1] } else { &[] };
    let name = ws[0].clone();

    // Routes keep only their opening and closing lines raw; children carry their own.
    if let Some(form) = match name.as_str() {
        "handle" => Some(RouteForm::Handle),
        "handle_path" => Some(RouteForm::HandlePath),
        "route" => Some(RouteForm::Route),
        _ => None,
    } {
        if !is_block || ws.len() > 2 {
            return Ok(other);
        }
        let items = parse_items(body, first, counts, check)?;
        return Ok(Item {
            raw: Some(first.to_string()),
            comment,
            matcher: ws.get(1).cloned(),
            kind: ItemKind::Route { form, items, close: Some(ls[ls.len() - 1].to_string()) },
        });
    }
    // Structured leaf blocks synthesize their own closing line, so it must be a bare `}`.
    if is_block && ls[ls.len() - 1].trim() != "}" {
        return Ok(other);
    }
    let lines_of = |b: &[&str]| b.iter().map(|l| l.to_string()).collect::<Vec<_>>();
    let (matcher, args) = split_matcher(&ws[1..]);
    let parsed: Option<(Option<String>, ItemKind)> = match name.as_str() {
        "import" if !is_block && ws.len() >= 2 => Some((None, ItemKind::Import { name: ws[1].clone(), args: ws[2..].to_vec() })),
        n if n.starts_with('@') && !is_block && ws.len() >= 2 => Some((None, ItemKind::Matcher { name: ws[0].clone(), def: ws[1..].to_vec() })),
        "reverse_proxy" => parse_proxy(body).map(|(tls_insecure, headers, extra)| (matcher, ItemKind::Proxy { upstreams: args, tls_insecure, headers, extra })),
        "root" if !is_block && args.len() == 1 => Some((matcher, ItemKind::Root { path: args[0].clone() })),
        // Block-form `browse` would stay on behind an unchecked checkbox, so keep that verbatim.
        "file_server" if (args.is_empty() || args == ["browse"]) && !body.iter().any(|l| tokens(split_comment(l).0).first().is_some_and(|t| t == "browse")) => Some((matcher, ItemKind::FileServer { browse: !args.is_empty(), extra: lines_of(body) })),
        "try_files" if !is_block && !args.is_empty() => Some((matcher, ItemKind::TryFiles { args })),
        "redir" if !is_block && (1..=2).contains(&args.len()) => Some((matcher, ItemKind::Redir { to: args[0].clone(), code: args.get(1).cloned() })),
        "respond" => {
            let st = |s: &str| if s.len() == 3 && s.chars().all(|c| c.is_ascii_digit()) { s.parse::<u16>().ok() } else { None };
            let bs = match args.as_slice() {
                [] => Some((None, None)),
                [a] => Some(match st(a) {
                    Some(s) => (None, Some(s)),
                    None => (Some(a.clone()), None),
                }),
                [a, b] => st(b).map(|s| (Some(a.clone()), Some(s))),
                _ => None,
            };
            // A `body` subdirective would clash with an edited positional body ("body already
            // specified"), so such responses stay verbatim.
            let block_body = body.iter().any(|l| tokens(split_comment(l).0).first().is_some_and(|t| t == "body"));
            bs.filter(|_| !block_body)
                .filter(|(b, _)| !b.as_ref().is_some_and(|b| (b.contains('"') && b.contains('`')) || !body_representable(b)))
                .map(|(body_s, status)| (matcher, ItemKind::Respond { body: body_s, status, extra: lines_of(body) }))
        }
        "encode" if !is_block => Some((matcher, ItemKind::Encode { args })),
        "header" => {
            let entries = if is_block {
                if !args.is_empty() {
                    None
                } else {
                    body.iter()
                        .map(|l| {
                            let (c, cm) = split_comment(l);
                            if cm.is_some() {
                                return None;
                            }
                            header_entry(&raw_tokens(c), &tokens(c), true)
                        })
                        .collect::<Option<Vec<_>>>()
                }
            } else {
                // Raw tokens after the directive name and matcher.
                let rt = raw_tokens(code);
                let skip = 1 + matcher.is_some() as usize;
                if rt.len() < skip {
                    None
                } else {
                    header_entry(&rt[skip..], &args, false).map(|e| vec![e])
                }
            };
            entries.map(|entries| (matcher, ItemKind::Header { entries }))
        }
        "basic_auth" | "basicauth" if is_block => {
            let realm = match args.as_slice() {
                [] => Some(None),
                [a, r] if a == "bcrypt" => Some(Some(r.clone())),
                _ => None,
            };
            let users = body
                .iter()
                .map(|l| {
                    let (c, cm) = split_comment(l);
                    match (cm, tokens(c).as_slice()) {
                        (None, [n, h]) => Some(AuthUser { name: n.clone(), hash: h.clone() }),
                        _ => None,
                    }
                })
                .collect::<Option<Vec<_>>>();
            let directive = if name == "basic_auth" { AuthDirective::BasicAuth } else { AuthDirective::Basicauth };
            realm.zip(users).map(|(realm, users)| (matcher, ItemKind::BasicAuth { directive, realm, users }))
        }
        "log" => Some((None, ItemKind::Log { args: ws[1..].to_vec(), body: lines_of(body) })),
        "tls" => Some((None, ItemKind::Tls { args: ws[1..].to_vec(), body: lines_of(body) })),
        _ => None,
    };
    let Some((matcher, kind)) = parsed else { return Ok(other) };
    let item = Item { raw: Some(raw), comment, matcher, kind };
    if check && !resynthesizes(&item) {
        return Ok(other);
    }
    Ok(item)
}

/// Whether the item, synthesized from its fields, parses back to the same fields. Anything
/// that wouldn't (unusual quoting, odd placement) is kept as `other` instead.
fn resynthesizes(item: &Item) -> bool {
    let mut probe = item.clone();
    strip_item(&mut probe);
    let mut out = vec![];
    render_item(&probe, 0, &BlockStyle { indent: "\t".into(), base: String::new() }, &mut out);
    let text = out.join("\n");
    let lines: Vec<&str> = text.lines().collect();
    match parse_items(&lines, "", &mut HashMap::new(), false) {
        Ok(mut its) if its.len() == 1 => {
            strip_item(&mut its[0]);
            its[0] == probe
        }
        _ => false,
    }
}

type ProxyBody = (bool, Vec<ProxyHeader>, Vec<String>);

fn parse_proxy(body: &[&str]) -> Option<ProxyBody> {
    let (mut tls, mut headers, mut extra) = (false, vec![], vec![]);
    // Rendering emits transport, then headers, then extra lines. Header order matters (a later
    // `header_up` overrides an earlier one), so only bodies already in that order and without
    // comments are structured; anything else keeps the whole proxy verbatim.
    if body.iter().any(|l| l.trim_start().starts_with('#') || split_comment(l).1.is_some()) {
        return None;
    }
    let mut j = 0;
    while j < body.len() {
        let l = body[j];
        let (c, cm) = split_comment(l);
        let t = tokens(c);
        if brace_delta(l) > 0 {
            let e = block_end(body, j)?;
            let blk = &body[j..=e];
            let simple = |x: &str| split_comment(x).1.is_none();
            if !tls && blk.len() == 3 && cm.is_none() && t == ["transport", "http", "{"] && tokens(blk[1]) == ["tls_insecure_skip_verify"] && simple(blk[1]) && blk[2].trim() == "}" {
                if !headers.is_empty() || !extra.is_empty() {
                    return None;
                }
                tls = true;
            } else {
                extra.extend(blk.iter().map(|x| x.to_string()));
            }
            j = e + 1;
            continue;
        }
        let rt = raw_tokens(c);
        let dir = match t.first().map(String::as_str) {
            Some("header_up") => Some(Dir::Up),
            Some("header_down") => Some(Dir::Down),
            _ => None,
        };
        match dir {
            Some(dir) if cm.is_none() && rt.len() == t.len() && rt[1..].first().is_some_and(|n| *n == t[1] && q(n) == *n) && (t.len() == 3 || (t.len() == 2 && t[1].starts_with('-'))) => {
                if !extra.is_empty() {
                    return None;
                }
                headers.push(ProxyHeader { dir, name: t[1].clone(), value: rt.get(2).map(|v| v.to_string()) });
            }
            _ => extra.push(l.to_string()),
        }
        j += 1;
    }
    Some((tls, headers, extra))
}

fn line(style: &BlockStyle, depth: usize, text: &str, comment: Option<&String>) -> String {
    let mut s = format!("{}{}{text}", style.base, style.indent.repeat(depth));
    if let Some(c) = comment {
        s.push_str("  ");
        s.push_str(c);
    }
    s
}

fn head(name: &str, matcher: &Option<String>, args: impl IntoIterator<Item = String>) -> String {
    let mut parts = vec![name.to_string()];
    parts.extend(matcher.clone());
    parts.extend(args);
    parts.join(" ")
}

fn render_item(it: &Item, depth: usize, st: &BlockStyle, out: &mut Vec<String>) {
    if let ItemKind::Route { form, items, close } = &it.kind {
        let name = match form {
            RouteForm::Handle => "handle",
            RouteForm::HandlePath => "handle_path",
            RouteForm::Route => "route",
        };
        out.push(it.raw.clone().unwrap_or_else(|| line(st, depth, &format!("{} {{", head(name, &it.matcher, [])), it.comment.as_ref())));
        for c in items {
            render_item(c, depth + 1, st, out);
        }
        out.push(close.clone().unwrap_or_else(|| line(st, depth, "}", None)));
        return;
    }
    if let Some(r) = &it.raw {
        out.push(r.clone());
        return;
    }
    let qs = |v: &[String]| v.iter().map(|a| q(a)).collect::<Vec<_>>();
    let inner = |text: String| line(st, depth + 1, &text, None);
    let m = &it.matcher;
    let (text, sub): (String, Vec<String>) = match &it.kind {
        ItemKind::Blank => {
            out.push(String::new());
            return;
        }
        ItemKind::Comment => {
            out.push(line(st, depth, it.comment.as_deref().unwrap_or("#"), None));
            return;
        }
        ItemKind::Other { lines } => {
            out.extend(lines.iter().cloned());
            return;
        }
        ItemKind::Route { .. } => unreachable!(),
        ItemKind::Import { name, args } => (head("import", &None, std::iter::once(q(name)).chain(qs(args))), vec![]),
        ItemKind::Matcher { name, def } => (head(name, &None, qs(def)), vec![]),
        ItemKind::Proxy { upstreams, tls_insecure, headers, extra } => {
            let mut sub = vec![];
            if *tls_insecure {
                sub.push(inner("transport http {".into()));
                sub.push(line(st, depth + 2, "tls_insecure_skip_verify", None));
                sub.push(inner("}".into()));
            }
            for h in headers {
                let d = match h.dir {
                    Dir::Up => "header_up",
                    Dir::Down => "header_down",
                };
                sub.push(inner(head(d, &None, std::iter::once(h.name.clone()).chain(h.value.clone()))));
            }
            sub.extend(extra.iter().cloned());
            (head("reverse_proxy", m, qs(upstreams)), sub)
        }
        ItemKind::Root { path } => (head("root", m, [q(path)]), vec![]),
        ItemKind::FileServer { browse, extra } => (head("file_server", m, browse.then(|| "browse".to_string())), extra.clone()),
        ItemKind::TryFiles { args } => (head("try_files", m, qs(args)), vec![]),
        ItemKind::Redir { to, code } => (head("redir", m, std::iter::once(q(to)).chain(code.as_deref().map(q))), vec![]),
        ItemKind::Respond { body, status, extra } => (head("respond", m, body.as_deref().map(quote_body).into_iter().chain(status.map(|s| s.to_string()))), extra.clone()),
        ItemKind::Encode { args } => (head("encode", m, qs(args)), vec![]),
        ItemKind::Header { entries } => {
            let ent = |e: &HeaderEntry| {
                let n = e.name.clone().unwrap_or_default();
                match e.op {
                    HeaderOp::Defer => "defer".to_string(),
                    HeaderOp::Del => format!("-{n}"),
                    HeaderOp::Add => format!("+{n} {}", e.value.clone().unwrap_or_default()),
                    HeaderOp::Set => format!("{n} {}", e.value.clone().unwrap_or_default()),
                }
            };
            match entries.as_slice() {
                [e] if e.op != HeaderOp::Defer => (head("header", m, [ent(e)]), vec![]),
                _ => {
                    let mut sub: Vec<String> = entries.iter().map(|e| inner(ent(e))).collect();
                    if sub.is_empty() {
                        sub = vec![];
                    }
                    let t = head("header", m, []);
                    out.push(line(st, depth, &format!("{t} {{"), it.comment.as_ref()));
                    out.extend(sub);
                    out.push(line(st, depth, "}", None));
                    return;
                }
            }
        }
        ItemKind::BasicAuth { directive, realm, users } => {
            let d = match directive {
                AuthDirective::BasicAuth => "basic_auth",
                AuthDirective::Basicauth => "basicauth",
            };
            let args = realm.as_ref().map(|r| vec!["bcrypt".to_string(), q(r)]).unwrap_or_default();
            out.push(line(st, depth, &format!("{} {{", head(d, m, args)), it.comment.as_ref()));
            out.extend(users.iter().map(|u| inner(format!("{} {}", q(&u.name), q(&u.hash)))));
            out.push(line(st, depth, "}", None));
            return;
        }
        ItemKind::Log { args, body } => (head("log", &None, qs(args)), body.clone()),
        ItemKind::Tls { args, body } => (head("tls", &None, qs(args)), body.clone()),
    };
    if sub.is_empty() {
        out.push(line(st, depth, &text, it.comment.as_ref()));
    } else {
        out.push(line(st, depth, &format!("{text} {{"), it.comment.as_ref()));
        out.extend(sub);
        out.push(line(st, depth, "}", None));
    }
}

/// Render one item exactly as `render_block` would emit it inside the site (depth 1).
pub fn render_one(it: &Item, style: &BlockStyle) -> String {
    let mut out = vec![];
    render_item(it, 1, style, &mut out);
    out.join("\n")
}

/// Render a model back to text (no trailing newline, matching `Target.text`).
pub fn render_block(m: &SiteModel) -> String {
    let st = &m.style;
    let mut out: Vec<String> = m.leading.clone();
    match m.kind {
        Kind::Site => {
            let h = &m.header;
            out.push(h.raw.clone().unwrap_or_else(|| line(st, 0, &format!("{} {{", h.addresses.join(", ")), h.comment.as_ref())));
        }
        Kind::Nested => {
            let name = m.matcher.as_ref().map(|x| x.name.clone()).unwrap_or_else(|| "@site".into());
            if let Some(x) = &m.matcher {
                out.push(x.raw.clone().unwrap_or_else(|| {
                    let hosts: Vec<String> = x.hosts.iter().map(|h| q(h)).collect();
                    line(st, 0, &format!("{} host {}", x.name, hosts.join(" ")), x.comment.as_ref())
                }));
            }
            let h = m.handle.clone().unwrap_or_default();
            out.push(h.raw.unwrap_or_else(|| line(st, 0, &format!("handle {name} {{"), h.comment.as_ref())));
        }
    }
    for it in &m.items {
        render_item(it, 1, st, &mut out);
    }
    out.push(m.close.clone().unwrap_or_else(|| line(st, 0, "}", None)));
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: &str = "# leading comment\n# second\nfoo.ex.com https://bar.ex.com:443 { # the site\n\timport common\n\timport snip arg1\n  \n\t# a comment with trailing spaces   \n\n\n\t@root path /\n\tredir @root https://foo.ex.com/app{uri} 308\n\trespond /x `a { } # \"b\"` 200\n\treverse_proxy app:80 {\n\t\ttransport http {\n\t\t\ttls_insecure_skip_verify\n\t\t}\n\t\theader_up Host {upstream_hostport}\n\t\theader_down -Server\n\t\tlb_policy first\n\t}\n    handle /api/* {\n        reverse_proxy api:1\n    }\n\thandle_path /static/* {\n\t  root * /srv\n\t  file_server browse\n\t  try_files {path} /index.html\n\t}\n\thandle {\n\t\trespond 404\n\t}\n\tbasic_auth {\n\t\talice $2a$14$abcdefghijklmnopqrstuuvwxyzABCDEFGHIJKLMNOPQRSTUVWXY\n\t}\n\theader {\n\t\t-Server\n\t\t+X-A b\n\t\tStrict-Transport-Security \"max-age=1; includeSubDomains\"\n\t}\n\theader X-Frame-Options \"DENY\" # inline\n\trequest_body {\n\t\tmax_size 10MB\n\t}\n\tencode zstd gzip\n\tlog {\n\t\toutput file /x\n\t}\n\ttls internal\n\trespond \"ok\"\n}";
    const COMMA: &str = "a.ex.com, https://b.ex.com:443 {  # trailing\n  reverse_proxy x:1\n} # end";
    const NESTED: &str = "\t# app\n\t@a host a.ex.com \"b.ex.com\" # hosts\n\thandle @a { # handle\n\t\treverse_proxy a:80\n\t\tencode gzip\n\t}";

    fn kinds(m: &SiteModel) -> Vec<String> {
        m.items.iter().map(|i| serde_json::to_value(i).unwrap()["type"].as_str().unwrap().to_string()).collect()
    }

    fn idempotent(text: &str, nested: bool) {
        let mut a = parse_block(text, nested, "\t").unwrap();
        strip_raw(&mut a);
        let synth = render_block(&a);
        assert!(caddyfile::balanced(&synth), "{synth}");
        if nested {
            caddyfile::single_nested_hosts(&synth).unwrap();
        } else {
            caddyfile::single_site_hosts(&synth).unwrap();
        }
        let mut b = parse_block(&synth, nested, "\t").unwrap();
        strip_raw(&mut b);
        assert_eq!(a, b, "{synth}");
        assert_eq!(render_block(&b), synth);
    }

    #[test]
    fn round_trips_fixtures() {
        for (t, n) in [(SITE, false), (COMMA, false), (NESTED, true)] {
            let m = parse_block(t, n, "\t").unwrap();
            assert_eq!(render_block(&m), t);
            // Through JSON too, as the frontend will send it.
            let j = serde_json::to_string(&m).unwrap();
            let back: SiteModel = serde_json::from_str(&j).unwrap();
            assert_eq!(back, m);
            idempotent(t, n);
        }
    }

    #[test]
    fn parses_shapes() {
        let m = parse_block(SITE, false, "  ").unwrap();
        assert_eq!(m.leading, vec!["# leading comment", "# second"]);
        assert_eq!(m.header.addresses, vec!["foo.ex.com", "https://bar.ex.com:443"]);
        assert_eq!(m.header.comment.as_deref(), Some("# the site"));
        assert_eq!(m.style, BlockStyle { indent: "\t".into(), base: "".into() });
        assert_eq!(
            kinds(&m),
            [
                "import", "import", "blank", "comment", "blank", "blank", "matcher", "redir", "respond", "proxy", "route", "route", "route", "basic_auth", "header", "header", "other", "encode", "log", "tls",
                "respond"
            ]
        );
        let it = |i: usize| &m.items[i];
        assert_eq!(it(1).kind, ItemKind::Import { name: "snip".into(), args: vec!["arg1".into()] });
        assert_eq!(it(2).raw.as_deref(), Some("  "));
        assert_eq!(it(6).kind, ItemKind::Matcher { name: "@root".into(), def: vec!["path".into(), "/".into()] });
        assert_eq!(it(7).matcher.as_deref(), Some("@root"));
        assert_eq!(it(7).kind, ItemKind::Redir { to: "https://foo.ex.com/app{uri}".into(), code: Some("308".into()) });
        assert_eq!(it(8).matcher.as_deref(), Some("/x"));
        assert_eq!(it(8).kind, ItemKind::Respond { body: Some("a { } # \"b\"".into()), status: Some(200), extra: vec![] });
        let ItemKind::Proxy { upstreams, tls_insecure, headers, extra } = &it(9).kind else { panic!() };
        assert_eq!(upstreams, &["app:80"]);
        assert!(tls_insecure);
        assert_eq!(headers[0], ProxyHeader { dir: Dir::Up, name: "Host".into(), value: Some("{upstream_hostport}".into()) });
        assert_eq!(headers[1], ProxyHeader { dir: Dir::Down, name: "-Server".into(), value: None });
        assert_eq!(extra, &["\t\tlb_policy first"]);
        let ItemKind::Route { form, items, .. } = &it(11).kind else { panic!() };
        assert_eq!((form, it(11).matcher.as_deref()), (&RouteForm::HandlePath, Some("/static/*")));
        assert_eq!(items[0].kind, ItemKind::Root { path: "/srv".into() });
        assert_eq!(items[0].matcher.as_deref(), Some("*"));
        assert_eq!(items[1].kind, ItemKind::FileServer { browse: true, extra: vec![] });
        assert_eq!(it(12).matcher, None);
        let ItemKind::BasicAuth { users, realm, .. } = &it(13).kind else { panic!() };
        assert_eq!((users[0].name.as_str(), realm), ("alice", &None));
        let ItemKind::Header { entries } = &it(14).kind else { panic!() };
        assert_eq!(entries[0], HeaderEntry { op: HeaderOp::Del, name: Some("Server".into()), value: None });
        assert_eq!(entries[1], HeaderEntry { op: HeaderOp::Add, name: Some("X-A".into()), value: Some("b".into()) });
        // Header values are raw tokens, quotes included.
        assert_eq!(entries[2].value.as_deref(), Some("\"max-age=1; includeSubDomains\""));
        assert_eq!(it(15).kind, ItemKind::Header { entries: vec![HeaderEntry { op: HeaderOp::Set, name: Some("X-Frame-Options".into()), value: Some("\"DENY\"".into()) }] });
        assert_eq!(it(15).comment.as_deref(), Some("# inline"));
        assert_eq!(it(20).kind, ItemKind::Respond { body: Some("ok".into()), status: None, extra: vec![] });

        let n = parse_block(NESTED, true, "  ").unwrap();
        assert_eq!(n.kind, Kind::Nested);
        assert_eq!(n.matcher.as_ref().unwrap().hosts, vec!["a.ex.com", "b.ex.com"]);
        assert_eq!(n.style, BlockStyle { indent: "\t".into(), base: "\t".into() });
        assert_eq!(n.handle.as_ref().unwrap().comment.as_deref(), Some("# handle"));
    }

    #[test]
    fn json_shape() {
        let m = parse_block("a.com {\n\theader X \"v w\"\n}", false, "\t").unwrap();
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["kind"], "site");
        assert_eq!(v["items"][0]["type"], "header");
        assert_eq!(v["items"][0]["entries"][0], serde_json::json!({"op": "set", "name": "X", "value": "\"v w\""}));
        assert!(v["items"][0]["matcher"].is_null());
    }

    #[test]
    fn synthesizes_edits() {
        let mut m = parse_block(SITE, false, "\t").unwrap();
        m.items[7].raw = None;
        m.items[7].kind = ItemKind::Redir { to: "https://x.com{uri}".into(), code: None };
        let out = render_block(&m);
        assert!(out.contains("\n\tredir @root https://x.com{uri}\n"), "{out}");
        assert_eq!(out.lines().count(), SITE.lines().count());
        // Editing a child of a route leaves the route's own lines raw.
        let ItemKind::Route { items, .. } = &mut m.items[10].kind else { panic!() };
        items[0].raw = None;
        let out = render_block(&m);
        assert!(out.contains("    handle /api/* {\n\t\treverse_proxy api:1\n    }"), "{out}");
    }

    #[test]
    fn new_bodies_round_trip() {
        let st = BlockStyle { indent: "\t".into(), base: String::new() };
        for b in ["a\\", "a b\\", "say \"hi\"", "a\\b", "plain", "has `tick`", "C:\\dir\\"] {
            let it = Item { raw: None, comment: None, matcher: None, kind: ItemKind::Respond { body: Some(b.into()), status: Some(200), extra: vec![] } };
            if !body_representable(b) {
                assert!(check_items(std::slice::from_ref(&it)).is_err(), "{b}");
                continue;
            }
            let text = render_one(&it, &st);
            let lines: Vec<&str> = text.lines().collect();
            let back = parse_items(&lines, "", &mut HashMap::new(), false).unwrap();
            let ItemKind::Respond { body, .. } = &back[0].kind else { panic!("{text}") };
            assert_eq!(body.as_deref(), Some(b), "{text}");
        }
        assert!(q("a\\").starts_with('`'));
        // A backtick plus a trailing backslash can't be expressed in any quoting.
        assert!(!body_representable("`x\\"));
    }

    #[test]
    fn render_one_matches_block() {
        let mut m = parse_block(SITE, false, "\t").unwrap();
        let ItemKind::Route { items, .. } = &mut m.items[10].kind else { panic!() };
        items[0].raw = None;
        let full = render_block(&m);
        let one = render_one(&m.items[10], &m.style);
        assert!(full.contains(&format!("\n{one}\n")), "{one}");
        assert_eq!(one, "    handle /api/* {\n\t\treverse_proxy api:1\n    }");
    }

    #[test]
    fn refuses_unsupported() {
        assert!(parse_block("@a {\n\thost a.com\n}\nhandle @a {\n}", true, "\t").unwrap_err().contains("block-form"));
        assert!(parse_block("@a host a.com\n…\nhandle @a {\n}", true, "\t").is_err());
        assert!(parse_block("a.com {\n\trespond <<EOF\n\thi\n\tEOF\n}", false, "\t").is_err());
        assert!(parse_block("a.com {\n", false, "\t").is_err());
        assert!(parse_block("a.com {\n}\nb.com {\n}", false, "\t").is_err());
        assert!(parse_block("(snip) {\n}", false, "\t").is_err());
        // Unsynthesizable respond bodies stay verbatim.
        let m = parse_block("a.com {\n\trespond \"a`b\\\"c\"\n}", false, "\t").unwrap();
        assert_eq!(kinds(&m), ["other"]);
    }

    /// Every editable block in `content` parses, round-trips byte for byte, and re-synthesizes.
    /// Returns (parsed, total).
    pub(super) fn check_file(content: &str) -> (usize, usize) {
        let style = caddyfile::infer_style(content);
        let lines: Vec<&str> = content.lines().collect();
        let (mut ok, mut total) = (0, 0);
        for s in caddyfile::parse(&lines) {
            let mut hosts: Vec<String> = s.hosts.first().cloned().into_iter().collect();
            hosts.extend(s.nested.iter().map(|x| x.hosts[0].clone()));
            for h in hosts {
                let Ok(t) = caddyfile::find(content, &h) else {
                    println!("SKIP {h}: not editable");
                    continue;
                };
                if t.ranges.len() != 1 {
                    println!("SKIP {h}: multi-range");
                    continue;
                }
                total += 1;
                match parse_block(&t.text, t.parent.is_some(), &style.indent) {
                    Ok(m) => {
                        let r = render_block(&m);
                        assert_eq!(r, t.text, "{h}");
                        assert_eq!(caddyfile::replace(content, &t, &r).unwrap(), content, "{h}");
                        idempotent(&t.text, t.parent.is_some());
                        ok += 1;
                    }
                    Err(e) => println!("FAIL {h}: {e}"),
                }
            }
        }
        (ok, total)
    }

    #[test]
    fn real_file_fixture() {
        let content = include_str!("testdata/Caddyfile.fixture");
        let (ok, total) = check_file(content);
        println!("{ok}/{total} blocks round-tripped");
        assert!(total > 0);
        assert_eq!(ok, total);
    }

    /// CADDYFILE_TEST=path cargo test real_file -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_file_live() {
        let content = std::fs::read_to_string(std::env::var("CADDYFILE_TEST").unwrap()).unwrap();
        let (ok, total) = check_file(&content);
        println!("{ok}/{total} blocks round-tripped");
        assert_eq!(ok, total);
    }

    #[test]
    fn proxy_order_kept_or_verbatim() {
        let kind = |body: &str| {
            let t = format!("a.com {{\n\treverse_proxy x:1 {{\n{body}\n\t}}\n}}");
            let m = parse_block(&t, false, "\t").unwrap();
            assert_eq!(render_block(&m), t);
            kinds(&m)[0].clone()
        };
        // A comment, or a structured header after an extra line, would be reordered on render.
        assert_eq!(kind("\t\theader_up Host first.example # c\n\t\theader_up Host second.example"), "other");
        assert_eq!(kind("\t\t# note\n\t\theader_up Host a"), "other");
        assert_eq!(kind("\t\tlb_policy first\n\t\theader_up Host a"), "other");
        assert_eq!(kind("\t\theader_up Host a\n\t\ttransport http {\n\t\t\ttls_insecure_skip_verify\n\t\t}"), "other");
        assert_eq!(kind("\t\theader_up Host a\n\t\theader_up Host b\n\t\tlb_policy first"), "proxy");
    }

    #[test]
    fn block_browse_is_custom() {
        let kind = |t: &str| kinds(&parse_block(t, false, "\t").unwrap())[0].clone();
        assert_eq!(kind("a.com {\n\tfile_server {\n\t\tbrowse\n\t}\n}"), "other");
        assert_eq!(kind("a.com {\n\tfile_server {\n\t\tbrowse /tpl.html\n\t}\n}"), "other");
        assert_eq!(kind("a.com {\n\tfile_server {\n\t\thide .git\n\t}\n}"), "file_server");
        assert_eq!(kind("a.com {\n\tfile_server browse\n}"), "file_server");
    }

    #[test]
    fn multiline_quotes_rejected() {
        for t in ["a.com {\n\trespond `hello\nworld` 200\n}", "a.com {\n\trespond \"hello\nworld\"\n}"] {
            assert!(parse_block(t, false, "\t").unwrap_err().contains("spans several lines"));
        }
        assert!(parse_block("a.com {\n\trespond \"a\\\"b\" # `x\n}", false, "\t").is_ok());
        // Round 8: a block `body` stays verbatim; other block options still parse.
        let m = parse_block("a.com {\n\trespond 200 {\n\t\tbody \"hello\" # c\n\t}\n}", false, "\t").unwrap();
        assert!(matches!(m.items[0].kind, ItemKind::Other { .. }));
        let m = parse_block("a.com {\n\trespond 200 {\n\t\tclose\n\t}\n}", false, "\t").unwrap();
        assert!(matches!(m.items[0].kind, ItemKind::Respond { .. }));
    }
}
