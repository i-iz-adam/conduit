//! Slice 4 test suite: ignore matrix, stack fixtures, chunker/symbols per language, incremental indexing,
//! scoring, hostile queries, redaction, watcher coalescing, a real-watcher test, worktree isolation, the search
//! tools through the agent loop, and a performance sanity check over this repository.

use super::chunk::*;
use super::indexer::*;
use super::redact::*;
use super::rules::*;
use super::search::*;
use super::watch::*;
use super::*;
use crate::db::Database;
use crate::events::CollectSink;
use std::collections::BTreeSet;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

static N: AtomicUsize = AtomicUsize::new(0);

pub struct TempDir(pub PathBuf);
impl TempDir {
    pub fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("conduit-ix-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p.canonicalize().unwrap())
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn put(root: &Path, rel: &str, content: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

struct Env {
    dir: TempDir,
    db: Arc<Database>,
    ws: Workspace,
    sink: Arc<CollectSink>,
    svc: IndexService,
}

fn env_with(tag: &str, files: &[(&str, &str)]) -> Env {
    let dir = TempDir::new(tag);
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    for (p, c) in files {
        put(dir.path(), p, c);
    }
    let db = Arc::new(Database::open_in_memory().unwrap());
    let ws = db.add_workspace(&dir.path().to_string_lossy()).unwrap();
    let sink = Arc::new(CollectSink::default());
    let svc = IndexService::new(db.clone(), sink.clone());
    Env { dir, db, ws, sink, svc }
}

impl Env {
    fn target(&self) -> Target {
        Target::main(&self.ws).unwrap()
    }
    fn search(&self, q: &str) -> Vec<Hit> {
        self.svc.search(&self.target(), q, &SearchOptions { limit: 20, ..Default::default() }).unwrap().hits
    }
    fn paths(&self, q: &str) -> Vec<String> {
        self.search(q).into_iter().map(|h| h.path).collect()
    }
}

struct CountingFs(AtomicUsize);
impl IndexerFs for CountingFs {
    fn read(&self, p: &Path) -> std::io::Result<Vec<u8>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        std::fs::read(p)
    }
}

// ------------------------------------------------------------------ rules

#[test]
fn name_rules_matrix() {
    for n in [".env", ".env.local", ".envrc", "id_rsa", "server.pem", "tls.KEY", "bundle.p12", "client_secret_123.json", ".npmrc", "terraform.tfstate"] {
        assert_eq!(name_skip(n, false), Some(SkipReason::Secret), "{n}");
    }
    for n in ["Cargo.lock", "pnpm-lock.yaml", "package-lock.json", "go.sum", "yarn.lock"] {
        assert_eq!(name_skip(n, false), Some(SkipReason::Lockfile), "{n}");
    }
    for n in ["logo.png", "a.exe", "font.woff2", "x.SQLITE3", "doc.pdf"] {
        assert_eq!(name_skip(n, false), Some(SkipReason::BinaryExt), "{n}");
    }
    assert_eq!(name_skip("app.min.js", false), Some(SkipReason::Minified));
    assert_eq!(name_skip("api.pb.go", false), Some(SkipReason::Generated));
    for n in ["main.rs", "README.md", "environment.ts", ".gitignore", "envelope.rs", "keys.rs"] {
        assert_eq!(name_skip(n, false), None, "{n} must be indexable");
    }
    for d in ["node_modules", "target", ".git", "dist", "__pycache__", ".next", "build", "Target"] {
        assert!(name_skip(d, true).is_some(), "{d}");
    }
    assert_eq!(name_skip("src", true), None);
}

fn tree(root: &Path) -> BTreeSet<String> {
    let rules = Rules::new(root, &[], &[]);
    rules.walker().build().flatten().filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false)).filter_map(|e| rules.rel_of(e.path())).filter(|r| rules.skip_path(r, false).is_none()).collect()
}

fn gitignore_fixture() -> TempDir {
    let d = TempDir::new("ignore");
    std::fs::create_dir_all(d.path().join(".git")).unwrap();
    put(d.path(), ".gitignore", "*.log\n!keep.log\ndocs/gen/\n/only_root.txt\n");
    put(d.path(), "sub/.gitignore", "secret_notes.txt\n!/a.log\n");
    for f in ["a.log", "keep.log", "docs/gen/x.md", "docs/real.md", "sub/secret_notes.txt", "sub/ok.txt", "sub/a.log", "only_root.txt", "sub/only_root.txt", "node_modules/x/index.js", "target/debug/a.rs", ".env", "src/main.rs", "src/deep/dir/keep.log", "yarn.lock"] {
        put(d.path(), f, "x\n");
    }
    d
}

#[test]
fn gitignore_nested_negation_and_builtins_match_the_walker() {
    let d = gitignore_fixture();
    let got = tree(d.path());
    let want: BTreeSet<String> = ["keep.log", "docs/real.md", "sub/ok.txt", "sub/a.log", "sub/only_root.txt", "src/main.rs", "src/deep/dir/keep.log", ".gitignore", "sub/.gitignore"].iter().map(|s| s.to_string()).collect();
    assert_eq!(got, want);
}

#[test]
fn single_path_checks_agree_with_the_walker() {
    // The watcher uses GitignoreStack for single paths; it must give the walker's answer for every file.
    let d = gitignore_fixture();
    let rules = Rules::new(d.path(), &[], &[]);
    let visited = tree(d.path());
    for f in ["a.log", "keep.log", "docs/gen/x.md", "docs/real.md", "sub/secret_notes.txt", "sub/ok.txt", "sub/a.log", "only_root.txt", "sub/only_root.txt", "node_modules/x/index.js", "target/debug/a.rs", ".env", "src/main.rs", "src/deep/dir/keep.log", "yarn.lock"] {
        let allowed = rules.check(&d.path().join(f), false).is_none();
        assert_eq!(allowed, visited.contains(f), "disagreement on {f}");
    }
}

#[test]
fn user_excludes_and_builtin_overrides() {
    let d = TempDir::new("userrules");
    for f in ["build/out.rs", "legacy/a.rs", "src/a.rs", "src/a.snap", "node_modules/p/i.js"] {
        put(d.path(), f, "x\n");
    }
    let rules = Rules::new(d.path(), &["*.snap".into(), "legacy/".into()], &["build/".into(), "node_modules/".into()]);
    let got: BTreeSet<String> = rules.walker().build().flatten().filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false)).filter_map(|e| rules.rel_of(e.path())).filter(|r| rules.skip_path(r, false).is_none()).collect();
    // build/ is re-included; node_modules matches the include pattern too, but is never a secret/.git, so it returns as well.
    assert!(got.contains("build/out.rs") && got.contains("src/a.rs"));
    assert!(!got.contains("legacy/a.rs") && !got.contains("src/a.snap"));
    // .git and secrets can never be re-included.
    let r2 = Rules::new(d.path(), &[], &[".git/".into(), ".env".into()]);
    assert_eq!(r2.skip_path(".git/config", false), Some(SkipReason::GitInternals));
    assert_eq!(r2.skip_path(".env", false), Some(SkipReason::Secret));
}

#[test]
fn rel_of_handles_verbatim_prefix_and_case() {
    let d = TempDir::new("rel");
    let rules = Rules::new(d.path(), &[], &[]);
    assert_eq!(rules.rel_of(&d.path().join("a").join("b.rs")).as_deref(), Some("a/b.rs"));
    assert_eq!(rules.rel_of(Path::new("/definitely/elsewhere/x.rs")), None);
    assert_eq!(normalize_rel(".\\src\\lib.rs"), "src/lib.rs");
}

#[cfg(unix)]
#[test]
fn symlinks_are_never_followed_out_of_the_workspace() {
    let outside = TempDir::new("outside");
    put(outside.path(), "secret.txt", "top secret outside\n");
    let e = env_with("symlink", &[("a.rs", "fn inside() {}\n")]);
    std::os::unix::fs::symlink(outside.path(), e.dir.path().join("linked_dir")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), e.dir.path().join("linked_file.txt")).unwrap();
    e.svc.scan_blocking(&e.target(), ScanMode::Sync);
    assert_eq!(e.paths("top secret"), Vec::<String>::new());
    assert_eq!(e.paths("inside"), vec!["a.rs"]);
}

#[test]
fn content_rules() {
    assert!(looks_binary(b"MZ\0\0abc"));
    assert!(!looks_binary("héllo".as_bytes()));
    assert!(looks_generated("// Code generated by protoc. DO NOT EDIT.\npackage x"));
    assert!(looks_generated("/* @generated */\nfoo"));
    assert!(!looks_generated("fn main() {}\n// generated docs live elsewhere"));
    assert!(looks_minified(&format!("var a={};", "x,".repeat(2000))));
    assert!(!looks_minified("line one\nline two\n"));
    assert_eq!(decode_text(b"\xEF\xBB\xBFhello").as_deref(), Some("hello"));
    let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain("fn wide() {}".encode_utf16().flat_map(|u| u.to_le_bytes())).collect();
    assert_eq!(decode_text(&utf16).as_deref(), Some("fn wide() {}"));
    assert_eq!(decode_text(b"abc\0def"), None);
}

