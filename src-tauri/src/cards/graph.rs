//! Pure graph logic for the card DAG. Nothing here touches the database, the clock or the UI, so every rule
//! is covered by plain unit tests.

use super::Binding;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

// ------------------------------------------------------------------ JSON pointers (RFC 6901)

fn escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn unescape(token: &str) -> String {
    token.replace("~1", "/").replace("~0", "~")
}

/// Every string leaf of `v` with its JSON pointer, in document order. Used to find which earlier card a tool
/// argument was copied from.
pub fn string_leaves(v: &Value) -> Vec<(String, String)> {
    fn walk(v: &Value, ptr: &mut String, out: &mut Vec<(String, String)>) {
        match v {
            Value::String(s) => out.push((ptr.clone(), s.clone())),
            Value::Array(a) => {
                for (i, x) in a.iter().enumerate() {
                    let n = ptr.len();
                    ptr.push('/');
                    ptr.push_str(&i.to_string());
                    walk(x, ptr, out);
                    ptr.truncate(n);
                }
            }
            Value::Object(m) => {
                for (k, x) in m {
                    let n = ptr.len();
                    ptr.push('/');
                    ptr.push_str(&escape(k));
                    walk(x, ptr, out);
                    ptr.truncate(n);
                }
            }
            _ => {}
        }
    }
    let mut out = vec![];
    walk(v, &mut String::new(), &mut out);
    out
}

/// Sets the value at `ptr`, creating missing objects on the way. Returns whether anything changed.
/// Array elements can be replaced by index but never appended, so a typo cannot silently grow a list.
pub fn set_pointer(root: &mut Value, ptr: &str, new: Value) -> Result<bool, String> {
    if !ptr.starts_with('/') {
        return Err(format!("`{ptr}` is not a JSON pointer (it must start with `/`)"));
    }
    let tokens: Vec<String> = ptr[1..].split('/').map(unescape).collect();
    if tokens.iter().any(|t| t.is_empty()) {
        return Err(format!("`{ptr}` has an empty path segment"));
    }
    let mut cur = root;
    for (i, t) in tokens.iter().enumerate() {
        let last = i == tokens.len() - 1;
        if cur.is_null() {
            *cur = Value::Object(Map::new());
        }
        match cur {
            Value::Object(m) => {
                if last {
                    let changed = m.get(t) != Some(&new);
                    m.insert(t.clone(), new);
                    return Ok(changed);
                }
                cur = m.entry(t.clone()).or_insert(Value::Null);
            }
            Value::Array(a) => {
                let idx: usize = t.parse().map_err(|_| format!("`{t}` is not an array index in `{ptr}`"))?;
                let len = a.len();
                let slot = a.get_mut(idx).ok_or_else(|| format!("index {idx} is out of range (len {len}) in `{ptr}`"))?;
                if last {
                    let changed = *slot != new;
                    *slot = new;
                    return Ok(changed);
                }
                cur = slot;
            }
            _ => return Err(format!("`{ptr}` goes through a value that is not an object or array")),
        }
    }
    Ok(false)
}

// ------------------------------------------------------------------ cycles

/// Would adding the edge `from -> to` create a cycle (or a self loop)?
pub fn would_cycle(edges: &[(String, String)], from: &str, to: &str) -> bool {
    if from == to {
        return true;
    }
    // A cycle appears exactly when `from` is already reachable from `to`.
    let mut out: HashMap<&str, Vec<&str>> = HashMap::new();
    for (f, t) in edges {
        out.entry(f.as_str()).or_default().push(t.as_str());
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut q = VecDeque::from([to]);
    while let Some(n) = q.pop_front() {
        if n == from {
            return true;
        }
        if seen.insert(n) {
            q.extend(out.get(n).into_iter().flatten().copied());
        }
    }
    false
}

// ------------------------------------------------------------------ sync planning

#[derive(Debug, Clone)]
pub struct SyncEdge {
    pub from: String,
    pub to: String,
    pub bindings: Vec<Binding>,
}

/// What `plan_sync` decided for one downstream card.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedChange {
    pub id: String,
    /// `Some` when a bound field changed; the full new `data`.
    pub new_data: Option<Value>,
    /// The card now depends on something that changed and could not be synced automatically.
    pub stale: bool,
}

