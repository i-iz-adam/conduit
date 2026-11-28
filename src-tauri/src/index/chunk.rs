//! Language detection, lightweight symbol extraction (Rust, TS/JS, Python, Go) and chunking.
//!
//! Symbol extraction is line-based and indentation-aware, not a parser: it is fast, never fails on broken code,
//! and is right for rustfmt/prettier/black-style sources. Known limits: declarations inside multi-line string
//! literals look like real ones, and one-line `fn a() {} fn b() {}` yields only the first.

use regex::Regex;
use std::sync::OnceLock;

pub const CHUNK_TARGET_LINES: usize = 60;
pub const CHUNK_MAX_LINES: usize = 80;
pub const CHUNK_MIN_LINES: usize = 20;
pub const CHUNK_OVERLAP: usize = 8;
pub const DOC_SECTION_MAX_LINES: usize = 60;
pub const MAX_CHUNK_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Code,
    Doc,
}

impl FileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FileKind::Code => "code",
            FileKind::Doc => "doc",
        }
    }
}

/// (language, kind). Unknown extensions are generic code (trigram index, no symbols).
pub fn language_for(rel_path: &str) -> (&'static str, FileKind) {
    let name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "dockerfile" => return ("dockerfile", FileKind::Code),
        "makefile" | "gnumakefile" => return ("make", FileKind::Code),
        "readme" | "license" | "licence" | "changelog" | "notice" | "authors" => return ("text", FileKind::Doc),
        _ => {}
    }
    let ext = lower.rsplit_once('.').filter(|(s, _)| !s.is_empty()).map(|(_, e)| e).unwrap_or("");
    let lang = match ext {
        "rs" => ("rust", FileKind::Code),
        "ts" | "tsx" | "mts" | "cts" => ("typescript", FileKind::Code),
        "js" | "jsx" | "mjs" | "cjs" => ("javascript", FileKind::Code),
        "py" | "pyi" => ("python", FileKind::Code),
        "go" => ("go", FileKind::Code),
        "md" | "markdown" | "mdx" => ("markdown", FileKind::Doc),
        "txt" | "rst" | "adoc" | "org" => ("text", FileKind::Doc),
        "toml" => ("toml", FileKind::Code),
        "json" | "jsonc" | "json5" => ("json", FileKind::Code),
        "yaml" | "yml" => ("yaml", FileKind::Code),
        "html" | "htm" => ("html", FileKind::Code),
        "css" | "scss" | "less" => ("css", FileKind::Code),
        "sql" => ("sql", FileKind::Code),
        "sh" | "bash" | "zsh" => ("shell", FileKind::Code),
        "ps1" | "psm1" => ("powershell", FileKind::Code),
        "bat" | "cmd" => ("batch", FileKind::Code),
        "c" | "h" => ("c", FileKind::Code),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => ("cpp", FileKind::Code),
        "java" => ("java", FileKind::Code),
        "kt" | "kts" => ("kotlin", FileKind::Code),
        "cs" => ("csharp", FileKind::Code),
        "rb" => ("ruby", FileKind::Code),
        "php" => ("php", FileKind::Code),
        "swift" => ("swift", FileKind::Code),
        "vue" => ("vue", FileKind::Code),
        "svelte" => ("svelte", FileKind::Code),
        "xml" => ("xml", FileKind::Code),
        "ini" | "cfg" | "conf" | "env" => ("config", FileKind::Code),
        "" => ("text", FileKind::Code),
        _ => ("text", FileKind::Code),
    };
    lang
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    /// 1-based line of the declaration.
    pub line: u32,
    pub kind: &'static str,
    pub name: String,
    /// Title shown in results, e.g. `fn quota::pick`, `class Router`, `def Router.pick`.
    pub display: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub start_line: u32,
    pub end_line: u32,
    /// Title of the first symbol in the chunk (or the one it continues); empty for plain text.
    pub symbol: String,
    /// Every symbol name in the chunk, space separated, for the trigram `symbol` column.
    pub symbols: String,
    pub text: String,
}

fn re(s: &str) -> Regex {
    Regex::new(s).expect("static regex")
}