// ------------------------------------------------------------------ stack detection

fn stack_of(root: &Path) -> crate::exec::stack::StackInfo {
    let rules = Rules::new(root, &[], &[]);
    crate::exec::stack::detect_stack(root, &|rel| rules.prune_dir(rel))
}

#[test]
fn detects_a_tauri_app_layout_like_conduits_own() {
    let d = TempDir::new("stack-tauri");
    put(d.path(), "package.json", r#"{"name":"conduit","packageManager":"pnpm@10.0.0","scripts":{"dev":"vite","build":"tsc && vite build","typecheck":"tsc --noEmit"},
        "dependencies":{"react":"^19","@tauri-apps/api":"^2"},"devDependencies":{"vite":"^7","tailwindcss":"^4","typescript":"^5"}}"#);
    put(d.path(), "pnpm-lock.yaml", "lockfileVersion: 9\n");
    put(d.path(), "tsconfig.json", "{}");
    put(d.path(), "src-tauri/Cargo.toml", "[package]\nname=\"conduit\"\nversion=\"0.1.0\"\n[dependencies]\ntauri={version=\"2\"}\ntokio={version=\"1\"}\nrusqlite={version=\"0.32\"}\n[build-dependencies]\ntauri-build={version=\"2\"}\n");
    put(d.path(), "src-tauri/tauri.conf.json", "{}");
    put(d.path(), "node_modules/left-pad/package.json", r#"{"name":"left-pad"}"#);
    put(d.path(), "src-tauri/target/debug/build/x/Cargo.toml", "[package]\nname=\"phantom\"\n");
    let s = stack_of(d.path());
    assert_eq!(s.stacks, ["rust", "node", "typescript"]);
    for t in ["tauri", "react", "vite", "tailwind", "tokio", "sqlite"] {
        assert!(s.tags.iter().any(|x| x == t), "missing tag {t}: {:?}", s.tags);
    }
    assert!(!s.monorepo, "a Tauri app (root package.json + src-tauri) is not a monorepo");
    assert_eq!(s.projects.len(), 2, "node_modules and target are pruned: {:?}", s.projects);
    let node = s.projects.iter().find(|p| p.kind == "node").unwrap();
    assert_eq!((node.dir.as_str(), node.manager.as_deref(), node.typescript, node.name.as_deref()), (".", Some("pnpm"), true, Some("conduit")));
    assert!(node.scripts.contains(&"typecheck".to_string()));
    let rust = s.projects.iter().find(|p| p.kind == "rust").unwrap();
    assert_eq!((rust.dir.as_str(), rust.name.as_deref()), ("src-tauri", Some("conduit")));
    // The shallow Layout the policy/verify code uses agrees.
    let l = crate::exec::stack::detect_layout(d.path());
    assert_eq!(l.rust_dir.as_deref(), Some("src-tauri"));
}

#[test]
fn detects_monorepos_python_and_go() {
    let d = TempDir::new("stack-mono");
    put(d.path(), "Cargo.toml", "[workspace]\nmembers=[\"crates/a\",\"crates/b\"]\n");
    put(d.path(), "crates/a/Cargo.toml", "[package]\nname=\"a\"\n");
    put(d.path(), "crates/b/Cargo.toml", "[package]\nname=\"b\"\n");
    put(d.path(), "web/package.json", r#"{"name":"web","dependencies":{"vue":"3"}}"#);
    put(d.path(), "web/package-lock.json", "{}");
    put(d.path(), "tools/py/pyproject.toml", "[tool.poetry]\nname=\"pytool\"\n");
    put(d.path(), "svc/go.mod", "module example.com/svc\n\ngo 1.22\n");
    let s = stack_of(d.path());
    assert!(s.monorepo);
    assert_eq!(s.stacks, ["rust", "node", "python", "go"]);
    let find = |k: &str| s.projects.iter().find(|p| p.kind == k && p.dir != ".").unwrap().clone();
    assert_eq!(find("python").manager.as_deref(), Some("poetry"));
    assert_eq!(find("go").name.as_deref(), Some("example.com/svc"));
    assert_eq!(s.projects.iter().find(|p| p.dir == "web").unwrap().manager.as_deref(), Some("npm"));
    assert_eq!(s.projects.iter().find(|p| p.dir == ".").unwrap().members, ["crates/a", "crates/b"]);
}

#[test]
fn stack_json_round_trips_and_reads_the_old_array_format() {
    use crate::exec::stack::{is_manifest_name, StackInfo};
    let d = TempDir::new("stack-json");
    put(d.path(), "go.mod", "module m\n");
    let s = stack_of(d.path());
    assert_eq!(StackInfo::from_json(&s.to_json()), s);
    assert_eq!(StackInfo::from_json(r#"["rust","ts"]"#).stacks, ["rust", "ts"]);
    assert_eq!(StackInfo::from_json("garbage"), StackInfo::default());
    for n in ["Cargo.toml", "package.json", "pnpm-lock.yaml", "tsconfig.app.json", "requirements-dev.txt", "go.mod", "Pipfile"] {
        assert!(is_manifest_name(n), "{n}");
    }
    assert!(!is_manifest_name("main.rs"));
}

#[test]
fn indexing_stores_the_stack_and_refreshes_it_when_a_manifest_changes() {
    let e = env_with("stack-refresh", &[("Cargo.toml", "[package]\nname=\"x\"\n"), ("src/main.rs", "fn main() {}\n")]);
    e.svc.scan_blocking(&e.target(), ScanMode::Sync);
    let json = e.db.workspace_stack_json(&e.ws.id).unwrap();
    assert!(json.contains("\"rust\""), "{json}");
    assert!(e.db.get_workspace(&e.ws.id).unwrap().unwrap().stack.contains(&"rust".to_string()));
    // Adding package.json + a scan (what the watcher triggers on a manifest change) updates it.
    put(e.dir.path(), "package.json", r#"{"name":"x","dependencies":{"react":"19"}}"#);
    e.svc.scan_blocking(&e.target(), ScanMode::Sync);
    let st = e.svc.status(&e.target());
    assert!(st.stack.stacks.contains(&"node".to_string()) && st.stack.tags.contains(&"react".to_string()));
    assert!(!e.sink.named("index:stack").is_empty());
}

// ------------------------------------------------------------------ symbols and chunking

fn displays(lang: &str, path: &str, src: &str) -> Vec<String> {
    extract_symbols(lang, path, src).into_iter().map(|s| s.display).collect()
}

#[test]
fn rust_symbols() {
    let src = "use x;\n\n/// docs\npub struct Quota {\n    used: u32,\n}\n\nimpl Quota {\n    pub fn pick(&self) -> u32 {\n        // fn not_a_symbol()\n        1\n    }\n    pub(crate) async fn reset(&mut self) {}\n}\n\nimpl Default for Quota {\n    fn default() -> Self { Quota { used: 0 } }\n}\n\npub const MAX_USED: u32 = 3;\npub trait Pick {\n    fn pick_one(&self);\n}\nfn free_fn() {}\nmod inner {\n    pub fn nested() {}\n}\nmod declared;\n";
    let d = displays("rust", "src-tauri/src/router/quota.rs", src);
    for want in ["struct quota::Quota", "impl quota::Quota", "fn quota::Quota::pick", "fn quota::Quota::reset", "impl Default for Quota", "fn quota::Quota::default", "const quota::MAX_USED", "trait quota::Pick", "fn quota::Pick::pick_one", "fn quota::free_fn", "mod quota::inner", "fn quota::inner::nested"] {
        assert!(d.iter().any(|x| x == want), "missing `{want}` in {d:#?}");
    }
    assert!(!d.iter().any(|x| x.contains("not_a_symbol")) && !d.iter().any(|x| x.contains("declared")), "{d:#?}");
    assert_eq!(rust_module("a/b/mod.rs"), "b");
    assert_eq!(rust_module("src/lib.rs"), "crate");
}

#[test]
fn typescript_symbols() {
    let src = "import x from 'y';\nexport interface Props { a: number }\nexport type Mode = 'a' | 'b';\nexport enum Kind { A, B }\nexport class Router extends Base {\n  private cache = 1;\n  async pick(model: string): Promise<void> {\n    if (model) {\n      return;\n    }\n  }\n  static create() {\n    return new Router();\n  }\n}\nexport function pickModel(a: number) {}\nexport const useThing = (x: number) => x + 1;\nexport const Card = React.memo(function Card() {});\nconst plain = 5;\n";
    let d = displays("typescript", "src/router.ts", src);
    for want in ["interface Props", "type Mode", "enum Kind", "class Router", "method Router.pick", "method Router.create", "function pickModel", "const useThing", "const Card"] {
        assert!(d.iter().any(|x| x == want), "missing `{want}` in {d:#?}");
    }
    assert!(!d.iter().any(|x| x.contains("plain") || x.contains(".if")), "{d:#?}");
}

#[test]
fn python_and_go_symbols() {
    let py = "import os\n\nclass Router(Base):\n    def pick(self, m):\n        def inner():\n            pass\n        return m\n\n    async def reset(self):\n        pass\n\ndef top():\n    pass\n";
    let d = displays("python", "r.py", py);
    for want in ["class Router", "def Router.pick", "def Router.reset", "def top"] {
        assert!(d.iter().any(|x| x == want), "missing `{want}` in {d:#?}");
    }
    let go = "package x\n\ntype Router struct {\n\tn int\n}\n\ntype Picker interface {\n\tPick()\n}\n\nfunc (r *Router) Pick() int { return 1 }\nfunc pick(a int) int { return a }\ntype Alias = int\n";
    let d = displays("go", "r.go", go);
    for want in ["struct Router", "interface Picker", "func Router.Pick", "func pick", "type Alias"] {
        assert!(d.iter().any(|x| x == want), "missing `{want}` in {d:#?}");
    }
}

fn long_rust(n_fns: usize) -> String {
    (0..n_fns).map(|i| format!("pub fn f{i}() -> u32 {{\n    let a = {i};\n    let b = a + 1;\n    // padding line\n    b\n}}\n\n")).collect()
}

#[test]
fn chunks_cover_every_line_in_order_and_respect_limits() {
    let src = long_rust(60); // 420 lines
    let total = src.lines().count() as u32;
    let chunks = chunk_code("rust", "src/a.rs", &src);
    assert!(chunks.len() > 3);
    assert_eq!(chunks[0].start_line, 1);
    assert_eq!(chunks.last().unwrap().end_line, total);
    for w in chunks.windows(2) {
        assert!(w[1].start_line <= w[0].end_line + 1, "gap between {:?} and {:?}", (w[0].start_line, w[0].end_line), (w[1].start_line, w[1].end_line));
        assert!(w[1].start_line > w[0].start_line);
    }
    for c in &chunks {
        assert!((c.end_line - c.start_line + 1) as usize <= CHUNK_MAX_LINES, "{c:?}");
        assert!(!c.symbol.is_empty(), "every chunk of a symbol-rich file has a title");
    }
    // Cuts prefer symbol boundaries: every chunk after the first starts on a fn line.
    for c in &chunks[1..] {
        assert!(c.text.starts_with("pub fn"), "chunk at {} starts mid-function: {:?}", c.start_line, &c.text[..30.min(c.text.len())]);
    }
}

#[test]
fn chunks_overlap_when_there_is_no_symbol_to_cut_at() {
    let src: String = (1..=200).map(|i| format!("line {i}\n")).collect();
    let chunks = chunk_code("text", "notes.cfg", &src);
    assert!(chunks.len() >= 3);
    for w in chunks.windows(2) {
        assert!(w[1].start_line <= w[0].end_line, "plain text chunks overlap");
    }
    assert_eq!(chunks.last().unwrap().end_line, 200);
}

#[test]
fn crlf_and_empty_files() {
    let lf = chunk_code("rust", "a.rs", "fn a() {}\nfn b() {}\n");
    let crlf = chunk_code("rust", "a.rs", "fn a() {}\r\nfn b() {}\r\n");
    assert_eq!(lf, crlf);
    assert!(chunk_code("rust", "a.rs", "").is_empty());
    assert!(chunk_doc("").is_empty());
    let giant = format!("let x = \"{}\";\n", "a".repeat(50_000));
    assert!(chunk_code("rust", "g.rs", &giant)[0].text.len() <= MAX_CHUNK_BYTES);
}

#[test]
fn doc_chunks_follow_headings() {
    let md = "# Slice 3 notes\nintro\n\n## What exists now\nworktrees\n\n```sh\n# not a heading\n```\n\n## Known limits\nlimit one\n\n### Deep\nx\n";
    let c = chunk_doc(md);
    let titles: Vec<&str> = c.iter().map(|c| c.symbol.as_str()).collect();
    assert_eq!(titles, ["Slice 3 notes", "Slice 3 notes > What exists now", "Slice 3 notes > Known limits", "Slice 3 notes > Known limits > Deep"]);
    assert!(c[1].text.contains("# not a heading"), "fenced lines stay in their section");
    assert!(doc_title(md).contains("Known limits"));
}

// ------------------------------------------------------------------ redaction

#[test]
fn redacts_known_token_shapes_and_keeps_code() {
    let cases = [
        ("let k = \"sk-proj-abcdefghijklmnopqrstuvwxyz0123456789\";", "sk-proj-abc"),
        ("GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789", "ghp_abc"),
        ("x = 'xoxb-1234567890-abcdefghij'", "xoxb-1234"),
        ("aws AKIAIOSFODNN7EXAMPLE end", "AKIAIOSFODNN7EXAMPLE"),
        ("Authorization: Bearer abcdefghijklmnopqrstuvwxyz.0123456789", "abcdefghijklmnopqrstuvwxyz"),
        ("api_key: \"Zx81kd02LmQp93aa\"", "Zx81kd02LmQp93aa"),
        ("DB_PASSWORD=hunter2hunter2hunter2hunter2", "hunter2hunter2"),
    ];
    for (input, secret) in cases {
        let out = redact(input);
        assert!(!out.contains(secret), "{input} -> {out}");
        assert!(out.contains("[REDACTED"), "{out}");
    }
    for ok in ["let password = hash_password(&args);", "const TOKEN_LIMIT: usize = 4096;", "fn parse_token(t: &str) {}", "let sky = 1; // sk-short", "token = next_token()"] {
        assert_eq!(redact(ok), ok, "false positive on {ok}");
    }
}

#[test]
fn pem_blocks_are_masked_with_line_count_preserved() {
    let pem = "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\nabcdef\n-----END RSA PRIVATE KEY-----\nafter\n";
    let out = redact(pem).into_owned();
    assert!(!out.contains("MIIEow") && out.contains("before") && out.contains("after"));
    assert_eq!(out.lines().count(), pem.lines().count(), "line numbers must stay valid");
    let truncated = redact("x\n-----BEGIN PRIVATE KEY-----\nMIIabc\ndef");
    assert!(!truncated.contains("MIIabc"));
    assert_eq!(redact(&out).as_ref(), out, "idempotent");
    assert!(contains_secret(pem) && !contains_secret("plain text"));
}

// ------------------------------------------------------------------ scoring and queries

#[test]
fn scoring_function_is_pure_and_monotonic() {
    assert!((recency_decay(0.0) - 1.0).abs() < 1e-9);
    assert!(recency_decay(30.0) > recency_decay(365.0));
    assert!(recency_decay(100_000.0) >= RECENCY_FLOOR - 1e-9 && recency_decay(100_000.0) < RECENCY_FLOOR + 1e-3);
    assert_eq!(recency_decay(-5.0), recency_decay(0.0), "future mtimes do not boost");
    assert!((recency_decay(RECENCY_HALF_LIFE_DAYS) - (RECENCY_FLOOR + (1.0 - RECENCY_FLOOR) / 2.0)).abs() < 1e-9);
    assert_eq!(entity_boost(0), 1.0);
    assert!(entity_boost(2) > entity_boost(1));
    assert_eq!(entity_boost(3), entity_boost(30), "capped");
    let base = ScoreInput { bm25_norm: 0.8, age_days: 10.0, entity_overlap: 1, pinned: false };
    let pinned = ScoreInput { pinned: true, ..ScoreInput { bm25_norm: 0.8, age_days: 10.0, entity_overlap: 1, pinned: true } };
    assert!((final_score(&pinned) / final_score(&base) - PINNED_MULTIPLIER).abs() < 1e-9);
    assert!((final_score(&base) - 0.8 * recency_decay(10.0) * entity_boost(1)).abs() < 1e-12);
    let words: Vec<String> = ["quota", "pick", "x"].iter().map(|s| s.to_string()).collect();
    assert_eq!(entity_overlap(&words, "fn quota::pick", "src/router.rs"), 2);
    assert_eq!(entity_overlap(&["pick".to_string()], "", "src/pickModel.ts"), 1, "camelCase split");
}

#[test]
fn query_parsing_never_produces_fts_syntax() {
    let hostile = [
        "foo\" OR \"bar", "NEAR(a b)", "col:value", "*", "AND", "\"unbalanced", "a:b:c", "(((", "path : \"x\"", "'; DROP TABLE x;--", "\u{0}\u{1}\u{7}abc", "^start", "foo*bar", "a b c d e f g h i j k l m n o p", &"z".repeat(10_000), "",
        "    ", "日本語 テスト", "{x} - y", "NOT NOT NOT",
    ];
    let e = env_with("hostile", &[("src/a.rs", "fn alpha() { let value = 1; }\n"), ("README.md", "running tests quickly\n")]);
    e.svc.scan_blocking(&e.target(), ScanMode::Sync);
    for q in hostile {
        let p = parse_query(q);
        for expr in [code_match_expr(&p, " AND "), code_match_expr(&p, " OR "), prose_match_expr(&p)].into_iter().flatten() {
            // Every term is a quoted phrase: after removing quoted phrases, only operators and `*` may remain.
            let mut rest = expr.clone();
            while let Some(a) = rest.find('"') {
                let mut i = a + 1;
                loop {
                    let b = rest[i..].find('"').map(|x| x + i).expect("balanced quotes");
                    if rest[b + 1..].starts_with('"') { i = b + 2; } else { rest.replace_range(a..=b, ""); break; }
                }
            }
            for tok in rest.split_whitespace() {
                assert!(matches!(tok, "AND" | "OR" | "*"), "unquoted token {tok:?} in {expr}");
            }
        }
        // And SQLite accepts every one of them.
        e.svc.search(&e.target(), q, &SearchOptions { limit: 5, ..Default::default() }).unwrap_or_else(|err| panic!("{q:?}: {err}"));
    }
    assert!(parse_query("ab").dropped.contains(&"ab".to_string()));
    let only_short = e.svc.search(&e.target(), "a", &SearchOptions { limit: 5, ..Default::default() }).unwrap();
    assert!(only_short.note.is_some(), "one-letter queries explain themselves");
    assert!(e.svc.search(&e.target(), "ab", &SearchOptions { limit: 5, ..Default::default() }).unwrap().note.unwrap().contains("shorter than 3"));
    assert!(parse_query(&"w ".repeat(500)).words.len() <= MAX_TERMS * 2);
}

#[test]
fn snippets_are_plain_segments_with_hits_marked() {
    let text = "alpha\nlet quota_pick = 1;\n<script>alert(1)</script>\nomega";
    let s = build_snippet(text, 10, &["quota".into(), "pick".into()], 1);
    assert_eq!(s.iter().map(|l| l.no).collect::<Vec<_>>(), [10, 11, 12]);
    let hit = s.iter().find(|l| l.hit).unwrap();
    assert_eq!(hit.no, 11);
    assert_eq!(hit.segments.iter().filter(|g| g.hit).map(|g| g.text.as_str()).collect::<Vec<_>>(), ["quota", "pick"]);
    assert!(s[2].segments[0].text.contains("<script>"), "markup is data, never interpreted");
    assert!(build_snippet("", 1, &[], 1).is_empty());
    let uni = build_snippet("héllo wörld pick", 1, &["PICK".into()], 0);
    assert_eq!(uni[0].segments.last().unwrap().text, "pick");
}

// ------------------------------------------------------------------ indexing and search

fn rust_fixture() -> Vec<(&'static str, &'static str)> {
    vec![
        ("src-tauri/src/router/quota.rs", "pub struct Quota {\n    used: u32,\n}\n\nimpl Quota {\n    pub fn pick(&self) -> u32 {\n        self.used\n    }\n}\n"),
        ("src-tauri/src/router/mod.rs", "pub mod quota;\n\npub fn route_request(q: &str) -> String {\n    q.to_string()\n}\n"),
        ("src/App.tsx", "export function App() {\n  return null;\n}\nexport const useQuota = () => 1;\n"),
        ("README.md", "# Conduit\n\nA workstation that is running quickly.\n\n## Memory\nSQLite FTS5 only.\n"),
        ("docs/ARCHITECTURE.md", "# Architecture\nthe router picks a model\n"),
        ("tool.py", "class Tool:\n    def run(self):\n        pass\n"),
        ("main.go", "package main\nfunc main() {}\n"),
    ]
}

#[test]
fn first_scan_indexes_code_and_docs_with_symbols_and_languages() {
    let e = env_with("scan", &rust_fixture());
    let stats = e.svc.scan_blocking(&e.target(), ScanMode::Sync);
    assert_eq!(stats.files_indexed, 7, "{stats:?}");
    let st = e.svc.status(&e.target());
    assert_eq!(st.totals.files, 7);
    let langs: BTreeSet<String> = st.totals.languages.iter().map(|l| l.language.clone()).collect();
    assert!(["rust", "typescript", "markdown", "python", "go"].iter().all(|l| langs.contains(*l)), "{langs:?}");
    // Symbols and path substrings through the trigram index.
    let h = e.search("pick");
    assert_eq!(h[0].path, "src-tauri/src/router/quota.rs");
    assert_eq!(h[0].symbol, "struct quota::Quota", "chunk titled by its first symbol");
    assert!(h[0].snippet.iter().any(|l| l.hit));
    assert!(e.paths("router/mod").contains(&"src-tauri/src/router/mod.rs".to_string()), "path substring");
    assert!(e.paths("route_request")[0].ends_with("router/mod.rs"), "identifier with underscore");
    assert!(e.paths("ARCHITECTURE").contains(&"docs/ARCHITECTURE.md".to_string()), "doc found by file name via the path row");
    // Prose through porter: "run" stems to match "running".
    let docs = e.search("run");
    assert!(docs.iter().any(|h| h.path == "README.md" && h.kind == "doc"), "{docs:?}");
    // Filters.
    let ts = e.svc.search(&e.target(), "quota", &SearchOptions { limit: 10, language: Some("typescript".into()), path_prefix: None }).unwrap();
    assert!(ts.hits.iter().all(|h| h.language == "typescript") && !ts.hits.is_empty());
    let pre = e.svc.search(&e.target(), "quota", &SearchOptions { limit: 10, language: None, path_prefix: Some("src-tauri\\src".into()) }).unwrap();
    assert!(pre.hits.iter().all(|h| h.path.starts_with("src-tauri/src")) && !pre.hits.is_empty());
}

#[test]
fn incremental_scan_skips_unchanged_reindexes_edits_and_removes_deletes() {
    let counting = Arc::new(CountingFs(AtomicUsize::new(0)));
    let mut e = env_with("incr", &rust_fixture());
    e.svc = IndexService::new(e.db.clone(), e.sink.clone()).with_fs(counting.clone());
    let t = e.target();
    e.svc.scan_blocking(&t, ScanMode::Sync);
    let first_reads = counting.0.swap(0, Ordering::Relaxed);
    assert_eq!(first_reads, 7);
    let s2 = e.svc.scan_blocking(&t, ScanMode::Sync);
    assert_eq!((s2.files_unchanged, s2.files_indexed, counting.0.load(Ordering::Relaxed)), (7, 0, 0), "unchanged files are not even read");
    // Edit one file (different size so the stat fast path cannot mask it).
    put(e.dir.path(), "tool.py", "class Tool:\n    def run(self):\n        return 'edited_marker'\n");
    let s3 = e.svc.scan_blocking(&t, ScanMode::Sync);
    assert_eq!((s3.files_indexed, s3.files_unchanged), (1, 6));
    assert_eq!(counting.0.load(Ordering::Relaxed), 1);
    assert_eq!(e.paths("edited_marker"), ["tool.py"]);
    // Touch without changing content: mtime refreshed, hash equal, not re-chunked.
    std::thread::sleep(Duration::from_millis(20));
    let content = std::fs::read(e.dir.path().join("main.go")).unwrap();
    std::fs::write(e.dir.path().join("main.go"), &content).unwrap();
    let s4 = e.svc.scan_blocking(&t, ScanMode::Sync);
    assert_eq!(s4.files_indexed, 0, "{s4:?}");
    // Delete.
    std::fs::remove_file(e.dir.path().join("tool.py")).unwrap();
    let s5 = e.svc.scan_blocking(&t, ScanMode::Sync);
    assert_eq!(s5.files_removed, 1);
    assert!(e.paths("edited_marker").is_empty(), "FTS rows are gone, not just the file row");
    let leftovers: i64 = e.db.lock().query_row("SELECT count(*) FROM file_chunks WHERE rel_path = 'tool.py'", [], |r| r.get(0)).unwrap();
    assert_eq!(leftovers, 0);
}

#[test]
fn scans_are_idempotent_and_rebuild_matches_sync() {
    let e = env_with("idem", &rust_fixture());
    let t = e.target();
    e.svc.scan_blocking(&t, ScanMode::Sync);
    let a = e.svc.status(&t).totals;
    e.svc.scan_blocking(&t, ScanMode::Sync);
    let b = e.svc.status(&t).totals;
    e.svc.scan_blocking(&t, ScanMode::Rebuild);
    let c = e.svc.status(&t).totals;
    assert_eq!((a.files, a.chunks, a.bytes), (b.files, b.chunks, b.bytes));
    assert_eq!((a.files, a.chunks, a.bytes), (c.files, c.chunks, c.bytes));
    // index_file twice leaves exactly one set of rows.
    let rules = Rules::new(&t.root, &[], &[]);
    let ix = Indexer { db: &e.db, fs: &RealFs, rules: &rules, scope: &t.scope, workspace_id: &t.workspace_id };
    ix.index_file("tool.py");
    ix.index_file("tool.py");
    let rows: i64 = e.db.lock().query_row("SELECT count(*) FROM file_chunks WHERE rel_path = 'tool.py'", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1);
    // No orphaned FTS rows after a rebuild: code_fts rowids == code/path chunk ids.
    let orphans: i64 = e.db.lock().query_row("SELECT count(*) FROM code_fts WHERE rowid NOT IN (SELECT id FROM file_chunks)", [], |r| r.get(0)).unwrap();
    assert_eq!(orphans, 0);
}

#[test]
fn secrets_binaries_big_and_generated_files_are_never_indexed() {
    let mut files: Vec<(&str, String)> = vec![
        (".env", "OPENAI_API_KEY=sk-abcdefghijklmnopqrstuvwxyz0123456789\nUNIQUE_ENV_MARKER=1\n".into()),
        ("keys/server.pem", "-----BEGIN PRIVATE KEY-----\nUNIQUE_PEM_MARKER\n-----END PRIVATE KEY-----\n".into()),
        ("blob.dat2", "bin\0ary UNIQUE_BINARY_MARKER".into()),
        ("gen.rs", "// @generated\nfn unique_generated_marker() {}\n".into()),
        ("big.txt", format!("UNIQUE_BIG_MARKER {}", "x".repeat(MAX_FILE_BYTES as usize + 10))),
        ("pnpm-lock.yaml", "UNIQUE_LOCK_MARKER: 1\n".into()),
        ("ok.rs", "fn visible_symbol() { let k = \"sk-abcdefghijklmnopqrstuvwxyz0123456789\"; let note = \"after_secret_word\"; }\n".into()),
    ];
    files.push(("dist/out.js", "UNIQUE_DIST_MARKER".into()));
    let owned: Vec<(&str, &str)> = files.iter().map(|(a, b)| (*a, b.as_str())).collect();
    let e = env_with("skips", &owned);
    let stats = e.svc.scan_blocking(&e.target(), ScanMode::Sync);
    for marker in ["UNIQUE_ENV_MARKER", "UNIQUE_PEM_MARKER", "UNIQUE_BINARY_MARKER", "unique_generated_marker", "UNIQUE_BIG_MARKER", "UNIQUE_LOCK_MARKER", "UNIQUE_DIST_MARKER"] {
        assert!(e.paths(marker).is_empty(), "{marker} leaked into the index");
    }
    assert_eq!(e.svc.status(&e.target()).totals.files, 1, "only ok.rs: {stats:?}");
    for (reason, n) in [("secret", 2), ("generated", 1), ("too_large", 1), ("lockfile", 1), ("binary", 1)] {
        assert_eq!(stats.skipped.get(reason).copied().unwrap_or(0), n, "{reason}: {:?}", stats.skipped);
    }
    // The secret inside an indexed file is masked in storage and in results.
    let hit = &e.search("after_secret_word")[0];
    let shown: String = hit.snippet.iter().flat_map(|l| l.segments.iter().map(|s| s.text.clone())).collect();
    assert!(!shown.contains("sk-abcdef") && shown.contains("REDACTED"), "{shown}");
    assert!(e.search("sk-abcdefghijklmnop").is_empty(), "redacted before it was stored");
}

#[test]
fn utf16_files_from_powershell_are_indexed() {
    let e = env_with("utf16", &[("a.rs", "fn a() {}\n")]);
    let wide: Vec<u8> = [0xFF, 0xFE].into_iter().chain("fn powershell_written() {}\r\n".encode_utf16().flat_map(|u| u.to_le_bytes())).collect();
    std::fs::write(e.dir.path().join("out.txt"), wide).unwrap();
    e.svc.scan_blocking(&e.target(), ScanMode::Sync);
    assert_eq!(e.paths("powershell_written"), ["out.txt"]);
}

struct FlakyFs {
    locked: Mutex<BTreeSet<String>>,
}
impl IndexerFs for FlakyFs {
    fn read(&self, p: &Path) -> std::io::Result<Vec<u8>> {
        if self.locked.lock().unwrap().iter().any(|l| p.ends_with(l)) {
            return Err(std::io::Error::from_raw_os_error(if cfg!(windows) { 32 } else { 13 })); // sharing violation / EACCES
        }
        std::fs::read(p)
    }
}

#[test]
fn locked_files_keep_their_old_rows_and_are_retried() {
    let fs = Arc::new(FlakyFs { locked: Mutex::new(BTreeSet::new()) });
    let mut e = env_with("locked", &[("a.rs", "fn first_version() {}\n"), ("b.rs", "fn other() {}\n")]);
    e.svc = IndexService::new(e.db.clone(), e.sink.clone()).with_fs(fs.clone());
    let t = e.target();
    e.svc.scan_blocking(&t, ScanMode::Sync);
    put(e.dir.path(), "a.rs", "fn second_version_longer() {}\n");
    fs.locked.lock().unwrap().insert("a.rs".into());
    let s = e.svc.scan_blocking(&t, ScanMode::Sync);
    assert_eq!(s.locked, 1);
    assert_eq!(e.paths("first_version"), ["a.rs"], "old rows survive a locked read");
    // The watcher path reports locked files so the loop can retry them.
    let rules = Rules::new(&t.root, &[], &[]);
    let ix = Indexer { db: &e.db, fs: fs.as_ref(), rules: &rules, scope: &t.scope, workspace_id: &t.workspace_id };
    let batch = Batch { changed: ["a.rs".to_string()].into(), ..Default::default() };
    assert_eq!(ix.apply_batch(&batch, &AtomicBool::new(false)).locked, ["a.rs"]);
    fs.locked.lock().unwrap().clear();
    let res = ix.apply_batch(&batch, &AtomicBool::new(false));
    assert!(res.locked.is_empty() && res.stats.files_indexed == 1);
    assert_eq!(e.paths("second_version_longer"), ["a.rs"]);
    assert!(e.paths("first_version").is_empty());
}

#[test]
fn rename_moves_rows_and_pins_and_delete_of_a_folder_removes_everything_below() {
    let e = env_with("rename", &[("src/old_name.rs", "pub fn renamed_symbol_marker() {}\n"), ("keep.rs", "fn keep() {}\n"), ("dir/a.rs", "fn in_dir_a() {}\n"), ("dir/sub/b.rs", "fn in_dir_b() {}\n")]);
    let t = e.target();
    e.svc.scan_blocking(&t, ScanMode::Sync);
    e.db.index_pin(&e.ws.id, "src/old_name.rs", "").unwrap();
    std::fs::rename(e.dir.path().join("src/old_name.rs"), e.dir.path().join("src/new_name.rs")).unwrap();
    let rules = Rules::new(&t.root, &[], &[]);
    let ix = Indexer { db: &e.db, fs: &RealFs, rules: &rules, scope: &t.scope, workspace_id: &t.workspace_id };
    // What a Windows watcher delivers: RenameFrom + RenameTo as separate events.
    let batch = Batch { changed: ["src/new_name.rs".to_string()].into(), removed: ["src/old_name.rs".to_string()].into(), ..Default::default() };
    let res = ix.apply_batch(&batch, &AtomicBool::new(false));
    assert_eq!(res.renames, 1);
    assert_eq!(e.paths("renamed_symbol_marker"), ["src/new_name.rs"]);
    assert_eq!(e.db.index_pins(&e.ws.id).unwrap(), [("src/new_name.rs".to_string(), String::new())], "pin followed the file");
    assert!(e.search("renamed_symbol_marker")[0].pinned);
    // Folder removal reported as one removed path.
    std::fs::remove_dir_all(e.dir.path().join("dir")).unwrap();
    ix.apply_batch(&Batch { removed: ["dir".to_string()].into(), ..Default::default() }, &AtomicBool::new(false));
    assert!(e.paths("in_dir_a").is_empty() && e.paths("in_dir_b").is_empty());
    assert_eq!(e.svc.status(&t).totals.files, 2);
    // A folder moved in: reported as a changed directory, indexed recursively.
    put(e.dir.path(), "moved/x/c.rs", "fn arrived_in_folder() {}\n");
    ix.apply_batch(&Batch { changed: ["moved".to_string()].into(), ..Default::default() }, &AtomicBool::new(false));
    assert_eq!(e.paths("arrived_in_folder"), ["moved/x/c.rs"]);
}

#[test]
fn changing_ignore_settings_removes_newly_ignored_files_and_cancel_stops_a_scan() {
    let e = env_with("ignorechange", &[("src/a.rs", "fn keepme() {}\n"), ("gen/b.rs", "fn dropme_marker() {}\n")]);
    let t = e.target();
    e.svc.scan_blocking(&t, ScanMode::Sync);
    assert_eq!(e.paths("dropme_marker"), ["gen/b.rs"]);
    e.db.set_workspace_ignore_overrides(&e.ws.id, &["gen/".into()], &[]).unwrap();
    e.svc.scan_blocking(&t, ScanMode::Sync);
    assert!(e.paths("dropme_marker").is_empty());
    assert_eq!(e.paths("keepme"), ["src/a.rs"]);
    // Cancel before the first file: nothing is deleted from the index (the walk was incomplete).
    let rules = Rules::new(&t.root, &[], &[]);
    let ix = Indexer { db: &e.db, fs: &RealFs, rules: &rules, scope: &t.scope, workspace_id: &t.workspace_id };
    let s = ix.scan(&AtomicBool::new(true), &mut |_| {});
    assert!(s.cancelled);
    assert_eq!(e.paths("keepme"), ["src/a.rs"]);
}

#[test]
fn pins_boost_ranking_and_survive_reindexing() {
    let e = env_with("pins", &[("a.rs", "// shared_term in a\nfn aa() {}\n"), ("b.rs", "// shared_term in b\nfn bb() {}\n")]);
    let t = e.target();
    e.svc.scan_blocking(&t, ScanMode::Sync);
    let before = e.paths("shared_term");
    let loser = before[1].clone();
    e.db.index_pin(&e.ws.id, &loser, "").unwrap();
    assert_eq!(e.paths("shared_term")[0], loser);
    e.svc.scan_blocking(&t, ScanMode::Rebuild);
    assert_eq!(e.paths("shared_term")[0], loser, "pins are keyed by path, not chunk id");
    e.db.index_unpin(&e.ws.id, &loser, "").unwrap();
    assert!(!e.search("shared_term").iter().any(|h| h.pinned));
}

#[test]
fn symbol_and_path_matches_outrank_body_mentions() {
    let e = env_with("rank", &[("src/quota.rs", "pub fn pick_model() {}\n"), ("src/other.rs", "// we sometimes call pick_model from here\nfn unrelated() {}\n")]);
    e.svc.scan_blocking(&e.target(), ScanMode::Sync);
    assert_eq!(e.paths("pick_model")[0], "src/quota.rs");
    // Multi-term AND, then OR fallback for a term that matches nothing.
    assert_eq!(e.paths("pick_model unrelated"), ["src/other.rs"]);
    let hits = e.paths("pick_model definitely_absent_term");
    assert!(hits.contains(&"src/quota.rs".to_string()), "OR fallback keeps partial matches");
}

#[test]
fn per_file_results_are_capped() {
    let big: String = (0..300).map(|i| format!("fn needle_{i}() {{}}\n")).collect();
    let e = env_with("cap", &[("big.rs", &big), ("small.rs", "fn needle_x() {}\n")]);
    e.svc.scan_blocking(&e.target(), ScanMode::Sync);
    let hits = e.search("needle");
    assert!(hits.iter().filter(|h| h.path == "big.rs").count() <= PER_FILE_CAP);
    assert!(hits.iter().any(|h| h.path == "small.rs"), "one file cannot crowd out the rest");
}

// ------------------------------------------------------------------ worktree isolation

#[test]
fn a_worktree_is_searched_through_its_own_index_and_sees_its_own_edits() {
    let e = env_with("wt-main", &[("src/lib.rs", "pub fn shared_fn() { /* main_only_marker */ }\n"), ("src/extra.rs", "fn main_has_this() {}\n")]);
    let wt_dir = TempDir::new("wt-tree");
    std::fs::write(wt_dir.path().join(".git"), "gitdir: /elsewhere\n").unwrap();
    put(wt_dir.path(), "src/lib.rs", "pub fn shared_fn() { /* worktree_marker */ }\n");
    let wt = WorktreeRow { id: "w1".into(), workspace_id: e.ws.id.clone(), issue_number: 7, branch: "conduit/issue-7".into(), path: wt_dir.path().to_string_lossy().into(), base_branch: "main".into(), base_sha: "abc".into(), created_at: 0 };
    let mt = Target::main(&e.ws).unwrap();
    let wtt = Target::worktree(&e.ws.id, &wt).unwrap();
    assert_eq!(wtt.scope, "wt:w1");
    e.svc.scan_blocking(&mt, ScanMode::Sync);
    assert_eq!(e.svc.ensure_ready(&wtt, Duration::from_secs(10)), Readiness::Ready);
    let q = |t: &Target, s: &str| e.svc.search(t, s, &SearchOptions { limit: 10, ..Default::default() }).unwrap().hits.into_iter().map(|h| h.path).collect::<Vec<_>>();
    assert_eq!(q(&mt, "main_only_marker"), ["src/lib.rs"]);
    assert!(q(&wtt, "main_only_marker").is_empty(), "no stale main-tree content in the worktree");
    assert_eq!(q(&wtt, "worktree_marker"), ["src/lib.rs"]);
    assert!(q(&wtt, "main_has_this").is_empty(), "files that do not exist in the worktree are not returned");
    assert!(q(&mt, "worktree_marker").is_empty());
    // The agent edits a file; the next search (no watcher running) already sees it.
    std::thread::sleep(Duration::from_millis(1600));
    put(wt_dir.path(), "src/new_file.rs", "fn written_by_the_agent() {}\n");
    assert_eq!(e.svc.ensure_ready(&wtt, Duration::from_secs(10)), Readiness::Ready);
    assert_eq!(q(&wtt, "written_by_the_agent"), ["src/new_file.rs"]);
    assert!(q(&mt, "written_by_the_agent").is_empty());
    // Removing the worktree drops its rows only.
    e.svc.remove_scope(&wtt.scope);
    assert!(q(&wtt, "worktree_marker").is_empty());
    assert_eq!(q(&mt, "main_only_marker"), ["src/lib.rs"]);
}

// ------------------------------------------------------------------ watcher: coalescing (pure)

fn ms(base: Instant, n: u64) -> Instant {
    base + Duration::from_millis(n)
}

#[test]
fn burst_on_one_path_becomes_one_change_after_the_quiet_period() {
    let t0 = Instant::now();
    let mut c = Coalescer::new(CoalesceConfig { quiet: Duration::from_millis(300), max_wait: Duration::from_secs(2), max_paths: 100 });
    for i in 0..50 {
        c.push("src/a.rs", &RawKind::Modify, ms(t0, i * 5));
    }
    assert!(c.poll(ms(t0, 400)).is_none(), "still inside the quiet window of the last event (245ms)");
    let b = c.poll(ms(t0, 545)).expect("batch after quiet");
    assert_eq!((b.changed.len(), b.removed.len(), b.events, b.rescan), (1, 0, 50, false));
    assert!(c.poll(ms(t0, 5000)).is_none() && c.is_empty());
}

#[test]
fn continuous_activity_still_flushes_at_max_wait() {
    let t0 = Instant::now();
    let mut c = Coalescer::new(CoalesceConfig { quiet: Duration::from_millis(300), max_wait: Duration::from_secs(2), max_paths: 100 });
    let mut flushed_at = None;
    for i in 0..400u64 {
        c.push(&format!("src/f{}.rs", i % 7), &RawKind::Modify, ms(t0, i * 10));
        if let Some(b) = c.poll(ms(t0, i * 10)) {
            flushed_at = Some(i * 10);
            assert_eq!(b.changed.len(), 7);
            break;
        }
    }
    assert!((1900..=2100).contains(&flushed_at.unwrap()), "{flushed_at:?}");
}

#[test]
fn final_state_wins_for_save_via_rename_and_create_then_delete() {
    let t0 = Instant::now();
    let mut c = Coalescer::new(CoalesceConfig::default());
    // Editor atomic save: remove + create the same path.
    c.push("a.rs", &RawKind::Remove, t0);
    c.push("a.rs", &RawKind::Create, ms(t0, 1));
    // Temp file that appears and disappears.
    c.push("tmp.swp", &RawKind::Create, ms(t0, 2));
    c.push("tmp.swp", &RawKind::Remove, ms(t0, 3));
    // Rename pair as Windows reports it.
    c.push("old.rs", &RawKind::RenameFrom, ms(t0, 4));
    c.push("new.rs", &RawKind::RenameTo, ms(t0, 5));
    let b = c.poll(ms(t0, 1000)).unwrap();
    assert_eq!(b.changed.iter().cloned().collect::<Vec<_>>(), ["a.rs", "new.rs"]);
    assert_eq!(b.removed.iter().cloned().collect::<Vec<_>>(), ["old.rs", "tmp.swp"]);
}

#[test]
fn storms_overflow_and_errors_degrade_to_a_rescan_with_bounded_memory() {
    let t0 = Instant::now();
    let mut c = Coalescer::new(CoalesceConfig { quiet: Duration::from_millis(100), max_wait: Duration::from_secs(1), max_paths: 50 });
    for i in 0..5000 {
        c.push(&format!("checkout/f{i}.rs"), &RawKind::Create, ms(t0, i / 100));
    }
    let b = c.poll(ms(t0, 2000)).unwrap();
    assert!(b.rescan && b.changed.is_empty(), "a git checkout is one rescan, not 5000 paths");
    assert_eq!(b.events, 5000);
    c.push_rescan(t0);
    assert!(c.poll(ms(t0, 500)).unwrap().rescan);
}

#[test]
fn manifest_and_ignore_file_changes_are_flagged() {
    let t0 = Instant::now();
    let mut c = Coalescer::new(CoalesceConfig::default());
    c.push("src-tauri/Cargo.toml", &RawKind::Modify, t0);
    c.push("sub/.gitignore", &RawKind::Modify, t0);
    let b = c.poll(ms(t0, 5000)).unwrap();
    assert!(b.manifest_touched && b.ignore_files_touched);
}

#[test]
fn convert_event_maps_notify_kinds() {
    use notify::event::{AccessKind, CreateKind, EventAttributes, Flag, ModifyKind, RemoveKind, RenameMode};
    use notify::{Event, EventKind};
    let ev = |kind: EventKind, paths: &[&str]| Event { kind, paths: paths.iter().map(PathBuf::from).collect(), attrs: EventAttributes::new() };
    let kinds = |m: Vec<WatchMsg>| m.into_iter().map(|m| match m { WatchMsg::Event { kind, path } => format!("{kind:?}:{}", path.display()), WatchMsg::Overflow => "overflow".into(), WatchMsg::Error(e) => e }).collect::<Vec<_>>();
    assert_eq!(kinds(convert_event(ev(EventKind::Create(CreateKind::File), &["/r/a"]))), ["Create:/r/a"]);
    assert_eq!(kinds(convert_event(ev(EventKind::Remove(RemoveKind::File), &["/r/a"]))), ["Remove:/r/a"]);
    assert_eq!(kinds(convert_event(ev(EventKind::Modify(ModifyKind::Name(RenameMode::From)), &["/r/a"]))), ["RenameFrom:/r/a"]);
    assert_eq!(kinds(convert_event(ev(EventKind::Modify(ModifyKind::Name(RenameMode::To)), &["/r/b"]))), ["RenameTo:/r/b"]);
    assert_eq!(kinds(convert_event(ev(EventKind::Modify(ModifyKind::Name(RenameMode::Both)), &["/r/a", "/r/b"]))), ["RenameFrom:/r/a", "RenameTo:/r/b"]);
    assert_eq!(kinds(convert_event(ev(EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Any)), &["/r/a"]))), ["Modify:/r/a"]);
    assert!(convert_event(ev(EventKind::Access(AccessKind::Open(notify::event::AccessMode::Any)), &["/r/a"])).is_empty(), "notify 8 reports opens; they are noise");
    assert_eq!(kinds(convert_event(ev(EventKind::Other, &[]).set_flag(Flag::Rescan))), ["overflow"]);
}

// ------------------------------------------------------------------ watcher: the driver loop with a fake source

fn run_driver(rx: std::sync::mpsc::Receiver<WatchMsg>, rules: Rules, cfg: CoalesceConfig, stop: Arc<AtomicBool>, out: Arc<Mutex<Vec<LoopEvent>>>, lock_first: bool) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let filter = PathFilter { rules };
        let mut first = lock_first;
        run_loop(rx, &filter, cfg, &stop, &mut |ev| {
            let is_batch = matches!(ev, LoopEvent::Batch(_));
            out.lock().unwrap().push(ev);
            if is_batch && first {
                first = false;
                return vec!["src/a.rs".to_string()];
            }
            vec![]
        });
    })
}

