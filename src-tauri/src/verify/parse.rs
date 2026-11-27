//! Turns tool output into structured diagnostics (file, line, message) the agent can act on.

use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub file: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub severity: Severity,
    pub code: Option<String>,
    pub message: String,
    pub source: String,
    /// Compiler-rendered snippet, errors only, capped.
    pub detail: Option<String>,
}

fn diag(source: &str, severity: Severity, file: Option<String>, line: Option<u32>, column: Option<u32>, code: Option<String>, message: String) -> Diagnostic {
    Diagnostic { file, line, column, severity, code, message, source: source.into(), detail: None }
}

/// `--message-format=json` lines. Non-JSON lines (test harness output) are ignored.
pub fn parse_cargo_json(stdout: &str) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = vec![];
    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["reason"] != "compiler-message" {
            continue;
        }
        let m = &v["message"];
        let severity = match m["level"].as_str() {
            Some("error") | Some("error: internal compiler error") => Severity::Error,
            Some("warning") => Severity::Warning,
            _ => continue,
        };
        let message = m["message"].as_str().unwrap_or("").to_string();
        let spans = m["spans"].as_array().cloned().unwrap_or_default();
        if spans.is_empty() && (message.starts_with("aborting due to") || message.contains("warning emitted") || message.contains("warnings emitted") || message.contains("generated") && message.contains("warning")) {
            continue; // summary noise
        }
        let span = spans.iter().find(|s| s["is_primary"] == true).or(spans.first());
        let code = m["code"]["code"].as_str().map(str::to_string);
        let mut d = diag(
            "rustc",
            severity,
            span.and_then(|s| s["file_name"].as_str()).map(str::to_string),
            span.and_then(|s| s["line_start"].as_u64()).map(|n| n as u32),
            span.and_then(|s| s["column_start"].as_u64()).map(|n| n as u32),
            code,
            message,
        );
        if severity == Severity::Error {
            d.detail = m["rendered"].as_str().map(|r| r.chars().take(1200).collect());
        }
        if !out.iter().any(|o| o.file == d.file && o.line == d.line && o.column == d.column && o.message == d.message) {
            out.push(d);
        }
    }
    out
}

fn parse_loc(s: &str) -> (Option<String>, Option<u32>, Option<u32>) {
    // file:line:col, where file may contain a Windows drive colon.
    let mut it = s.rsplitn(3, ':');
    let col = it.next().and_then(|c| c.trim().parse().ok());
    let line = it.next().and_then(|l| l.trim().parse().ok());
    let file = it.next().map(|f| f.trim().to_string());
    match (file, line, col) {
        (Some(f), Some(l), c) => (Some(f), Some(l), c),
        _ => (None, None, None),
    }
}

/// Failed tests from the plain `cargo test` output (stdout and stderr both searched).
pub fn parse_cargo_test(text: &str) -> Vec<Diagnostic> {
    let mut out = vec![];
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let Some(name) = lines[i].strip_prefix("---- ").and_then(|r| r.strip_suffix(" stdout ----")) else {
            i += 1;
            continue;
        };
        let mut j = i + 1;
        let mut block = vec![];
        while j < lines.len() && !lines[j].starts_with("---- ") && lines[j] != "failures:" {
            block.push(lines[j]);
            j += 1;
        }
        let mut loc = (None, None, None);
        let mut msg: Vec<String> = vec![];
        if let Some(p) = block.iter().position(|l| l.contains("panicked at ")) {
            let l = block[p];
            let after = &l[l.find("panicked at ").unwrap() + 12..];
            if let Some(rest) = after.strip_prefix('\'') {
                // old format: 'msg', file:line:col
                if let Some(idx) = rest.rfind("', ") {
                    msg.push(rest[..idx].to_string());
                    loc = parse_loc(&rest[idx + 3..]);
                }
            } else {
                loc = parse_loc(after.trim_end_matches(':'));
                for l in &block[p + 1..] {
                    if l.starts_with("note:") || (l.is_empty() && !msg.is_empty()) {
                        break;
                    }
                    msg.push(l.trim().to_string());
                    if msg.len() >= 4 {
                        break;
                    }
                }
            }
        }
        let msg = msg.into_iter().filter(|m| !m.is_empty()).collect::<Vec<_>>().join(" | ");
        out.push(diag("cargo test", Severity::Error, loc.0, loc.1, loc.2, None, format!("test `{name}` failed{}", if msg.is_empty() { String::new() } else { format!(": {msg}") })));
        i = j;
    }
    if out.is_empty() {
        for l in lines.iter().filter(|l| l.starts_with("test ") && l.ends_with("... FAILED")) {
            out.push(diag("cargo test", Severity::Error, None, None, None, None, l.trim_end_matches("... FAILED").trim().to_string() + " FAILED"));
        }
    }
    out
}

fn tsc_line(line: &str) -> Option<Diagnostic> {
    let (loc, rest) = if let Some(i) = line.find("): error TS") {
        let head = &line[..i];
        let paren = head.rfind('(')?;
        let nums: Vec<&str> = head[paren + 1..].split(',').collect();
        let (l, c) = (nums.first()?.trim().parse().ok()?, nums.get(1).and_then(|c| c.trim().parse().ok()));
        ((Some(head[..paren].to_string()), Some(l), c), &line[i + 3..])
    } else if let Some(i) = line.find(" - error TS") {
        (parse_loc(&line[..i]), &line[i + 3..])
    } else if line.starts_with("error TS") {
        ((None, None, None), line)
    } else {
        return None;
    };
    let rest = rest.strip_prefix("error ").unwrap_or(rest);
    let (code, message) = rest.split_once(':')?;
    Some(diag("tsc", Severity::Error, loc.0, loc.1, loc.2, Some(code.trim().to_string()), message.trim().to_string()))
}

