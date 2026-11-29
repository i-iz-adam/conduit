//! Parses the `patch` text GitHub returns per changed file (unified diff hunks, no `diff --git` header) into lines
//! with old/new line numbers, so the PR card can attach an inline comment to the right line.

use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PatchLine {
    /// `ctx` | `add` | `del`
    pub kind: &'static str,
    pub old_no: Option<u32>,
    /// Set for `ctx` and `add`: only those lines can carry an inline comment on the new side.
    pub new_no: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PatchHunk {
    pub header: String,
    pub lines: Vec<PatchLine>,
}

/// `@@ -12,7 +14,8 @@ fn x` -> (12, 14). Counts default to 1 and are not needed: we count lines ourselves.
fn starts(header: &str) -> Option<(u32, u32)> {
    let rest = header.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let new = rest.split(" @@").next()?;
    let num = |s: &str| s.split(',').next().and_then(|n| n.trim().parse::<u32>().ok());
    Some((num(old)?, num(new)?))
}

pub fn parse_patch(patch: &str) -> Vec<PatchHunk> {
    let mut out: Vec<PatchHunk> = vec![];
    let (mut old_no, mut new_no) = (0u32, 0u32);
    for raw in patch.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.starts_with("@@") {
            if let Some((o, n)) = starts(line) {
                (old_no, new_no) = (o, n);
                out.push(PatchHunk { header: line.to_string(), lines: vec![] });
                continue;
            }
        }
        let Some(h) = out.last_mut() else { continue };
        let mut chars = line.chars();
        match chars.next() {
            Some('+') => {
                h.lines.push(PatchLine { kind: "add", old_no: None, new_no: Some(new_no), text: chars.as_str().to_string() });
                new_no += 1;
            }
            Some('-') => {
                h.lines.push(PatchLine { kind: "del", old_no: Some(old_no), new_no: None, text: chars.as_str().to_string() });
                old_no += 1;
            }
            Some(' ') => {
                h.lines.push(PatchLine { kind: "ctx", old_no: Some(old_no), new_no: Some(new_no), text: chars.as_str().to_string() });
                old_no += 1;
                new_no += 1;
            }
            // "\ No newline at end of file", or the empty string after the final newline: not a diff line.
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_lines_on_both_sides() {
        let p = "@@ -10,4 +10,5 @@ fn main() {\n let a = 1;\n-let b = 2;\n+let b = 3;\n+let c = 4;\n let d = 5;\n@@ -40 +41,2 @@\n x\n+y\n\\ No newline at end of file";
        let h = parse_patch(p);
        assert_eq!(h.len(), 2);
        let l = &h[0].lines;
        assert_eq!((l[0].kind, l[0].old_no, l[0].new_no), ("ctx", Some(10), Some(10)));
        assert_eq!((l[1].kind, l[1].old_no, l[1].new_no), ("del", Some(11), None));
        assert_eq!((l[2].kind, l[2].old_no, l[2].new_no, l[2].text.as_str()), ("add", None, Some(11), "let b = 3;"));
        assert_eq!((l[3].new_no, l[4].kind, l[4].old_no, l[4].new_no), (Some(12), "ctx", Some(12), Some(13)));
        assert_eq!(h[1].lines.len(), 2, "the no-newline marker is not a line");
        assert_eq!(h[1].lines[1].new_no, Some(42));
    }

    #[test]
    fn tolerates_garbage_and_crlf() {
        assert!(parse_patch("").is_empty());
        assert!(parse_patch("not a patch\n+x").is_empty(), "lines before the first hunk are ignored");
        let h = parse_patch("@@ -1 +1 @@\r\n-a\r\n+b\r\n");
        assert_eq!((h[0].lines[0].text.as_str(), h[0].lines[1].text.as_str()), ("a", "b"));
        assert!(parse_patch("@@ bogus @@\n+x").is_empty());
    }
}