const FAST: CoalesceConfig = CoalesceConfig { quiet: Duration::from_millis(60), max_wait: Duration::from_millis(500), max_paths: 100 };

fn wait_for(cond: impl Fn() -> bool, secs: u64) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if cond() { return true; }
        std::thread::sleep(Duration::from_millis(20));
    }
    cond()
}

#[test]
fn loop_drops_ignored_paths_before_they_reach_the_coalescer() {
    let d = TempDir::new("loop-ignore");
    std::fs::create_dir_all(d.path().join(".git")).unwrap();
    put(d.path(), ".gitignore", "*.tmp\n");
    put(d.path(), "src/a.rs", "x\n");
    let (tx, rx) = std::sync::mpsc::channel();
    let (stop, out) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(vec![])));
    let h = run_driver(rx, Rules::new(d.path(), &[], &[]), FAST, stop.clone(), out.clone(), false);
    let ev = |k: RawKind, rel: &str| tx.send(WatchMsg::Event { kind: k, path: d.path().join(rel) }).unwrap();
    for i in 0..300 {
        ev(RawKind::Create, &format!("target/debug/deps/x{i}.o"));
        ev(RawKind::Modify, &format!("node_modules/pkg/f{i}.js"));
    }
    ev(RawKind::Modify, "scratch.tmp");
    ev(RawKind::Modify, ".git/index.lock");
    ev(RawKind::Modify, ".env");
    std::thread::sleep(Duration::from_millis(300));
    assert!(out.lock().unwrap().is_empty(), "ignored paths produce no batch at all: {:?}", out.lock().unwrap());
    ev(RawKind::Modify, "src/a.rs");
    assert!(wait_for(|| !out.lock().unwrap().is_empty(), 3));
    let LoopEvent::Batch(b) = out.lock().unwrap()[0].clone() else { panic!() };
    assert_eq!(b.changed.iter().cloned().collect::<Vec<_>>(), ["src/a.rs"]);
    assert_eq!(b.events, 1);
    stop.store(true, Ordering::Relaxed);
    h.join().unwrap();
    assert!(matches!(out.lock().unwrap().last(), Some(LoopEvent::Stopped)), "stops cleanly");
}