fn indent_of(line: &str) -> usize {
    let mut n = 0;
    for c in line.chars() {
        match c {
            ' ' => n += 1,
            '\t' => n += 4,
            _ => break,
        }
    }
    n
}

fn is_comment(t: &str) -> bool {
    t.starts_with("//") || t.starts_with("/*") || t.starts_with('*')
}

/// Module name for a Rust file: `router/quota.rs` -> `quota`, `router/mod.rs` -> `router`, `lib.rs` -> `crate`.
pub fn rust_module(rel_path: &str) -> String {
    let mut parts: Vec<&str> = rel_path.split('/').collect();
    let file = parts.pop().unwrap_or("");
    let stem = file.strip_suffix(".rs").unwrap_or(file);
    match stem {
        "mod" => parts.last().map(|s| s.to_string()).unwrap_or_else(|| "crate".into()),
        "lib" | "main" => "crate".into(),
        s => s.to_string(),
    }
}

struct Scope {
    indent: usize,
    owner: String,
}

fn pop_scopes(stack: &mut Vec<Scope>, indent: usize) {
    while stack.last().map(|s| s.indent >= indent).unwrap_or(false) {
        stack.pop();
    }
}

struct RustRes {
    func: Regex,
    item: Regex,
    imp: Regex,
    konst: Regex,
    mac: Regex,
}

fn rust_res() -> &'static RustRes {
    static R: OnceLock<RustRes> = OnceLock::new();
    R.get_or_init(|| RustRes {
        func: re(r#"^(\s*)(?:pub(?:\([^)]*\))?\s+)?(?:default\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?(?:extern\s+"[^"]*"\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)"#),
        item: re(r"^(\s*)(?:pub(?:\([^)]*\))?\s+)?(struct|enum|trait|union|type|mod)\s+([A-Za-z_][A-Za-z0-9_]*)"),
        imp: re(r"^(\s*)(?:unsafe\s+)?impl(?:\s*<[^>]*>)?\s+(?:(!?[A-Za-z_][\w:]*(?:<[^>]*>)?)\s+for\s+)?([A-Za-z_&][\w:]*)"),
        konst: re(r"^(\s*)(?:pub(?:\([^)]*\))?\s+)?(?:const|static)\s+(?:mut\s+)?([A-Z_][A-Z0-9_]*)\s*:"),
        mac: re(r"^(\s*)(?:#\[macro_export\]\s*)?macro_rules!\s+([A-Za-z_]\w*)"),
    })
}

fn rust_symbols(rel_path: &str, text: &str) -> Vec<Symbol> {
    let r = rust_res();
    let module = rust_module(rel_path);
    let mut out = vec![];
    let mut stack: Vec<Scope> = vec![];
    for (i, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.is_empty() || is_comment(t) {
            continue;
        }
        let ind = indent_of(line);
        pop_scopes(&mut stack, ind);
        let ln = (i + 1) as u32;
        if let Some(c) = r.func.captures(line) {
            let name = c[2].to_string();
            let owner = stack.last().map(|s| s.owner.clone());
            let display = match owner {
                Some(o) => format!("fn {module}::{o}::{name}"),
                None => format!("fn {module}::{name}"),
            };
            out.push(Symbol { line: ln, kind: "fn", name, display });
        } else if let Some(c) = r.imp.captures(line) {
            let ty = c[3].trim_start_matches('&').to_string();
            let display = match c.get(2) {
                Some(tr) => format!("impl {} for {}", tr.as_str(), ty),
                None => format!("impl {module}::{ty}"),
            };
            out.push(Symbol { line: ln, kind: "impl", name: ty.clone(), display });
            if line.contains('{') || !line.trim_end().ends_with(';') {
                stack.push(Scope { indent: ind, owner: ty });
            }
        } else if let Some(c) = r.item.captures(line) {
            let (kind, name) = (c[2].to_string(), c[3].to_string());
            if kind == "mod" && line.trim_end().ends_with(';') {
                continue;
            }
            let display = if kind == "mod" { format!("mod {module}::{name}") } else { format!("{kind} {module}::{name}") };
            let k: &'static str = match kind.as_str() { "struct" => "struct", "enum" => "enum", "trait" => "trait", "union" => "union", "type" => "type", _ => "mod" };
            out.push(Symbol { line: ln, kind: k, name: name.clone(), display });
            if (k == "trait" || k == "mod") && !line.trim_end().ends_with(';') {
                stack.push(Scope { indent: ind, owner: name });
            }
        } else if let Some(c) = r.konst.captures(line) {
            out.push(Symbol { line: ln, kind: "const", name: c[2].to_string(), display: format!("const {module}::{}", &c[2]) });
        } else if let Some(c) = r.mac.captures(line) {
            out.push(Symbol { line: ln, kind: "macro", name: c[2].to_string(), display: format!("macro {}!", &c[2]) });
        }
    }
    out
}

