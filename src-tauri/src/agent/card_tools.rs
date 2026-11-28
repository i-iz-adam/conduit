//! `draft_event`: the reference implementation of a card-producing tool. Copy this file when adding a new one.
//!
//! The three things a card tool decides:
//!  1. `card_mode()`  - `Always` here: a draft is something the person should see and edit.
//!  2. `card()`       - the registry `kind` (`calendar.event`), a title, `data`, and `live_args`.
//!  3. `live_args`    - argument pointers that stay bound to the upstream card that supplied them. Because
//!                      `start` is live, `current_time -> draft_event` draws a line, and editing the time
//!                      card rewrites `data.args.start` here (and flags anything further downstream).
//!
//! The tool itself has no side effects, so it is `ToolRisk::Read`: nothing is created or sent anywhere. The
//! Google Calendar connector (self-dev Issue #5) keeps this card kind and adds the real `create_event` write.

use super::{Preview, Tool, ToolContext, ToolError};
use crate::cards::{CardDraft, CardInput, CardMode};
use crate::router::types::ToolSpec;
use async_trait::async_trait;
use serde_json::{json, Value};

pub struct DraftEvent;

fn text<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

#[async_trait]
impl Tool for DraftEvent {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "draft_event".into(),
            description: "Show a calendar event draft card on the Workbench for the user to review and edit. Nothing is created or sent. \
                          Pass `start` as an ISO-8601 time, for example the exact output of current_time."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string"},
                    "start": {"type": "string", "description": "ISO-8601 start time"},
                    "end": {"type": "string", "description": "optional ISO-8601 end time"},
                    "attendees": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["title", "start"]
            }),
        }
    }

    fn prepare(&self, args: &Value, _ctx: &ToolContext) -> Result<Preview, ToolError> {
        let title = text(args, "title").ok_or_else(|| ToolError("missing `title`".into()))?;
        text(args, "start").ok_or_else(|| ToolError("missing `start`".into()))?;
        Ok(Preview { summary: title.to_string(), detail: Value::Null })
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<String, ToolError> {
        let (title, start) = (text(&args, "title").unwrap_or(""), text(&args, "start").unwrap_or(""));
        Ok(format!("Drafted \"{title}\" at {start}. It is on the Workbench for the user to review and edit; nothing was created or sent."))
    }

    fn card_mode(&self) -> CardMode {
        CardMode::Always
    }

    fn card(&self, i: &CardInput<'_>) -> CardDraft {
        CardDraft {
            kind: "calendar.event".into(),
            title: text(i.args, "title").unwrap_or("Event draft").to_string(),
            // `data.args` (filled in by the engine from the call arguments) holds the editable fields.
            data: json!({}),
            live_args: vec!["/start".into(), "/end".into()],
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_title_and_start() {
        let ctx = ToolContext::default();
        assert!(DraftEvent.prepare(&json!({"title": "x"}), &ctx).is_err());
        assert!(DraftEvent.prepare(&json!({"title": " ", "start": "t"}), &ctx).is_err());
        assert!(DraftEvent.prepare(&json!({"title": "Sync", "start": "2026-11-28T10:00:00Z"}), &ctx).is_ok());
    }

    #[tokio::test]
    async fn is_a_stateful_card_tool_without_side_effects() {
        assert_eq!(DraftEvent.card_mode(), CardMode::Always);
        assert_eq!(DraftEvent.risk(), super::super::ToolRisk::Read, "nothing leaves the machine");
        let out = DraftEvent.execute(json!({"title": "Sync", "start": "T"}), &ToolContext::default()).await.unwrap();
        assert!(out.contains("nothing was created"));
    }

    // ---- end to end through the real agent loop, card engine and database ------------------------------------

    use crate::agent::{run_agent, AgentConfig, SingleProviderBackend, ToolRegistry};
    use crate::cards::{CardBus, CardScope, Export};
    use crate::db::Database;
    use crate::events::CollectSink;
    use crate::router::providers::mock::{MockProvider, MockStep};
    use crate::router::types::ChatMessage;
    use std::sync::Arc;

    /// Deterministic stand-in for `current_time` so the script can pass its exact output on.
    struct FixedClock;
    #[async_trait]
    impl Tool for FixedClock {
        fn spec(&self) -> ToolSpec {
            ToolSpec { name: "fixed_clock".into(), description: "t".into(), parameters: json!({"type":"object","properties":{}}) }
        }
        async fn execute(&self, _a: Value, _c: &ToolContext) -> Result<String, ToolError> {
            Ok("2026-11-28T10:00:00Z".into())
        }
        fn card_mode(&self) -> CardMode {
            CardMode::OnConsume
        }
        fn card(&self, i: &CardInput<'_>) -> CardDraft {
            CardDraft { kind: "tool.current_time".into(), title: "Clock".into(), data: json!({"iso": i.output}), exports: vec![Export { pointer: "/iso".into(), value: i.output.into() }], ..Default::default() }
        }
    }

    fn engine() -> (Arc<CardBus>, Arc<CollectSink>) {
        let sink = Arc::new(CollectSink::default());
        (Arc::new(CardBus::new(Arc::new(Database::open_in_memory().unwrap()), sink.clone())), sink)
    }

    async fn drive(steps: Vec<MockStep>, bus: &Arc<CardBus>) {
        let mut reg = ToolRegistry::new();
        reg.register(Arc::new(FixedClock));
        reg.register(Arc::new(DraftEvent));
        let cfg = AgentConfig { cards: Some(CardScope { bus: bus.clone(), session_id: "s".into() }), ..Default::default() };
        let ctx = ToolContext { run_id: Some("r".into()), ..Default::default() };
        run_agent(&SingleProviderBackend(Arc::new(MockProvider::scripted(steps))), &reg, &cfg, vec![ChatMessage::user("go")], &ctx, &|_| {}).await.unwrap();
    }

    #[tokio::test]
    async fn clock_then_draft_event_materializes_both_cards_linked_and_live() {
        let (bus, sink) = engine();
        drive(
            vec![
                MockStep::Calls("".into(), vec![("fixed_clock".into(), json!({}))]),
                MockStep::Calls("".into(), vec![("draft_event".into(), json!({"title": "Sync", "start": "2026-11-28T10:00:00Z"}))]),
                MockStep::Text("done".into()),
            ],
            &bus,
        )
        .await;
        let snap = bus.snapshot("s").unwrap();
        assert_eq!(snap.cards.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>(), ["tool.current_time", "calendar.event"]);
        assert!(snap.cards[0].compact && !snap.cards[1].compact);
        assert_eq!(snap.edges.len(), 1);
        assert_eq!(snap.edges[0].bindings.len(), 1, "start is a live arg, so the edge is bound");
        assert_eq!(sink.named("card:edge").len(), 1);

        // The user edits the time on the source card; the event follows.
        let patch = std::collections::BTreeMap::from([("/iso".to_string(), json!("2026-11-28T16:30:00Z"))]);
        bus.edit(&snap.cards[0].id, &patch).unwrap();
        assert_eq!(bus.snapshot("s").unwrap().cards[1].data["args"]["start"], "2026-11-28T16:30:00Z");
    }

    #[tokio::test]
    async fn a_clock_nobody_uses_and_a_rejected_draft_leave_no_cards() {
        let (bus, sink) = engine();
        drive(
            vec![
                MockStep::Calls("".into(), vec![("fixed_clock".into(), json!({})), ("draft_event".into(), json!({"title": "no start"}))]),
                MockStep::Text("done".into()),
            ],
            &bus,
        )
        .await;
        assert!(bus.snapshot("s").unwrap().cards.is_empty(), "invalid arguments never ran, so no card");
        assert!(sink.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_model_can_declare_depends_on_and_the_tool_never_sees_it() {
        let (bus, _sink) = engine();
        drive(
            vec![
                MockStep::Calls("".into(), vec![("draft_event".into(), json!({"title": "one", "start": "2026-01-01T09:00:00Z"}))]),
                MockStep::Text("ok".into()),
            ],
            &bus,
        )
        .await;
        let first = bus.snapshot("s").unwrap().cards[0].id.clone();
        drive(
            vec![
                MockStep::Calls("".into(), vec![("draft_event".into(), json!({"title": "two", "start": "2026-01-02T09:00:00Z", "depends_on": [first.clone()]}))]),
                MockStep::Text("ok".into()),
            ],
            &bus,
        )
        .await;
        let snap = bus.snapshot("s").unwrap();
        assert_eq!((snap.cards.len(), snap.edges.len()), (2, 1));
        assert_eq!(snap.edges[0].from, first);
        assert!(snap.cards[1].data["args"].get("depends_on").is_none(), "stripped before the card was built");
    }
}
