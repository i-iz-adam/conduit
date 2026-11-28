//! Secret masking for anything that is stored in the index or handed to a model.
//!
//! Line structure is preserved (a masked PEM block keeps its line count) so reported line ranges stay valid.
//! This is a best-effort filter for well-known token shapes, not a guarantee: a secret with an unusual format
//! in an unusual place can pass. Files that are secret by name (`.env*`, keys, certificates) are never read
//! at all (see `rules::is_secret_name`).

use regex::{Captures, Regex};
use std::borrow::Cow;
use std::sync::OnceLock;

struct Patterns {
    pem: Regex,
    simple: Vec<(Regex, &'static str)>,
    bearer: Regex,
    quoted_assign: Regex,
    bare_assign: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| {
        let re = |s: &str| Regex::new(s).expect("static regex");
        Patterns {
            // Up to the END line, or to the end of the text for a truncated block.
            pem: re(r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|\z)"),
            simple: vec![
                (re(r"\bsk-(?:ant-|proj-|or-v1-)?[A-Za-z0-9_\-]{20,}"), "api-key"),
                (re(r"\bgh[pousr]_[A-Za-z0-9]{30,}"), "github-token"),
                (re(r"\bgithub_pat_[A-Za-z0-9_]{30,}"), "github-token"),
                (re(r"\bxox[abprs]-[A-Za-z0-9\-]{10,}"), "slack-token"),
                (re(r"\bAKIA[0-9A-Z]{16}\b"), "aws-key"),
                (re(r"\bAIza[0-9A-Za-z_\-]{35}\b"), "google-key"),
                (re(r"\bglpat-[A-Za-z0-9_\-]{20,}"), "gitlab-token"),
            ],
            bearer: re(r"(?i)\b(bearer|basic)(\s+)[A-Za-z0-9._~+/=\-]{20,}"),
            quoted_assign: re(
                r#"(?i)\b([A-Za-z0-9_.\-]*(?:api[_\-]?key|secret|token|passwd|password|pwd|private[_\-]?key|access[_\-]?key)[A-Za-z0-9_.\-]*)(["']?\s*[:=]\s*)(["'])([^"'\s]{8,})(["'])"#,
            ),
            bare_assign: re(
                r"(?i)\b([A-Za-z0-9_.\-]*(?:api[_\-]?key|secret|token|passwd|password|pwd|private[_\-]?key|access[_\-]?key)[A-Za-z0-9_.\-]*)(\s*[:=]\s*)([A-Za-z0-9+/_\-=.]{20,})",
            ),
        }
    })
}

fn marker(kind: &str) -> String {
    format!("[REDACTED:{kind}]")
}

/// A value that looks like a credential rather than an identifier: mixed letters and digits.
fn credential_shaped(v: &str) -> bool {
    v.chars().any(|c| c.is_ascii_digit()) && v.chars().any(|c| c.is_ascii_alphabetic())
}

pub fn redact(text: &str) -> Cow<'_, str> {
    let p = patterns();
    let mut out: Cow<'_, str> = Cow::Borrowed(text);
    let apply = |out: &mut Cow<'_, str>, f: &dyn Fn(&str) -> Option<String>| {
        if let Some(n) = f(out.as_ref()) {
            *out = Cow::Owned(n);
        }
    };
    apply(&mut out, &|s| {
        p.pem.is_match(s).then(|| {
            p.pem
                .replace_all(s, |c: &Captures| {
                    let nl = c[0].matches('\n').count();
                    format!("{}{}", marker("private-key"), "\n".repeat(nl))
                })
                .into_owned()
        })
    });
    for (re, kind) in &p.simple {
        apply(&mut out, &|s| re.is_match(s).then(|| re.replace_all(s, marker(kind).as_str()).into_owned()));
    }
    apply(&mut out, &|s| {
        p.bearer.is_match(s).then(|| p.bearer.replace_all(s, |c: &Captures| format!("{}{}{}", &c[1], &c[2], marker("token"))).into_owned())
    });
    apply(&mut out, &|s| {
        p.quoted_assign.is_match(s).then(|| {
            p.quoted_assign
                .replace_all(s, |c: &Captures| {
                    let v = &c[4];
                    if v.starts_with("[REDACTED") || !credential_shaped(v) && v.len() < 24 {
                        c[0].to_string() // identifiers like "hash_password_fn" stay
                    } else {
                        format!("{}{}{}{}{}", &c[1], &c[2], &c[3], marker("secret"), &c[5])
                    }
                })
                .into_owned()
        })
    });
    apply(&mut out, &|s| {
        p.bare_assign.is_match(s).then(|| {
            p.bare_assign
                .replace_all(s, |c: &Captures| {
                    if c[3].starts_with("[REDACTED") || !credential_shaped(&c[3]) {
                        c[0].to_string()
                    } else {
                        format!("{}{}{}", &c[1], &c[2], marker("secret"))
                    }
                })
                .into_owned()
        })
    });
    out
}

pub fn contains_secret(text: &str) -> bool {
    matches!(redact(text), Cow::Owned(_))
}
