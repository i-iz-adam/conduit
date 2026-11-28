//! `CardRun`: turns the tool calls of ONE agent run into cards and edges. This is the only place that decides
//! which results become cards and what depends on what.
//!
//! * A call whose arguments contain a value an earlier card exported (`Export`) is linked to that card
//!   automatically. The newest matching card wins, and one argument is claimed by one source.
//! * `CardMode::Always` calls materialize immediately, together with any pending sources they consumed.
//! * `CardMode::OnConsume` calls stay pending (nothing is shown, nothing is stored) until a later call consumes
//!   them; then they appear as small `compact` source nodes. A pending call that is never consumed leaves no trace.
//! * Extra upstream cards can be declared with `CardDraft::depends_on` or a `depends_on: [card ids]` argument.
//!
//! Card persistence problems are logged and swallowed: a broken card must never break the agent run.

use super::graph::string_leaves;
use super::{Binding, Card, CardBus, CardDraft, CardMode, CardOrigin, CardStatus, Export};
use crate::db::now_secs;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

/// Minimum length of a value that can create an inferred edge (short strings like "1" or "ok" match everything).
const MIN_MATCH: usize = 4;
/// Containment (as opposed to equality) only counts for values at least this long.
const MIN_CONTAIN: usize = 8;

#[derive(Clone)]
pub struct CardScope {
    pub bus: Arc<CardBus>,
    pub session_id: String,
}

struct Link {
    from: usize,
    bindings: Vec<Binding>,
}

enum State {
    /// Already in the database (an earlier run or a user-made card): can only be linked to.
    Persisted,
    /// Built but not shown yet (an `OnConsume` call nobody has consumed so far).
    Pending(Box<Card>, Vec<Link>),
    Materialized,
}

struct Entry {
    card_id: String,
    exports: Vec<Export>,
    state: State,
}

pub struct CardRun {
    scope: CardScope,
    workspace_id: Option<String>,
    run_id: Option<String>,
    entries: Vec<Entry>,
}

/// Splits the reserved `depends_on` argument (an array of card ids) off the arguments a tool receives.
pub fn split_depends_on(args: &Value) -> (Value, Vec<String>) {
    let Some(obj) = args.as_object() else { return (args.clone(), vec![]) };
    let Some(arr) = obj.get("depends_on").and_then(|v| v.as_array()) else { return (args.clone(), vec![]) };
    if !arr.iter().all(|v| v.is_string()) {
        return (args.clone(), vec![]);
    }
    let ids = arr.iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let mut clean = obj.clone();
    clean.remove("depends_on");
    (Value::Object(clean), ids)
}

impl CardRun {
    pub fn new(scope: CardScope, workspace_id: Option<String>, run_id: Option<String>) -> Self {
        let entries = match scope.bus.snapshot(&scope.session_id) {
            Ok(s) => s.cards.into_iter().map(|c| Entry { card_id: c.id, exports: c.exports, state: State::Persisted }).collect(),
            Err(e) => {
                eprintln!("cards: could not load session cards: {e}");
                vec![]
            }
        };
        Self { scope, workspace_id, run_id, entries }
    }

    /// Call after a tool has actually executed (never for denied or invalid calls).
    pub fn on_tool_result(&mut self, call_id: &str, mode: CardMode, draft: CardDraft, ok: bool, args: &Value, explicit_deps: &[String]) {
        if mode == CardMode::Never || (!ok && mode == CardMode::OnConsume) {
            return;
        }
        let links = self.find_links(args, &draft, explicit_deps);

        let mut data = if draft.data.is_object() { draft.data.clone() } else { json!({ "value": draft.data }) };
        if data.get("args").is_none() {
            data["args"] = super::trim_args(args);
        }
        let now = now_secs();
        let card = Card {
            id: uuid::Uuid::new_v4().to_string(),
            session_id: self.scope.session_id.clone(),
            workspace_id: self.workspace_id.clone(),
            kind: draft.kind,
            title: draft.title,
            status: if ok { CardStatus::Ready } else { CardStatus::Error },
            stale: false,
            rev: 1,
            compact: false,
            origin: CardOrigin::Tool,
            call_id: Some(call_id.to_string()),
            run_id: self.run_id.clone(),
            instance_id: draft.instance_id,
            data,
            exports: draft.exports.clone(),
            created_at: now,
            updated_at: now,
        };
        self.entries.push(Entry { card_id: card.id.clone(), exports: draft.exports, state: State::Pending(Box::new(card), links) });
        if mode == CardMode::Always {
            let i = self.entries.len() - 1;
            self.materialize(i, false);
        }
    }