#[test]
fn loop_turns_overflow_and_errors_into_a_rescan_and_retries_locked_files() {
    let d = TempDir::new("loop-retry");
    put(d.path(), "src/a.rs", "x\n");
    let (tx, rx) = std::sync::mpsc::channel();
    let (stop, out) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(vec![])));
    let h = run_driver(rx, Rules::new(d.path(), &[], &[]), FAST, stop.clone(), out.clone(), true);
    tx.send(WatchMsg::Error("ReadDirectoryChangesW buffer overflow".into())).unwrap();
    assert!(wait_for(|| out.lock().unwrap().iter().any(|e| matches!(e, LoopEvent::Batch(b) if b.rescan)), 3));
    assert!(out.lock().unwrap().iter().any(|e| matches!(e, LoopEvent::WatcherError(m) if m.contains("overflow"))));
    // The first batch reported src/a.rs as locked (see run_driver): it comes back after the 1s backoff.
    tx.send(WatchMsg::Event { kind: RawKind::Modify, path: d.path().join("src/a.rs") }).unwrap();
    assert!(wait_for(|| out.lock().unwrap().iter().filter(|e| matches!(e, LoopEvent::Batch(b) if b.changed.contains("src/a.rs"))).count() >= 1, 3));
    tx.send(WatchMsg::Overflow).unwrap();
    assert!(wait_for(|| out.lock().unwrap().iter().filter(|e| matches!(e, LoopEvent::Batch(b) if b.rescan)).count() >= 2, 3));
    stop.store(true, Ordering::Relaxed);
    h.join().unwrap();
}

