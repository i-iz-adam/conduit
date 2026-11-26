//! Incremental Server-Sent-Events decoder. Chunk boundaries from the network can fall anywhere
//! (mid-line, mid-UTF-8 sequence), so we buffer raw bytes and only decode complete lines.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

#[derive(Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
    event: Option<String>,
    data: Vec<String>,
}

impl SseDecoder {
    pub fn new() -> Self { Self::default() }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop(); // '\n'
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line).into_owned();
            if line.is_empty() {
                if !self.data.is_empty() || self.event.is_some() {
                    out.push(SseEvent { event: self.event.take(), data: self.data.drain(..).collect::<Vec<_>>().join("\n") });
                }
            } else if line.starts_with(':') {
                // comment / keep-alive
            } else if let Some(v) = line.strip_prefix("data:") {
                self.data.push(v.strip_prefix(' ').unwrap_or(v).to_string());
            } else if let Some(v) = line.strip_prefix("event:") {
                self.event = Some(v.trim().to_string());
            }
        }
        out
    }

    /// Flushes an event the server never terminated with a blank line.
    pub fn finish(&mut self) -> Option<SseEvent> {
        if self.data.is_empty() && self.event.is_none() {
            return None;
        }
        Some(SseEvent { event: self.event.take(), data: self.data.drain(..).collect::<Vec<_>>().join("\n") })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_events_across_arbitrary_chunk_boundaries() {
        let raw = "event: a\ndata: {\"x\":1}\n\n: ping\n\ndata: one\ndata: two\n\ndata: [DONE]\n\n";
        for size in [1, 2, 3, 7, 1000] {
            let mut d = SseDecoder::new();
            let mut got = vec![];
            for c in raw.as_bytes().chunks(size) {
                got.extend(d.push(c));
            }
            assert_eq!(got.len(), 3, "chunk size {size}");
            assert_eq!(got[0], SseEvent { event: Some("a".into()), data: "{\"x\":1}".into() });
            assert_eq!(got[1].data, "one\ntwo");
            assert_eq!(got[2].data, "[DONE]");
        }
    }

    #[test]
    fn handles_crlf_and_multibyte_split_mid_character() {
        let raw = "data: héllo €\r\n\r\n".as_bytes().to_vec();
        let mut d = SseDecoder::new();
        let mut got = vec![];
        for b in raw.chunks(1) {
            got.extend(d.push(b));
        }
        assert_eq!(got[0].data, "héllo €");
    }

    #[test]
    fn finish_flushes_unterminated_event() {
        let mut d = SseDecoder::new();
        assert!(d.push(b"data: tail\n").is_empty());
        assert_eq!(d.finish().unwrap().data, "tail");
        assert!(d.finish().is_none());
    }
}
