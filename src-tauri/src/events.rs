//! Backend -> UI events. The router and agent only know this trait; Tauri wires it to `emit`.

use serde_json::Value;
use std::sync::Mutex;

pub trait EventSink: Send + Sync {
    fn emit(&self, event: &str, payload: Value);
}

pub struct NullSink;
impl EventSink for NullSink {
    fn emit(&self, _event: &str, _payload: Value) {}
}

/// Records events for unit tests.
#[derive(Default)]
pub struct CollectSink(pub Mutex<Vec<(String, Value)>>);

impl EventSink for CollectSink {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

impl CollectSink {
    pub fn named(&self, event: &str) -> Vec<Value> {
        self.0.lock().unwrap().iter().filter(|(n, _)| n == event).map(|(_, v)| v.clone()).collect()
    }
}
