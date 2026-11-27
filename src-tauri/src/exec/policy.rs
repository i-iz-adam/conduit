//! Stack-aware allow-list for commands the *agent* may propose. This is the first filter, not a sandbox:
//! the real boundaries are (1) the approval card, which shows the exact argv before anything runs,
//! (2) the working directory being confined to the worktree, and (3) a scrubbed environment. An approved
//! `cargo test` still executes the repo's build scripts and tests with the user's privileges.

use super::stack::Layout;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{0}")]
pub struct PolicyError(pub String);

const MAX_ARGS: usize = 48;
const MAX_ARG_LEN: usize = 2048;

fn deny<T>(m: impl Into<String>) -> Result<T, PolicyError> {
    Err(PolicyError(m.into()))
}

/// An argument that points outside the worktree: absolute, drive-letter, UNC, or containing `..`.
/// Also checks the value part of `--flag=value`.
fn escapes_root(arg: &str) -> bool {
    let check = |s: &str| {
        let b = s.as_bytes();
        s.starts_with(['/', '\\'])
            || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || matches!(b[2], b'/' | b'\\')))
            || s.split(['/', '\\']).any(|c| c == "..")
            || s.starts_with('~')
    };
    if check(arg) {
        return true;
    }
    arg.split_once('=').map(|(_, v)| check(v)).unwrap_or(false)
}

fn allowed(list: &[&str]) -> String {
    list.join(", ")
}

const CARGO_SUB: [&str; 8] = ["check", "test", "build", "clippy", "fmt", "doc", "metadata", "tree"];
const CARGO_DENY_FLAGS: [&str; 3] = ["--config", "-Z", "--target-dir"]; // we set CARGO_TARGET_DIR ourselves
const PNPM_SIMPLE: [&str; 4] = ["typecheck", "build", "test", "lint"];
const GIT_SUB: [&str; 8] = ["status", "diff", "log", "show", "ls-files", "rev-parse", "grep", "branch"];
const GIT_DENY_FLAGS: [&str; 5] = ["--output", "-O", "--open-files-in-pager", "--ext-diff", "--exec-path"];

/// Validates an agent-proposed argv against the workspace's detected stack.
pub fn check_agent_argv(argv: &[String], layout: &Layout) -> Result<(), PolicyError> {
    let Some(program) = argv.first() else { return deny("argv is empty") };
    if argv.len() > MAX_ARGS {
        return deny(format!("too many arguments (max {MAX_ARGS})"));
    }
    for a in argv {
        if a.len() > MAX_ARG_LEN || a.contains(['\0', '\n', '\r']) {
            return deny("arguments must be single-line text under 2 KB");
        }
    }
    if program.contains(['/', '\\']) || program.contains('.') {
        return deny("give the bare program name (cargo, pnpm, node or git): no paths, no file extensions, no shells");
    }
    let args = &argv[1..];
    // Program and subcommand rules first (clearer errors), then the path-escape check on the arguments.
    check_program_rules(program, args, layout)?;
    if let Some(bad) = args.iter().find(|a| escapes_root(a)) {
        return deny(format!("argument `{bad}` points outside the worktree; use paths relative to the worktree root"));
    }
    Ok(())
}