// ------------------------------------------------------------------ watcher: the real thing

#[test]
fn real_watcher_indexes_new_edited_renamed_and_deleted_files_and_ignores_target() {
    let e = env_with("realwatch", &[("src/a.rs", "fn original_symbol() {}\n"), ("Cargo.toml", "[package]\nname=\"w\"\n")]);
    let svc = IndexService::new(e.db.clone(), e.sink.clone()).with_coalesce(CoalesceConfig { quiet: Duration::from_millis(120), max_wait: Duration::from_millis(800), max_paths: 500 });
    let t = e.target();
    svc.scan_blocking(&t, ScanMode::Sync);
    svc.watch(&t).expect("watcher starts");
    assert_eq!(svc.watcher_state(&t.scope).state, "watching");
    let find = |q: &str| svc.search(&t, q, &SearchOptions { limit: 5, ..Default::default() }).unwrap().hits.into_iter().map(|h| h.path).collect::<Vec<_>>();
    std::thread::sleep(Duration::from_millis(300)); // let the OS watch settle
    put(e.dir.path(), "src/new.rs", "fn brand_new_symbol() {}\n");
    assert!(wait_for(|| find("brand_new_symbol") == ["src/new.rs"], 10), "created file indexed");
    put(e.dir.path(), "src/a.rs", "fn edited_symbol_longer_text() {}\n");
    assert!(wait_for(|| find("edited_symbol_longer_text") == ["src/a.rs"] && find("original_symbol").is_empty(), 10), "edit re-indexed");
    std::fs::rename(e.dir.path().join("src/new.rs"), e.dir.path().join("src/renamed.rs")).unwrap();
    assert!(wait_for(|| find("brand_new_symbol") == ["src/renamed.rs"], 10), "rename handled");
    std::fs::remove_file(e.dir.path().join("src/renamed.rs")).unwrap();
    assert!(wait_for(|| find("brand_new_symbol").is_empty(), 10), "delete handled");
    // Build output and secrets written during the test never enter the index.
    for i in 0..50 {
        put(e.dir.path(), &format!("target/debug/x{i}.rs"), "fn from_target_dir() {}\n");
    }
    put(e.dir.path(), ".env", "TOKEN_MARKER=abc\n");
    put(e.dir.path(), "src/last.rs", "fn last_marker_symbol() {}\n");
    assert!(wait_for(|| find("last_marker_symbol") == ["src/last.rs"], 10));
    assert!(find("from_target_dir").is_empty() && find("TOKEN_MARKER").is_empty());
    // A manifest change refreshes the stack.
    put(e.dir.path(), "package.json", r#"{"name":"w","dependencies":{"react":"19"}}"#);
    assert!(wait_for(|| svc.status(&t).stack.stacks.contains(&"node".to_string()), 10), "stack refreshed by the watcher");
    // Clean stop (workspace switch).
    svc.unwatch(&t.scope);
    assert_eq!(svc.watcher_state(&t.scope).state, "stopped");
    put(e.dir.path(), "src/after_stop.rs", "fn after_stop_marker() {}\n");
    std::thread::sleep(Duration::from_millis(600));
    assert!(find("after_stop_marker").is_empty(), "a stopped watcher indexes nothing");
}

#[test]
fn activating_another_workspace_stops_the_old_watcher() {
    let a = env_with("switch-a", &[("a.rs", "fn a() {}\n")]);
    let b_dir = TempDir::new("switch-b");
    std::fs::create_dir_all(b_dir.path().join(".git")).unwrap();
    put(b_dir.path(), "b.rs", "fn b() {}\n");
    let ws_b = a.db.add_workspace(&b_dir.path().to_string_lossy()).unwrap();
    a.svc.activate(&a.ws, None);
    assert!(wait_for(|| a.svc.watcher_state(&a.ws.id).state == "watching", 5));
    a.svc.activate(&ws_b, None);
    assert_eq!(a.svc.watcher_state(&a.ws.id).state, "stopped");
    assert!(wait_for(|| a.svc.watcher_state(&ws_b.id).state == "watching", 5));
    assert!(wait_for(|| a.svc.status(&Target::main(&ws_b).unwrap()).totals.files == 1, 10), "first activation indexes in the background");
    a.svc.stop_all();
}

// ------------------------------------------------------------------ tools through the agent loop

use crate::agent::fs_tools::{ReadFileRange};
use crate::agent::index_tools::SearchCode;
use crate::agent::{run_agent, AgentConfig, AgentEvent, SingleProviderBackend, Tool, ToolContext, ToolRegistry, WorktreeCtx};
use crate::router::providers::mock::{MockProvider, MockStep};
use crate::router::types::ChatMessage;
use serde_json::json;

fn tool_ctx(e: &Env) -> ToolContext {
    ToolContext { workspace_id: Some(e.ws.id.clone()), root: Some(e.dir.path().to_path_buf()), worktree: None, run_id: None }
}

#[tokio::test]
async fn search_code_and_read_file_range_work_through_the_agent_loop() {
    let e = env_with("agent", &rust_fixture());
    let svc = Arc::new(IndexService::new(e.db.clone(), e.sink.clone()));
    let mut reg = ToolRegistry::new();
    reg.register(Arc::new(SearchCode { index: svc.clone() }));
    reg.register(Arc::new(ReadFileRange));
    let mock = Arc::new(MockProvider::scripted(vec![
        MockStep::Calls("looking".into(), vec![("search_code".into(), json!({"query": "pick", "limit": 5}))]),
        MockStep::Calls("reading".into(), vec![("read_file_range".into(), json!({"path": "src-tauri/src/router/quota.rs", "start": 5, "end": 9}))]),
        MockStep::Calls("secrets".into(), vec![("read_file_range".into(), json!({"path": ".env", "start": 1, "end": 2})), ("search_code".into(), json!({"query": "\" OR NEAR(", "limit": 5}))]),
        MockStep::Text("done".into()),
    ]));
    let log = Arc::new(Mutex::new(vec![]));
    let l = log.clone();
    put(e.dir.path(), ".env", "TOKEN=sk-abcdefghijklmnopqrstuvwxyz0123456789\n");
    let out = run_agent(&SingleProviderBackend(mock.clone()), &reg, &AgentConfig::default(), vec![ChatMessage::user("find pick")], &tool_ctx(&e), &move |ev| l.lock().unwrap().push(ev)).await.unwrap();
    assert_eq!(out.final_text, "done");
    let results: Vec<(bool, String)> = log.lock().unwrap().iter().filter_map(|ev| if let AgentEvent::ToolResult { ok, output, .. } = ev { Some((*ok, output.clone())) } else { None }).collect();
    assert_eq!(results.len(), 4);
    assert!(results[0].0 && results[0].1.contains("src-tauri/src/router/quota.rs:1-9") && results[0].1.contains("struct quota::Quota") && results[0].1.contains(">"), "{}", results[0].1);
    assert!(results[1].0 && results[1].1.contains("    6|     pub fn pick(&self) -> u32 {") && results[1].1.contains("lines 5-9"), "{}", results[1].1);
    assert!(!results[2].0 && results[2].1.contains("secret"), "secret files are refused: {}", results[2].1);
    assert!(results[3].0 && results[3].1.contains("0 hits"), "hostile query is just a query: {}", results[3].1);
}

#[tokio::test]
async fn search_code_in_a_worktree_run_searches_the_worktree() {
    let e = env_with("agent-wt", &[("a.rs", "fn main_version_marker() {}\n")]);
    let wt_dir = TempDir::new("agent-wt-tree");
    put(wt_dir.path(), "a.rs", "fn worktree_version_marker() {}\n");
    let svc = Arc::new(IndexService::new(e.db.clone(), e.sink.clone()));
    let tool = SearchCode { index: svc };
    let ctx = ToolContext { workspace_id: Some(e.ws.id.clone()), root: Some(wt_dir.path().to_path_buf()), worktree: Some(WorktreeCtx { id: "wtx".into(), branch: "conduit/issue-3".into(), base_sha: "s".into() }), run_id: None };
    let out = tool.execute(json!({"query": "version_marker"}), &ctx).await.unwrap();
    assert!(out.contains("worktree_version_marker") && !out.contains("main_version_marker") && out.contains("worktree conduit/issue-3"), "{out}");
    let err = tool.execute(json!({}), &ctx).await.unwrap_err();
    assert!(err.0.contains("query"));
}

#[test]
fn read_core_masks_credentials_and_keeps_line_numbers() {
    let d = TempDir::new("readcore");
    put(d.path(), "cfg.rs", "line1\nlet t = \"sk-abcdefghijklmnopqrstuvwxyz0123456789\";\nline3\n");
    let ctx = ToolContext { workspace_id: Some("w".into()), root: Some(d.path().to_path_buf()), worktree: None, run_id: None };
    let out = crate::agent::fs_tools::read_core(&json!({"path": "cfg.rs", "start_line": 1, "end_line": 3, "line_numbers": true}), &ctx).unwrap();
    assert!(out.contains("    2| let t = \"[REDACTED:api-key]\";") && out.contains("    3| line3"), "{out}");
    assert!(!out.contains("sk-abcdef"));
}

// ------------------------------------------------------------------ performance sanity (this repository)

#[test]
fn performance_over_the_conduit_repo_itself() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    if !repo.join("src-tauri").join("src").is_dir() {
        eprintln!("repo layout not found; skipping");
        return;
    }
    let db = Arc::new(Database::open_in_memory().unwrap());
    let ws = db.add_workspace(&repo.to_string_lossy()).unwrap();
    let svc = IndexService::new(db.clone(), Arc::new(CollectSink::default()));
    let t = Target::main(&ws).unwrap();
    let started = Instant::now();
    let s = svc.scan_blocking(&t, ScanMode::Sync);
    let full = started.elapsed();
    let st = svc.status(&t).totals;
    let started = Instant::now();
    let s2 = svc.scan_blocking(&t, ScanMode::Sync);
    let incr = started.elapsed();
    let mut lat = vec![];
    for q in ["quota", "ToolRegistry", "schema_v3", "fn pick", "worktree", "approval", "src-tauri/src/exec", "OpenAI", "a", "SELECT FROM"] {
        let t0 = Instant::now();
        let r = svc.search(&t, q, &SearchOptions { limit: 20, ..Default::default() }).unwrap();
        lat.push((q, t0.elapsed().as_micros() as f64 / 1000.0, r.hits.len()));
    }
    eprintln!("PERF files={} chunks={} bytes={} languages={:?} skipped={:?}", st.files, st.chunks, st.bytes, st.languages.iter().map(|l| format!("{}:{}", l.language, l.files)).collect::<Vec<_>>(), s.skipped);
    eprintln!("PERF full_index={:?} incremental_noop={:?} (unchanged={})", full, incr, s2.files_unchanged);
    for (q, ms, n) in &lat {
        eprintln!("PERF query {q:?}: {ms:.2} ms, {n} hits");
    }
    assert!(st.files > 50 && st.chunks > st.files);
    assert_eq!(s2.files_indexed, 0, "second pass reads nothing");
    assert!(full < Duration::from_secs(120), "full index took {full:?}");
    assert!(lat.iter().all(|(_, ms, _)| *ms < 500.0), "{lat:?}");
    // Symbol titles are sane on real code.
    let h = svc.search(&t, "registry_with", &SearchOptions { limit: 5, ..Default::default() }).unwrap().hits;
    // A chunk is titled by the first symbol in it, so `registry_with` may share a chunk titled `default_registry`:
    // accept either the symbol title or the file that defines it (this checks the live repo, whose layout changes).
    assert!(h.iter().any(|h| h.symbol.contains("registry_with") || h.path.ends_with("agent/tools.rs")), "{:?}", h.iter().map(|h| (&h.path, &h.symbol)).collect::<Vec<_>>());
}