struct TsRes {
    class: Regex,
    func: Regex,
    iface: Regex,
    ty: Regex,
    en: Regex,
    arrow: Regex,
    method: Regex,
}

fn ts_res() -> &'static TsRes {
    static R: OnceLock<TsRes> = OnceLock::new();
    R.get_or_init(|| TsRes {
        class: re(r"^(\s*)(?:export\s+)?(?:default\s+)?(?:declare\s+)?(?:abstract\s+)?class\s+([A-Za-z_$][\w$]*)"),
        func: re(r"^(\s*)(?:export\s+)?(?:default\s+)?(?:declare\s+)?(?:async\s+)?function\s*\*?\s*([A-Za-z_$][\w$]*)"),
        iface: re(r"^(\s*)(?:export\s+)?(?:declare\s+)?interface\s+([A-Za-z_$][\w$]*)"),
        ty: re(r"^(\s*)(?:export\s+)?(?:declare\s+)?type\s+([A-Za-z_$][\w$]*)\s*(?:<[^=]*>)?\s*="),
        en: re(r"^(\s*)(?:export\s+)?(?:declare\s+)?(?:const\s+)?enum\s+([A-Za-z_$][\w$]*)"),
        arrow: re(r"^(\s*)(?:export\s+)?(?:default\s+)?const\s+([A-Za-z_$][\w$]*)\s*(?::[^=]*)?=\s*(?:async\s*)?(?:function\b|\(|[A-Za-z_$][\w$]*\s*=>|(?:React\.)?(?:memo|forwardRef)\()"),
        method: re(r"^(\s+)(?:(?:public|private|protected|static|async|readonly|override|get|set)\s+)*([A-Za-z_$][\w$]*)\s*(?:<[^>]*>)?\("),
    })
}

fn ts_symbols(text: &str) -> Vec<Symbol> {
    let r = ts_res();
    let mut out = vec![];
    let mut stack: Vec<Scope> = vec![];
    const KW: [&str; 12] = ["if", "for", "while", "switch", "catch", "return", "function", "constructor_", "else", "with", "await", "new"];
    for (i, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.is_empty() || is_comment(t) {
            continue;
        }
        let ind = indent_of(line);
        pop_scopes(&mut stack, ind);
        let ln = (i + 1) as u32;
        if let Some(c) = r.class.captures(line) {
            let n = c[2].to_string();
            out.push(Symbol { line: ln, kind: "class", name: n.clone(), display: format!("class {n}") });
            stack.push(Scope { indent: ind, owner: n });
        } else if let Some(c) = r.func.captures(line) {
            out.push(Symbol { line: ln, kind: "function", name: c[2].to_string(), display: format!("function {}", &c[2]) });
        } else if let Some(c) = r.iface.captures(line) {
            out.push(Symbol { line: ln, kind: "interface", name: c[2].to_string(), display: format!("interface {}", &c[2]) });
        } else if let Some(c) = r.ty.captures(line) {
            out.push(Symbol { line: ln, kind: "type", name: c[2].to_string(), display: format!("type {}", &c[2]) });
        } else if let Some(c) = r.en.captures(line) {
            out.push(Symbol { line: ln, kind: "enum", name: c[2].to_string(), display: format!("enum {}", &c[2]) });
        } else if let Some(c) = r.arrow.captures(line) {
            out.push(Symbol { line: ln, kind: "const", name: c[2].to_string(), display: format!("const {}", &c[2]) });
        } else if let (Some(owner), Some(c)) = (stack.last().map(|s| s.owner.clone()), r.method.captures(line)) {
            let name = c[2].to_string();
            if !KW.contains(&name.as_str()) && (line.trim_end().ends_with(['{', ',', '(', ')']) || line.contains(") {") || line.contains("):")) {
                out.push(Symbol { line: ln, kind: "method", name: name.clone(), display: format!("method {owner}.{name}") });
            }
        }
    }
    out
}