pub fn parse_tsc(text: &str) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = vec![];
    for line in text.lines() {
        if let Some(d) = tsc_line(line) {
            out.push(d);
        } else if line.starts_with("  ") && !line.trim().is_empty() && !line.trim_start().chars().next().is_some_and(|c| c.is_ascii_digit()) {
            // continuation of a multi-line message (pretty-printed code frames start with a line number)
            if let Some(last) = out.last_mut() {
                if last.message.len() < 600 {
                    last.message.push(' ');
                    last.message.push_str(line.trim());
                }
            }
        }
    }
    out
}

/// Last `n` non-empty lines, for failures the parsers could not structure.
pub fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARGO: &str = r#"{"reason":"compiler-artifact","package_id":"x"}
{"reason":"compiler-message","message":{"rendered":"error[E0308]: mismatched types\n --> src/main.rs:4:18\n","$message_type":"diagnostic","children":[],"code":{"code":"E0308","explanation":null},"level":"error","message":"mismatched types","spans":[{"file_name":"src/main.rs","line_start":4,"column_start":18,"is_primary":false},{"file_name":"src/main.rs","line_start":4,"column_start":22,"is_primary":true}]}}
{"reason":"compiler-message","message":{"rendered":"warning: unused variable: `x`","code":{"code":"unused_variables"},"level":"warning","message":"unused variable: `x`","spans":[{"file_name":"src/lib.rs","line_start":9,"column_start":5,"is_primary":true}]}}
{"reason":"compiler-message","message":{"rendered":"error: aborting due to 1 previous error","code":null,"level":"error","message":"aborting due to 1 previous error","spans":[]}}
{"reason":"compiler-message","message":{"rendered":"note: x","level":"note","message":"x","spans":[]}}
{"reason":"compiler-message","message":{"rendered":"error[E0308]: mismatched types","code":{"code":"E0308"},"level":"error","message":"mismatched types","spans":[{"file_name":"src/main.rs","line_start":4,"column_start":22,"is_primary":true}]}}
not json at all
{"reason":"build-finished","success":false}
"#;

    #[test]
    fn cargo_json_yields_primary_span_errors_and_warnings_without_noise() {
        let d = parse_cargo_json(CARGO);
        assert_eq!(d.len(), 2, "{d:#?}");
        let e = &d[0];
        assert_eq!((e.file.as_deref(), e.line, e.column, e.severity), (Some("src/main.rs"), Some(4), Some(22), Severity::Error));
        assert_eq!((e.code.as_deref(), e.message.as_str()), (Some("E0308"), "mismatched types"));
        assert!(e.detail.as_deref().unwrap().contains("-->"));
        assert_eq!((d[1].severity, d[1].file.as_deref(), d[1].detail.clone()), (Severity::Warning, Some("src/lib.rs"), None));
    }

    #[test]
    fn cargo_test_panics_in_new_and_old_formats() {
        let new = "running 2 tests\ntest a ... ok\ntest quota::tests::cooldown ... FAILED\n\nfailures:\n\n---- quota::tests::cooldown stdout ----\n\nthread 'quota::tests::cooldown' panicked at src/router/quota.rs:212:9:\nassertion `left == right` failed\n  left: 1\n right: 2\nnote: run with `RUST_BACKTRACE=1` environment variable\n\nfailures:\n    quota::tests::cooldown\n\ntest result: FAILED. 1 passed; 1 failed\n";
        let d = parse_cargo_test(new);
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].file.as_deref(), d[0].line, d[0].column), (Some("src/router/quota.rs"), Some(212), Some(9)));
        assert!(d[0].message.contains("quota::tests::cooldown") && d[0].message.contains("left == right") && d[0].message.contains("left: 1"), "{}", d[0].message);
        let old = "---- t stdout ----\nthread 't' panicked at 'boom', src/lib.rs:7:5\nnote: run with\n\nfailures:\n";
        let d = parse_cargo_test(old);
        assert_eq!((d[0].file.as_deref(), d[0].line), (Some("src/lib.rs"), Some(7)));
        assert!(d[0].message.contains("boom"));
        // No panic block: fall back to the FAILED lines.
        let d = parse_cargo_test("test x::y ... FAILED\n");
        assert!(d[0].message.contains("x::y") && d[0].file.is_none());
        assert!(parse_cargo_test("test result: ok. 3 passed").is_empty());
    }

    #[test]
    fn tsc_both_formats_windows_paths_and_continuations() {
        let t = "src/a.ts(12,5): error TS2322: Type 'string' is not assignable to type 'number'.\n  The expected type comes from property 'n'.\nC:\\repo\\src\\b.tsx:3:9 - error TS2304: Cannot find name 'foo'.\n\n3   foo();\n    ~~~\nerror TS5083: Cannot read file 'tsconfig.json'.\n ELIFECYCLE  Command failed with exit code 2.\n";
        let d = parse_tsc(t);
        assert_eq!(d.len(), 3, "{d:#?}");
        assert_eq!((d[0].file.as_deref(), d[0].line, d[0].column, d[0].code.as_deref()), (Some("src/a.ts"), Some(12), Some(5), Some("TS2322")));
        assert!(d[0].message.contains("expected type comes from"));
        assert_eq!((d[1].file.as_deref(), d[1].line, d[1].column), (Some("C:\\repo\\src\\b.tsx"), Some(3), Some(9)));
        assert_eq!((d[2].file.clone(), d[2].code.as_deref()), (None, Some("TS5083")));
    }

    #[test]
    fn tail_lines_skips_blanks() {
        assert_eq!(tail_lines("a\n\nb\n\nc\n", 2), "b\nc");
        assert_eq!(tail_lines("", 5), "");
    }
}