fn check_program_rules(program: &str, args: &[String], layout: &Layout) -> Result<(), PolicyError> {
    match program.to_ascii_lowercase().as_str() {
        "cargo" => {
            if layout.rust_dir.is_none() {
                return deny("`cargo` is not enabled: no Cargo.toml found in this workspace");
            }
            let Some(sub) = args.first() else { return deny(format!("cargo needs a subcommand. Allowed: {}", allowed(&CARGO_SUB))) };
            if !CARGO_SUB.contains(&sub.as_str()) {
                return deny(format!("`cargo {sub}` is not allowed. Allowed: {}", allowed(&CARGO_SUB)));
            }
            if let Some(f) = args.iter().find(|a| CARGO_DENY_FLAGS.iter().any(|d| a.as_str() == *d || a.starts_with(&format!("{d}=")))) {
                return deny(format!("`{f}` is not allowed"));
            }
            Ok(())
        }
        "pnpm" => {
            let Some(node) = &layout.node else { return deny("`pnpm` is not enabled: no package.json found in this workspace") };
            let Some(sub) = args.first().map(String::as_str) else { return deny("pnpm needs a command") };
            match sub {
                s if PNPM_SIMPLE.contains(&s) => {
                    if !node.scripts.iter().any(|x| x == s) {
                        return deny(format!("package.json has no `{s}` script"));
                    }
                    Ok(())
                }
                "run" => match args.get(1) {
                    Some(script) if node.scripts.iter().any(|x| x == script) => Ok(()),
                    Some(script) => deny(format!("package.json has no `{script}` script (scripts: {})", allowed(&node.scripts.iter().map(String::as_str).collect::<Vec<_>>()))),
                    None => deny("`pnpm run` needs a script name"),
                },
                "install" if args[1..] == ["--frozen-lockfile".to_string()] => Ok(()),
                "install" => deny("only `pnpm install --frozen-lockfile` is allowed (it never changes the lockfile)"),
                other => deny(format!("`pnpm {other}` is not allowed. Allowed: {}, run <script>, install --frozen-lockfile", allowed(&PNPM_SIMPLE))),
            }
        }
        "node" => {
            if layout.node.is_none() {
                return deny("`node` is not enabled: no package.json found in this workspace");
            }
            match args {
                [v] if v == "--version" || v == "-v" => Ok(()),
                [flag, script, ..] if flag == "--test" => {
                    let _ = script;
                    Ok(())
                }
                [script, ..] if !script.starts_with('-') => Ok(()),
                _ => deny("`node` may only run a script file inside the worktree (or --version, --test); no -e/--eval/-p/--require"),
            }
        }
        "git" => {
            let Some(sub) = args.first() else { return deny(format!("git needs a subcommand. Read-only allowed: {}", allowed(&GIT_SUB))) };
            if sub.starts_with('-') {
                return deny("git global options (-C, -c, --git-dir, --work-tree) are not allowed");
            }
            if !GIT_SUB.contains(&sub.as_str()) {
                return deny(format!("`git {sub}` is not allowed here. Read-only allowed: {}. Use the git_commit tool to commit", allowed(&GIT_SUB)));
            }
            if let Some(f) = args.iter().find(|a| GIT_DENY_FLAGS.iter().any(|d| a.as_str() == *d || a.starts_with(&format!("{d}=")))) {
                return deny(format!("`{f}` is not allowed"));
            }
            if sub == "branch" && !args[1..].iter().all(|a| matches!(a.as_str(), "--show-current" | "--list" | "-l" | "-a" | "-r" | "-vv")) {
                return deny("`git branch` is read-only here: --show-current, --list, -a, -r, -vv");
            }
            Ok(())
        }
        other => deny(format!("`{other}` is not allowed. Allowed programs: cargo, pnpm, node, git")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::stack::NodeInfo;

    fn argv(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }
    fn full() -> Layout {
        Layout { rust_dir: Some("src-tauri".into()), node: Some(NodeInfo { scripts: vec!["typecheck".into(), "build".into(), "dev".into()], pnpm_lock: true, node_modules: true }) }
    }
    fn ok(s: &str, l: &Layout) {
        assert_eq!(check_agent_argv(&argv(s), l), Ok(()), "{s}");
    }
    fn no(s: &str, l: &Layout, why: &str) {
        let e = check_agent_argv(&argv(s), l).unwrap_err().0;
        assert!(e.contains(why), "`{s}` -> `{e}` should mention `{why}`");
    }

    #[test]
    fn allows_the_verification_toolbox() {
        let l = full();
        for c in ["cargo check", "cargo test -- --nocapture", "cargo test router::quota", "cargo clippy --all-targets", "cargo fmt --check", "pnpm typecheck", "pnpm build", "pnpm run dev", "pnpm install --frozen-lockfile",
                  "node --version", "node scripts/gen.mjs", "git status", "git diff --stat", "git log --oneline -5", "git branch --show-current", "git show HEAD~1", "cargo test --manifest-path=Cargo.toml"] {
            ok(c, &l);
        }
    }

    #[test]
    fn blocks_shells_paths_and_unknown_programs() {
        let l = full();
        no("powershell -c rm", &l, "not allowed");
        no("cmd /c dir", &l, "not allowed");
        no("bash -c ls", &l, "not allowed");
        no("rm -rf .", &l, "not allowed");
        no("curl http://x", &l, "not allowed");
        no("C:\\Windows\\System32\\cmd.exe /c dir", &l, "bare program name");
        no("./cargo test", &l, "bare program name");
        no("cargo.exe test", &l, "bare program name");
        assert!(check_agent_argv(&[], &l).is_err());
    }

    #[test]
    fn blocks_arguments_that_leave_the_worktree() {
        let l = full();
        for c in ["cargo test --manifest-path=../other/Cargo.toml", "cargo check --manifest-path ../x/Cargo.toml", "git diff /etc/passwd", "git show C:\\secret", "git log -- ..\\x", "node ../evil.js", "cargo build --manifest-path=/abs/Cargo.toml", "git diff ~/secrets"] {
            no(c, &l, "outside the worktree");
        }
        ok("git diff -- src/lib.rs", &l);
    }

    #[test]
    fn subcommand_and_flag_rules() {
        let l = full();
        no("cargo install ripgrep", &l, "`cargo install`");
        no("cargo publish", &l, "not allowed");
        no("cargo test --config build.rustflags=[]", &l, "--config");
        no("cargo test --target-dir=x", &l, "--target-dir");
        no("pnpm exec rm", &l, "`pnpm exec`");
        no("pnpm dlx evil", &l, "`pnpm dlx`");
        no("pnpm add left-pad", &l, "`pnpm add`");
        no("pnpm install", &l, "--frozen-lockfile");
        no("pnpm install left-pad", &l, "--frozen-lockfile");
        no("pnpm run nonexistent", &l, "no `nonexistent` script");
        no("pnpm lint", &l, "no `lint` script");
        no("node -e process.exit(1)", &l, "no -e");
        no("node --eval x", &l, "no -e");
        no("git checkout main", &l, "not allowed here");
        no("git push origin main", &l, "not allowed here");
        no("git -C .. status", &l, "global options");
        no("git diff --output=out.txt", &l, "--output");
        no("git grep -O vim foo", &l, "-O");
        no("git branch -D main", &l, "read-only");
        no("git branch newbranch", &l, "read-only");
    }

    #[test]
    fn programs_need_their_stack_to_be_present() {
        let rust_only = Layout { rust_dir: Some(".".into()), node: None };
        let node_only = Layout { rust_dir: None, node: Some(NodeInfo { scripts: vec!["build".into()], ..Default::default() }) };
        no("pnpm build", &rust_only, "no package.json");
        no("node x.js", &rust_only, "no package.json");
        no("cargo test", &node_only, "no Cargo.toml");
        ok("cargo test", &rust_only);
        ok("pnpm build", &node_only);
        ok("git status", &Layout::default());
    }

    #[test]
    fn rejects_oversized_or_multiline_arguments() {
        let l = full();
        assert!(check_agent_argv(&["git".into(), "log".into(), "a\nb".into()], &l).is_err());
        assert!(check_agent_argv(&["git".into(), "log".into(), "x".repeat(5000)], &l).is_err());
        let many: Vec<String> = std::iter::once("git".to_string()).chain((0..60).map(|i| format!("a{i}"))).collect();
        assert!(check_agent_argv(&many, &l).is_err());
    }
}