/// An upstream card (`origin`) changed. Decide, in dependency order, what happens to everything downstream:
///
/// * an edge **with** bindings copies the bound fields into the downstream card (it stays fresh, and its own
///   downstream cards are processed in turn);
/// * an edge **without** bindings only flags the downstream card `stale`;
/// * staleness is transitive: everything downstream of a stale card is stale too.
///
/// `data` holds the current data of every card involved, with the origin's edit already applied. Diamonds are
/// handled: a card is decided once, after all of its parents.
pub fn plan_sync(origin: &str, data: &HashMap<String, Value>, edges: &[SyncEdge]) -> Vec<PlannedChange> {
    let mut out_edges: HashMap<&str, Vec<&SyncEdge>> = HashMap::new();
    for e in edges {
        out_edges.entry(e.from.as_str()).or_default().push(e);
    }
    // Everything reachable from the origin.
    let mut reach: BTreeSet<&str> = BTreeSet::new();
    let mut q = VecDeque::from([origin]);
    while let Some(n) = q.pop_front() {
        for e in out_edges.get(n).into_iter().flatten() {
            if reach.insert(e.to.as_str()) {
                q.push_back(e.to.as_str());
            }
        }
    }
    reach.remove(origin);
    // Kahn order over the reachable sub-graph (edges from the origin or from inside it).
    let inside = |n: &str| n == origin || reach.contains(n);
    let mut indeg: HashMap<&str, usize> = reach.iter().map(|n| (*n, 0)).collect();
    for e in edges.iter().filter(|e| inside(&e.from) && reach.contains(e.to.as_str())) {
        *indeg.get_mut(e.to.as_str()).unwrap() += 1;
    }
    // The origin is never processed itself, so its edges are "already satisfied": release them up front.
    for e in out_edges.get(origin).into_iter().flatten() {
        if let Some(d) = indeg.get_mut(e.to.as_str()) {
            *d -= 1;
        }
    }
    let mut ready: BTreeSet<&str> = indeg.iter().filter(|(_, d)| **d == 0).map(|(n, _)| *n).collect();
    let mut order: Vec<&str> = vec![];
    while let Some(n) = ready.iter().next().copied() {
        ready.remove(n);
        order.push(n);
        for e in out_edges.get(n).into_iter().flatten() {
            if let Some(d) = indeg.get_mut(e.to.as_str()) {
                *d -= 1;
                if *d == 0 {
                    ready.insert(e.to.as_str());
                }
            }
        }
    }

    let mut cur: HashMap<String, Value> = data.clone();
    let (mut changed, mut stale): (HashSet<String>, HashSet<String>) = (HashSet::from([origin.to_string()]), HashSet::new());
    let mut result = vec![];
    for node in order {
        let (mut data_changed, mut is_stale) = (false, false);
        for e in edges.iter().filter(|e| e.to == node && inside(&e.from)) {
            if changed.contains(&e.from) {
                if e.bindings.is_empty() {
                    is_stale = true;
                } else {
                    for b in &e.bindings {
                        let Some(v) = cur.get(&e.from).and_then(|d| d.pointer(&b.from)).cloned() else { continue };
                        if let Some(target) = cur.get_mut(node) {
                            if set_pointer(target, &b.to, v).unwrap_or(false) {
                                data_changed = true;
                            }
                        }
                    }
                }
            }
            if stale.contains(&e.from) {
                is_stale = true;
            }
        }
        if data_changed {
            changed.insert(node.to_string());
        }
        if is_stale {
            stale.insert(node.to_string());
        }
        if data_changed || is_stale {
            result.push(PlannedChange { id: node.to_string(), new_data: data_changed.then(|| cur[node].clone()), stale: is_stale });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn b(from: &str, to: &str) -> Binding {
        Binding { from: from.into(), to: to.into() }
    }
    fn e(from: &str, to: &str, bindings: Vec<Binding>) -> SyncEdge {
        SyncEdge { from: from.into(), to: to.into(), bindings }
    }
    fn data(items: &[(&str, Value)]) -> HashMap<String, Value> {
        items.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    #[test]
    fn leaves_carry_escaped_pointers() {
        let v = json!({"a": "x", "b/c": ["y", {"d~e": "z"}], "n": 3});
        let l = string_leaves(&v);
        assert!(l.contains(&("/a".into(), "x".into())));
        assert!(l.contains(&("/b~1c/0".into(), "y".into())));
        assert!(l.contains(&("/b~1c/1/d~0e".into(), "z".into())));
        assert_eq!(l.len(), 3, "numbers are not leaves");
        // Every pointer resolves back to its value.
        for (p, s) in l {
            assert_eq!(v.pointer(&p).and_then(|x| x.as_str()), Some(s.as_str()));
        }
    }

    #[test]
    fn set_pointer_creates_objects_reports_change_and_guards_arrays() {
        let mut v = json!({"args": {"start": "a"}});
        assert_eq!(set_pointer(&mut v, "/args/start", json!("a")), Ok(false), "same value is not a change");
        assert_eq!(set_pointer(&mut v, "/args/start", json!("b")), Ok(true));
        assert_eq!(set_pointer(&mut v, "/new/deep/key", json!(1)), Ok(true));
        assert_eq!(v["new"]["deep"]["key"], 1);
        let mut arr = json!({"l": ["x", "y"]});
        assert_eq!(set_pointer(&mut arr, "/l/1", json!("z")), Ok(true));
        assert!(set_pointer(&mut arr, "/l/5", json!("z")).is_err(), "no silent append");
        assert!(set_pointer(&mut arr, "/l/x", json!("z")).is_err());
        assert!(set_pointer(&mut arr, "l", json!(1)).is_err());
        assert!(set_pointer(&mut arr, "/a//b", json!(1)).is_err());
        let mut scalar = json!({"s": "text"});
        assert!(set_pointer(&mut scalar, "/s/inner", json!(1)).is_err(), "cannot descend into a string");
    }

    #[test]
    fn cycles_are_detected_including_self_and_long_loops() {
        let edges = vec![("a".to_string(), "b".to_string()), ("b".to_string(), "c".to_string())];
        assert!(would_cycle(&edges, "c", "a"), "c -> a closes a -> b -> c");
        assert!(would_cycle(&edges, "b", "b"));
        assert!(!would_cycle(&edges, "a", "c"), "a shortcut is not a cycle");
        assert!(!would_cycle(&edges, "c", "d"));
        assert!(!would_cycle(&[], "x", "y"));
    }

    #[test]
    fn bound_edge_syncs_and_unbound_edge_marks_stale_transitively() {
        // time --(bound /iso -> /args/start)--> event --(unbound)--> mail --(bound, but event only went stale)--> send
        let d = data(&[
            ("time", json!({"iso": "10:00"})),
            ("event", json!({"args": {"start": "09:00"}})),
            ("mail", json!({"args": {}})),
            ("send", json!({"args": {}})),
        ]);
        let edges = vec![
            e("time", "event", vec![b("/iso", "/args/start")]),
            e("event", "mail", vec![]),
            e("mail", "send", vec![b("/args/x", "/args/y")]),
        ];
        let plan = plan_sync("time", &d, &edges);
        let by: HashMap<_, _> = plan.iter().map(|c| (c.id.as_str(), c)).collect();
        assert_eq!(by["event"].new_data.as_ref().unwrap()["args"]["start"], "10:00");
        assert!(!by["event"].stale, "a synced card is fresh");
        assert!(by["mail"].stale && by["mail"].new_data.is_none(), "event changed, mail has no binding -> stale");
        assert!(by["send"].stale, "staleness is transitive");
    }

    #[test]
    fn unchanged_bound_value_and_unrelated_cards_produce_no_changes() {
        let d = data(&[("a", json!({"v": "same"})), ("b", json!({"args": {"v": "same"}})), ("z", json!({}))]);
        let edges = vec![e("a", "b", vec![b("/v", "/args/v")])];
        assert!(plan_sync("a", &d, &edges).is_empty(), "nothing differs, nothing to do");
        assert!(plan_sync("z", &d, &edges).is_empty(), "z has no downstream cards");
    }

    #[test]
    fn diamonds_are_decided_once_after_all_parents() {
        //      /-> b (bound) -\
        //     a                d
        //      \-> c (unbound)/
        let d = data(&[("a", json!({"v": 2})), ("b", json!({"w": 0})), ("c", json!({})), ("d", json!({"x": 0}))]);
        let edges = vec![
            e("a", "b", vec![b("/v", "/w")]),
            e("a", "c", vec![]),
            e("b", "d", vec![b("/w", "/x")]),
            e("c", "d", vec![]),
        ];
        let plan = plan_sync("a", &d, &edges);
        assert_eq!(plan.iter().filter(|c| c.id == "d").count(), 1, "d appears once");
        let dd = plan.iter().find(|c| c.id == "d").unwrap();
        assert_eq!(dd.new_data.as_ref().unwrap()["x"], 2, "bound parent still synced");
        assert!(dd.stale, "unbound parent still flags it");
        let pos = |id: &str| plan.iter().position(|c| c.id == id).unwrap();
        assert!(pos("b") < pos("d") && pos("c") < pos("d"), "parents before children");
    }

    #[test]
    fn a_corrupt_cycle_in_storage_terminates() {
        let d = data(&[("a", json!({"v": 1})), ("b", json!({})), ("c", json!({}))]);
        let edges = vec![e("a", "b", vec![]), e("b", "c", vec![]), e("c", "b", vec![])];
        let plan = plan_sync("a", &d, &edges); // must not hang
        assert!(plan.iter().any(|c| c.id == "b") || plan.is_empty());
    }
}