fn py_symbols(text: &str) -> Vec<Symbol> {
    static R: OnceLock<(Regex, Regex)> = OnceLock::new();
    let (def, class) = R.get_or_init(|| (re(r"^(\s*)(?:async\s+)?def\s+([A-Za-z_]\w*)"), re(r"^(\s*)class\s+([A-Za-z_]\w*)")));
    let mut out = vec![];
    let mut stack: Vec<Scope> = vec![];
    for (i, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let ind = indent_of(line);
        pop_scopes(&mut stack, ind);
        let ln = (i + 1) as u32;
        if let Some(c) = class.captures(line) {
            let n = c[2].to_string();
            out.push(Symbol { line: ln, kind: "class", name: n.clone(), display: format!("class {n}") });
            stack.push(Scope { indent: ind, owner: n });
        } else if let Some(c) = def.captures(line) {
            let n = c[2].to_string();
            let display = match stack.last() {
                Some(o) => format!("def {}.{n}", o.owner),
                None => format!("def {n}"),
            };
            out.push(Symbol { line: ln, kind: "def", name: n, display });
        }
    }
    out
}

fn go_symbols(text: &str) -> Vec<Symbol> {
    static R: OnceLock<(Regex, Regex, Regex)> = OnceLock::new();
    let (method, func, ty) = R.get_or_init(|| {
        (
            re(r"^func\s+\(\s*\w*\s*\*?\s*([A-Za-z_]\w*)(?:\[[^\]]*\])?\s*\)\s*([A-Za-z_]\w*)"),
            re(r"^func\s+([A-Za-z_]\w*)"),
            re(r"^type\s+([A-Za-z_]\w*)(?:\[[^\]]*\])?\s+(struct|interface)?"),
        )
    });
    let mut out = vec![];
    for (i, line) in text.lines().enumerate() {
        let ln = (i + 1) as u32;
        if let Some(c) = method.captures(line) {
            out.push(Symbol { line: ln, kind: "func", name: c[2].to_string(), display: format!("func {}.{}", &c[1], &c[2]) });
        } else if let Some(c) = func.captures(line) {
            out.push(Symbol { line: ln, kind: "func", name: c[1].to_string(), display: format!("func {}", &c[1]) });
        } else if let Some(c) = ty.captures(line) {
            let k = c.get(2).map(|m| m.as_str()).unwrap_or("type");
            let kind: &'static str = match k { "struct" => "struct", "interface" => "interface", _ => "type" };
            out.push(Symbol { line: ln, kind, name: c[1].to_string(), display: format!("{k} {}", &c[1]) });
        }
    }
    out
}

pub fn extract_symbols(lang: &str, rel_path: &str, text: &str) -> Vec<Symbol> {
    match lang {
        "rust" => rust_symbols(rel_path, text),
        "typescript" | "javascript" => ts_symbols(text),
        "python" => py_symbols(text),
        "go" => go_symbols(text),
        _ => vec![],
    }
}

fn clip(s: String) -> String {
    if s.len() <= MAX_CHUNK_BYTES {
        return s;
    }
    let mut cut = MAX_CHUNK_BYTES;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s[..cut].to_string()
}

fn make_chunk(lines: &[&str], start: usize, end: usize, symbols: &[Symbol]) -> Chunk {
    // `start`/`end` are 1-based inclusive line numbers.
    let inside: Vec<&Symbol> = symbols.iter().filter(|s| s.line as usize >= start && s.line as usize <= end).collect();
    let title = inside
        .first()
        .map(|s| s.display.clone())
        .or_else(|| symbols.iter().rev().find(|s| (s.line as usize) < start).map(|s| s.display.clone()))
        .unwrap_or_default();
    let mut names: Vec<String> = inside.iter().map(|s| s.display.clone()).collect();
    if names.is_empty() && !title.is_empty() {
        names.push(title.clone());
    }
    Chunk { start_line: start as u32, end_line: end as u32, symbol: title, symbols: names.join(" | "), text: clip(lines[start - 1..end].join("\n")) }
}