    fn find_links(&self, args: &Value, draft: &CardDraft, explicit: &[String]) -> Vec<Link> {
        let leaves = string_leaves(args);
        let mut claimed: HashSet<usize> = HashSet::new();
        let mut links: Vec<Link> = vec![];
        // Newest source first, so the latest `current_time` is the one a later call is linked to.
        for (i, ent) in self.entries.iter().enumerate().rev() {
            let mut best: Option<(bool, usize, &Export)> = None; // (exact, leaf index, export)
            for ex in ent.exports.iter().filter(|e| e.value.chars().count() >= MIN_MATCH) {
                for (li, (_, s)) in leaves.iter().enumerate().filter(|(li, _)| !claimed.contains(li)) {
                    let exact = *s == ex.value;
                    let contains = !exact && ex.value.chars().count() >= MIN_CONTAIN && s.contains(&ex.value);
                    if (exact || contains) && best.map(|(be, _, _)| exact && !be).unwrap_or(true) {
                        best = Some((exact, li, ex));
                    }
                }
            }
            if let Some((exact, li, ex)) = best {
                claimed.insert(li);
                let leaf_ptr = &leaves[li].0;
                let bindings = if exact && draft.live_args.iter().any(|p| p == leaf_ptr) {
                    vec![Binding { from: ex.pointer.clone(), to: format!("/args{leaf_ptr}") }]
                } else {
                    vec![]
                };
                links.push(Link { from: i, bindings });
            }
        }
        for id in explicit.iter().chain(draft.depends_on.iter()) {
            if let Some(i) = self.entries.iter().position(|e| &e.card_id == id) {
                if !links.iter().any(|l| l.from == i) {
                    links.push(Link { from: i, bindings: vec![] });
                }
            }
        }
        links
    }