/// Code chunks: windows of up to `CHUNK_MAX_LINES`, cut just before a symbol start when one falls in the back
/// half of the window (so a function is not split needlessly), otherwise with `CHUNK_OVERLAP` lines of overlap.
pub fn chunk_code(lang: &str, rel_path: &str, text: &str) -> Vec<Chunk> {
    let norm = text.replace("\r\n", "\n");
    let lines: Vec<&str> = norm.lines().collect();
    let n = lines.len();
    if n == 0 {
        return vec![];
    }
    let symbols = extract_symbols(lang, rel_path, &norm);
    let mut out = vec![];
    let mut start = 1usize;
    while start <= n {
        let hard_end = (start + CHUNK_MAX_LINES - 1).min(n);
        let (end, clean_cut) = if hard_end == n {
            (n, true)
        } else {
            let lo = start + CHUNK_MIN_LINES;
            match symbols.iter().rev().find(|s| (s.line as usize) > lo && (s.line as usize) <= hard_end) {
                Some(s) => (s.line as usize - 1, true),
                None => ((start + CHUNK_TARGET_LINES - 1).min(n), false),
            }
        };
        out.push(make_chunk(&lines, start, end, &symbols));
        if end >= n {
            break;
        }
        let next = if clean_cut { end + 1 } else { end + 1 - CHUNK_OVERLAP.min(end - start) };
        start = next.max(start + 1);
    }
    out
}

/// Prose chunks: one per heading section (levels 1-3), long sections windowed; the heading path is the title.
pub fn chunk_doc(text: &str) -> Vec<Chunk> {
    let norm = text.replace("\r\n", "\n");
    let lines: Vec<&str> = norm.lines().collect();
    let n = lines.len();
    if n == 0 {
        return vec![];
    }
    let mut in_fence = false;
    let mut headings: Vec<(usize, usize, String)> = vec![]; // (line index, level, text)
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let level = t.chars().take_while(|c| *c == '#').count();
        if (1..=3).contains(&level) && t[level..].starts_with(' ') {
            headings.push((i, level, t[level..].trim().trim_end_matches('#').trim().to_string()));
        }
    }
    let mut bounds: Vec<(usize, usize)> = vec![]; // [start, end) line indexes
    let mut cuts: Vec<usize> = headings.iter().map(|h| h.0).collect();
    if cuts.first() != Some(&0) {
        cuts.insert(0, 0);
    }
    for (k, s) in cuts.iter().enumerate() {
        let e = cuts.get(k + 1).copied().unwrap_or(n);
        if e > *s {
            bounds.push((*s, e));
        }
    }
    let mut stack: Vec<(usize, String)> = vec![];
    let mut out = vec![];
    for (s, e) in bounds {
        if let Some((_, lvl, title)) = headings.iter().find(|h| h.0 == s) {
            while stack.last().map(|(l, _)| *l >= *lvl).unwrap_or(false) {
                stack.pop();
            }
            stack.push((*lvl, title.clone()));
        }
        let path = stack.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join(" > ");
        let mut a = s;
        while a < e {
            let b = (a + DOC_SECTION_MAX_LINES).min(e);
            let body = lines[a..b].join("\n");
            if !body.trim().is_empty() {
                out.push(Chunk { start_line: (a + 1) as u32, end_line: b as u32, symbol: path.clone(), symbols: path.clone(), text: clip(body) });
            }
            if b >= e {
                break;
            }
            a = b - 6.min(b - a - 1);
        }
    }
    out
}

/// Headings joined for the path-only trigram row of a document (so `ARCHITECTURE` finds the file by name or title).
pub fn doc_title(text: &str) -> String {
    chunk_doc(text).iter().map(|c| c.symbol.clone()).filter(|s| !s.is_empty()).take(24).collect::<Vec<_>>().join(" | ")
}