    /// Shows entry `i` (and, first, every pending source it consumed) and draws the edges.
    fn materialize(&mut self, i: usize, as_source: bool) {
        let State::Pending(mut card, links) = std::mem::replace(&mut self.entries[i].state, State::Materialized) else { return };
        for l in &links {
            self.materialize(l.from, true);
        }
        card.compact = as_source;
        if let Err(e) = self.scope.bus.add_card(&card, if as_source { "source" } else { "create" }) {
            eprintln!("cards: could not add card {}: {e}", card.id);
            return;
        }
        for l in links {
            let from = self.entries[l.from].card_id.clone();
            if let Err(e) = self.scope.bus.add_edge(&from, &card.id, &l.bindings) {
                eprintln!("cards: could not link {from} -> {}: {e}", card.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::events::CollectSink;
    use std::collections::BTreeMap;

    struct Rig {
        sink: Arc<CollectSink>,
        bus: Arc<CardBus>,
    }

    fn rig() -> Rig {
        let sink = Arc::new(CollectSink::default());
        let db = Arc::new(Database::open_in_memory().unwrap());
        Rig { bus: Arc::new(CardBus::new(db, sink.clone())), sink }
    }

    fn run(r: &Rig) -> CardRun {
        CardRun::new(CardScope { bus: r.bus.clone(), session_id: "s".into() }, Some("w".into()), Some("run1".into()))
    }

    fn time_draft(iso: &str) -> CardDraft {
        CardDraft { kind: "tool.current_time".into(), title: "Current time".into(), data: json!({ "iso": iso }), exports: vec![Export { pointer: "/iso".into(), value: iso.into() }], ..Default::default() }
    }

    fn event_draft(live: bool) -> CardDraft {
        CardDraft { kind: "calendar.event".into(), title: "Sync".into(), data: json!({}), live_args: if live { vec!["/start".into()] } else { vec![] }, ..Default::default() }
    }

    const T: &str = "2026-11-28T10:00:00Z";

    #[test]
    fn a_lone_utility_call_leaves_no_card_and_no_event() {
        let r = rig();
        let mut run = run(&r);
        run.on_tool_result("c1", CardMode::OnConsume, time_draft(T), true, &json!({}), &[]);
        assert!(r.sink.0.lock().unwrap().is_empty(), "nothing is emitted for an unconsumed utility call");
        assert!(r.bus.snapshot("s").unwrap().cards.is_empty());
    }

    #[test]
    fn current_time_feeding_draft_event_shows_both_cards_and_a_bound_edge() {
        let r = rig();
        let mut run = run(&r);
        run.on_tool_result("c1", CardMode::OnConsume, time_draft(T), true, &json!({}), &[]);
        run.on_tool_result("c2", CardMode::Always, event_draft(true), true, &json!({"title": "Sync", "start": T}), &[]);
        let snap = r.bus.snapshot("s").unwrap();
        assert_eq!(snap.cards.len(), 2);
        let (time, event) = (&snap.cards[0], &snap.cards[1]);
        assert!(time.compact && time.kind == "tool.current_time", "the consumed source is a small node");
        assert!(!event.compact && event.kind == "calendar.event");
        assert_eq!(snap.edges.len(), 1);
        assert_eq!((snap.edges[0].from.as_str(), snap.edges[0].to.as_str()), (time.id.as_str(), event.id.as_str()));
        assert_eq!(snap.edges[0].bindings, vec![Binding { from: "/iso".into(), to: "/args/start".into() }]);
        assert_eq!(event.data["args"]["start"], T, "args are mirrored into data.args");
        // Order of events: source card, then the new card, then the edge (the UI can always resolve both ends).
        let names: Vec<String> = r.sink.0.lock().unwrap().iter().map(|(n, _)| n.clone()).collect();
        assert_eq!(names, ["card:upsert", "card:upsert", "card:edge"]);
        assert_eq!(r.sink.named("card:upsert")[0]["reason"], "source");
        assert_eq!(r.sink.named("card:upsert")[1]["reason"], "create");
    }

    #[test]
    fn editing_the_upstream_card_rewrites_the_bound_field_and_flags_unbound_downstream() {
        let r = rig();
        let mut run = run(&r);
        run.on_tool_result("c1", CardMode::OnConsume, time_draft(T), true, &json!({}), &[]);
        run.on_tool_result("c2", CardMode::Always, event_draft(true), true, &json!({"title": "Sync", "start": T}), &[]);
        let snap = r.bus.snapshot("s").unwrap();
        let (time, event) = (snap.cards[0].id.clone(), snap.cards[1].id.clone());
        // A third card that merely mentions the event title is linked without bindings.
        let mail = CardDraft { kind: "tool.generic".into(), title: "mail".into(), data: json!({}), ..Default::default() };
        run.on_tool_result("c3", CardMode::Always, mail, true, &json!({}), &[event.clone()]);
        r.sink.0.lock().unwrap().clear();

        let changed = r.bus.edit(&time, &BTreeMap::from([("/iso".to_string(), json!("2026-11-28T15:00:00Z"))])).unwrap();
        assert_eq!(changed.len(), 3, "the edited card plus both downstream cards");
        let after = r.bus.snapshot("s").unwrap();
        let by = |id: &str| after.cards.iter().find(|c| c.id == id).unwrap().clone();
        assert_eq!(by(&event).data["args"]["start"], "2026-11-28T15:00:00Z", "bound field synced");
        assert!(!by(&event).stale && by(&event).rev == 2);
        assert!(by(&after.cards[2].id).stale, "the unbound dependant is only flagged");
        let reasons: Vec<String> = r.sink.named("card:upsert").iter().map(|e| e["reason"].as_str().unwrap().to_string()).collect();
        assert_eq!(reasons, ["edit", "sync", "stale"]);
        assert!(r.sink.named("card:upsert")[1]["origin"] == json!(time), "downstream events say which card caused them");

        // Marking it reviewed clears the flag; editing to the same value is a no-op and emits nothing.
        r.bus.clear_stale(&after.cards[2].id).unwrap();
        assert!(!r.bus.snapshot("s").unwrap().cards[2].stale);
        r.sink.0.lock().unwrap().clear();
        assert!(r.bus.edit(&time, &BTreeMap::from([("/iso".to_string(), json!("2026-11-28T15:00:00Z"))])).unwrap().is_empty());
        assert!(r.sink.0.lock().unwrap().is_empty());
    }

    #[test]
    fn read_file_then_code_diff_links_by_path_and_stays_unbound() {
        let r = rig();
        let mut run = run(&r);
        let read = CardDraft { kind: "file.read".into(), title: "src/lib.rs".into(), data: json!({"path": "src/lib.rs"}), exports: vec![Export { pointer: "/path".into(), value: "src/lib.rs".into() }], ..Default::default() };
        run.on_tool_result("c1", CardMode::OnConsume, read, true, &json!({"path": "src/lib.rs"}), &[]);
        let diff = CardDraft { kind: "code.diff".into(), title: "src/lib.rs".into(), data: json!({"path": "src/lib.rs"}), ..Default::default() };
        run.on_tool_result("c2", CardMode::Always, diff, true, &json!({"path": "src/lib.rs", "old_str": "a", "new_str": "b"}), &[]);
        let snap = r.bus.snapshot("s").unwrap();
        assert_eq!((snap.cards.len(), snap.edges.len()), (2, 1));
        assert!(snap.edges[0].bindings.is_empty(), "only draft.live_args create live bindings");
    }

    #[test]
    fn transitive_sources_materialize_together_and_unconsumed_ones_never_do() {
        let r = rig();
        let mut run = run(&r);
        run.on_tool_result("c0", CardMode::OnConsume, CardDraft { kind: "tool.generic".into(), title: "unrelated".into(), data: json!({}), exports: vec![Export { pointer: "/output".into(), value: "never used anywhere".into() }], ..Default::default() }, true, &json!({}), &[]);
        run.on_tool_result("c1", CardMode::OnConsume, time_draft(T), true, &json!({}), &[]);
        // B is a utility call that consumed A and exports something itself.
        let b = CardDraft { kind: "tool.generic".into(), title: "B".into(), data: json!({}), exports: vec![Export { pointer: "/output".into(), value: "derived-value-123".into() }], ..Default::default() };
        run.on_tool_result("c2", CardMode::OnConsume, b, true, &json!({"when": T}), &[]);
        assert!(r.bus.snapshot("s").unwrap().cards.is_empty(), "still nothing shown");
        run.on_tool_result("c3", CardMode::Always, event_draft(false), true, &json!({"note": "derived-value-123"}), &[]);
        let snap = r.bus.snapshot("s").unwrap();
        let titles: Vec<&str> = snap.cards.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Current time", "B", "Sync"], "A and B appear, the unrelated call does not");
        assert_eq!(snap.edges.len(), 2);
        assert!(snap.cards[0].compact && snap.cards[1].compact && !snap.cards[2].compact);
    }

    #[test]
    fn the_newest_source_wins_and_short_or_missing_matches_never_link() {
        let r = rig();
        let mut run = run(&r);
        run.on_tool_result("c1", CardMode::OnConsume, time_draft("2026-11-28T10:00:00Z"), true, &json!({}), &[]);
        run.on_tool_result("c2", CardMode::OnConsume, time_draft("2026-11-28T10:00:00Z"), true, &json!({}), &[]); // identical value
        run.on_tool_result("c3", CardMode::Always, event_draft(true), true, &json!({"start": "2026-11-28T10:00:00Z", "end": "ok"}), &[]);
        let snap = r.bus.snapshot("s").unwrap();
        assert_eq!(snap.cards.len(), 2, "only the newest identical source is used");
        assert_eq!(snap.cards[0].call_id.as_deref(), Some("c2"));
        // Short values such as "ok" are never matched.
        let short = CardDraft { kind: "tool.generic".into(), title: "s".into(), data: json!({}), exports: vec![Export { pointer: "/output".into(), value: "ok".into() }], ..Default::default() };
        run.on_tool_result("c4", CardMode::OnConsume, short, true, &json!({}), &[]);
        run.on_tool_result("c5", CardMode::Always, event_draft(false), true, &json!({"x": "ok"}), &[]);
        assert_eq!(r.bus.snapshot("s").unwrap().edges.len(), 1, "no edge for a 2-character match");
    }

    #[test]
    fn explicit_depends_on_links_to_existing_cards_and_is_stripped_from_the_arguments() {
        let (clean, ids) = split_depends_on(&json!({"title": "x", "depends_on": ["abc", "def"]}));
        assert_eq!(clean, json!({"title": "x"}));
        assert_eq!(ids, ["abc", "def"]);
        let (same, none) = split_depends_on(&json!({"depends_on": "not-an-array", "a": 1}));
        assert!(none.is_empty() && same["depends_on"] == "not-an-array", "malformed values are left for the tool to reject");

        let r = rig();
        let mut run1 = run(&r);
        run1.on_tool_result("c1", CardMode::Always, event_draft(false), true, &json!({"title": "first"}), &[]);
        let first = r.bus.snapshot("s").unwrap().cards[0].id.clone();
        // A later run (fresh CardRun) can still depend on a card from an earlier run.
        let mut run2 = run(&r);
        run2.on_tool_result("c2", CardMode::Always, event_draft(false), true, &json!({"title": "second"}), &[first.clone(), "no-such-card".into()]);
        let snap = r.bus.snapshot("s").unwrap();
        assert_eq!((snap.cards.len(), snap.edges.len()), (2, 1));
        assert_eq!(snap.edges[0].from, first);
    }

    #[test]
    fn failed_stateful_calls_show_an_error_card_and_failed_utilities_show_nothing() {
        let r = rig();
        let mut run = run(&r);
        run.on_tool_result("c1", CardMode::Always, event_draft(false), false, &json!({}), &[]);
        run.on_tool_result("c2", CardMode::OnConsume, time_draft(T), false, &json!({}), &[]);
        let snap = r.bus.snapshot("s").unwrap();
        assert_eq!(snap.cards.len(), 1);
        assert_eq!(snap.cards[0].status, CardStatus::Error);
    }

    #[test]
    fn edges_cannot_form_cycles_and_dismissing_a_card_removes_its_lines() {
        let r = rig();
        let mut run = run(&r);
        run.on_tool_result("c1", CardMode::Always, event_draft(false), true, &json!({"a": "1234"}), &[]);
        run.on_tool_result("c2", CardMode::Always, event_draft(false), true, &json!({}), &[r.bus.snapshot("s").unwrap().cards[0].id.clone()]);
        let snap = r.bus.snapshot("s").unwrap();
        let (a, b) = (snap.cards[0].id.clone(), snap.cards[1].id.clone());
        assert!(r.bus.add_edge(&b, &a, &[]).is_err(), "b -> a would close a loop");
        assert!(r.bus.add_edge(&a, &a, &[]).is_err(), "no self loops");
        assert!(r.bus.add_edge(&a, "ghost", &[]).is_err());
        r.sink.0.lock().unwrap().clear();
        r.bus.dismiss(&a).unwrap();
        let names: Vec<String> = r.sink.0.lock().unwrap().iter().map(|(n, _)| n.clone()).collect();
        assert_eq!(names, ["card:edge", "card:remove"]);
        let after = r.bus.snapshot("s").unwrap();
        assert_eq!((after.cards.len(), after.edges.len()), (1, 0), "edges cascade with their card");
        r.bus.clear("s").unwrap();
        assert!(r.bus.snapshot("s").unwrap().cards.is_empty());
        assert_eq!(r.sink.named("card:cleared").len(), 1);
    }
}
