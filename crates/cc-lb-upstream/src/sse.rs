//! Incremental WHATWG Server-Sent Events byte decoder.
//!
//! Implements the parsing rules of the HTML Living Standard §9.2.5 (stream
//! interpretation) and §9.2.6 (event dispatch) over raw bytes. Every yielded
//! block keeps its exact raw bytes, so concatenating all [`SseBlock::raw`]
//! values plus [`SseDecoder::finish`] reproduces the input byte-for-byte.

use std::ops::Range;

use bytes::{Bytes, BytesMut};

use crate::SseEvent;

const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// Why a terminated SSE block did not dispatch an event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NonDispatchKind {
    /// The block contained at least one comment line (`:` prefix).
    Comment,
    /// The block contained no fields at all.
    Blank,
    /// The block contained fields (for example `event`, `id`, `retry`) but no `data`.
    FieldsWithoutData,
}

/// A terminated SSE block that does not dispatch an event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NonDispatchBlock {
    raw: Bytes,
    kind: NonDispatchKind,
}

impl NonDispatchBlock {
    /// Exact raw bytes of the block, including its terminating blank line.
    pub fn raw(&self) -> &Bytes {
        &self.raw
    }

    /// Classification of the block.
    pub fn kind(&self) -> NonDispatchKind {
        self.kind
    }
}

/// A dispatched SSE event. Only [`SseDecoder`] can construct one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SseFrame {
    raw: Bytes,
    event_type: Option<Bytes>,
    data: Bytes,
    last_event_id: Option<Bytes>,
}

impl SseFrame {
    /// Exact raw bytes of the block, including its terminating blank line.
    pub fn raw(&self) -> &Bytes {
        &self.raw
    }

    /// Value of the last `event:` field, if any.
    pub fn event_type(&self) -> Option<&[u8]> {
        self.event_type.as_deref()
    }

    /// Joined `data:` payload (lines separated by `\n`, no trailing newline).
    pub fn data(&self) -> &Bytes {
        &self.data
    }

    /// Value of the last valid `id:` field in this block, if any.
    pub fn last_event_id(&self) -> Option<&[u8]> {
        self.last_event_id.as_deref()
    }

    /// Converts this frame into the plugin-facing [`SseEvent`].
    ///
    /// # Errors
    ///
    /// Returns [`NonUtf8EventName`] when the event name is not valid UTF-8.
    pub fn to_plugin_event(&self) -> Result<SseEvent, NonUtf8EventName> {
        let event = match &self.event_type {
            Some(name) => std::str::from_utf8(name)
                .map_err(|_| NonUtf8EventName)?
                .to_owned(),
            None => String::new(),
        };
        Ok(SseEvent {
            event,
            data: self.data.clone(),
        })
    }
}

/// One terminated SSE block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SseBlock {
    /// A block that dispatches an event.
    Event(SseFrame),
    /// A block that does not dispatch an event.
    NonDispatch(NonDispatchBlock),
}

impl SseBlock {
    /// Exact raw bytes of the block.
    pub fn raw(&self) -> &Bytes {
        match self {
            Self::Event(frame) => frame.raw(),
            Self::NonDispatch(block) => block.raw(),
        }
    }
}

/// SSE decoding failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SseDecodeError {
    /// The incomplete pending block grew beyond the configured budget.
    #[error("incomplete SSE block exceeded budget ({len} > {max} bytes)")]
    BlockTooLarge {
        /// Pending byte count.
        len: usize,
        /// Configured maximum.
        max: usize,
    },
}

/// The SSE event name is not valid UTF-8.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("SSE event name is not valid UTF-8")]
pub struct NonUtf8EventName;

/// Incremental, byte-preserving SSE decoder.
#[derive(Debug)]
pub struct SseDecoder {
    pending: BytesMut,
    max_block_bytes: usize,
    /// Start of the next unparsed line inside `pending`.
    scan_from: usize,
    /// End of the pending bytes already searched for a line terminator, so a
    /// long line is not searched again with every chunk.
    searched_to: usize,
    /// Stream start not yet checked for a UTF-8 BOM.
    bom_pending: bool,
    /// Previous block ended with a lone `\r` at chunk end; absorb a following `\n`.
    swallow_lf: bool,
    /// A swallowed `\n` from a split CRLF block terminator is sitting at the
    /// start of `pending` and has not yet been merged into a subsequent block.
    swallowed_lf_pending: bool,
    data_ranges: Vec<Range<usize>>,
    event_type: Option<Range<usize>>,
    last_event_id: Option<Range<usize>>,
    saw_comment: bool,
    saw_non_data_field: bool,
}

impl SseDecoder {
    /// Creates a decoder whose incomplete block may hold at most `max_block_bytes`.
    pub fn new(max_block_bytes: usize) -> Self {
        Self {
            pending: BytesMut::new(),
            max_block_bytes,
            scan_from: 0,
            searched_to: 0,
            bom_pending: true,
            swallow_lf: false,
            swallowed_lf_pending: false,
            data_ranges: Vec::new(),
            event_type: None,
            last_event_id: None,
            saw_comment: false,
            saw_non_data_field: false,
        }
    }

    /// Appends raw bytes received from the stream.
    pub fn push(&mut self, chunk: &[u8]) {
        self.pending.extend_from_slice(chunk);
    }

    /// Returns the next terminated block, or `None` when more bytes are needed.
    ///
    /// # Errors
    ///
    /// Returns [`SseDecodeError::BlockTooLarge`] when no complete block is
    /// available and the pending bytes exceed the budget.
    pub fn next_block(&mut self) -> Result<Option<SseBlock>, SseDecodeError> {
        if self.bom_pending {
            let len = self.pending.len().min(UTF8_BOM.len());
            let head = self.pending.get(..len).unwrap_or(&[]);
            if head.is_empty() {
                return Ok(None);
            }
            if head == UTF8_BOM.get(..len).unwrap_or(&[]) {
                if len < UTF8_BOM.len() {
                    return self.need_more();
                }
                self.scan_from = UTF8_BOM.len();
            }
            self.bom_pending = false;
        }
        loop {
            if self.swallow_lf {
                match self.pending.get(self.scan_from) {
                    None => return Ok(None),
                    Some(b'\n') => {
                        self.scan_from += 1;
                        self.swallowed_lf_pending = true;
                    }
                    Some(_) => {}
                }
                self.swallow_lf = false;
            }
            let search_from = self.scan_from.max(self.searched_to);
            let rest = self.pending.get(search_from..).unwrap_or(&[]);
            let Some(offset) = rest.iter().position(|b| matches!(b, b'\r' | b'\n')) else {
                self.searched_to = self.pending.len();
                return self.need_more();
            };
            let line_end = search_from + offset;
            self.searched_to = line_end;
            let line_empty = line_end == self.scan_from;
            let next = match self.pending.get(line_end) {
                Some(b'\r') => match self.pending.get(line_end + 1) {
                    Some(b'\n') => line_end + 2,
                    Some(_) => line_end + 1,
                    None if line_empty => {
                        self.swallow_lf = true;
                        line_end + 1
                    }
                    None => return self.need_more(),
                },
                _ => line_end + 1,
            };
            if line_empty {
                return Ok(Some(self.dispatch(next)));
            }
            self.parse_line(self.scan_from..line_end);
            self.scan_from = next;
        }
    }

    fn need_more(&self) -> Result<Option<SseBlock>, SseDecodeError> {
        if self.pending.len() > self.max_block_bytes {
            return Err(SseDecodeError::BlockTooLarge {
                len: self.pending.len(),
                max: self.max_block_bytes,
            });
        }
        Ok(None)
    }

    fn parse_line(&mut self, line: Range<usize>) {
        let bytes = self.pending.get(line.clone()).unwrap_or(&[]);
        let (field, mut value) = match bytes.iter().position(|&b| b == b':') {
            Some(0) => {
                self.saw_comment = true;
                return;
            }
            Some(colon) => (
                line.start..line.start + colon,
                line.start + colon + 1..line.end,
            ),
            None => (line.clone(), line.end..line.end),
        };
        if self.pending.get(value.start) == Some(&b' ') && value.start < value.end {
            value.start += 1;
        }
        match self.pending.get(field).unwrap_or(&[]) {
            b"data" => self.data_ranges.push(value),
            b"event" => {
                self.event_type = Some(value);
                self.saw_non_data_field = true;
            }
            b"id" => {
                let has_nul = self.pending.get(value.clone()).unwrap_or(&[]).contains(&0);
                if !has_nul {
                    self.last_event_id = Some(value);
                }
                self.saw_non_data_field = true;
            }
            _ => self.saw_non_data_field = true,
        }
    }

    fn dispatch(&mut self, block_end: usize) -> SseBlock {
        let raw = self.pending.split_to(block_end).freeze();
        self.scan_from = 0;
        self.searched_to = 0;
        self.swallowed_lf_pending = false;
        let event_type = self.event_type.take();
        let last_event_id = self.last_event_id.take();
        let saw_comment = std::mem::take(&mut self.saw_comment);
        let saw_non_data_field = std::mem::take(&mut self.saw_non_data_field);

        if self.data_ranges.is_empty() {
            let kind = if saw_comment {
                NonDispatchKind::Comment
            } else if saw_non_data_field {
                NonDispatchKind::FieldsWithoutData
            } else {
                NonDispatchKind::Blank
            };
            return SseBlock::NonDispatch(NonDispatchBlock { raw, kind });
        }
        let data = match self.data_ranges.as_slice() {
            [single] => raw.slice(single.clone()),
            ranges => {
                let total = ranges.iter().map(|r| r.len()).sum::<usize>() + ranges.len() - 1;
                let mut joined = Vec::with_capacity(total);
                for (i, range) in ranges.iter().enumerate() {
                    if i > 0 {
                        joined.push(b'\n');
                    }
                    joined.extend_from_slice(raw.get(range.clone()).unwrap_or(&[]));
                }
                Bytes::from(joined)
            }
        };
        self.data_ranges.clear();
        SseBlock::Event(SseFrame {
            event_type: event_type.map(|r| raw.slice(r)),
            last_event_id: last_event_id.map(|r| raw.slice(r)),
            data,
            raw,
        })
    }

    /// Bytes received but not yet yielded as a terminated block.
    pub fn pending(&self) -> &[u8] {
        &self.pending
    }

    /// Number of pending bytes.
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Whether the pending bytes are empty or consist only of line terminators.
    pub fn is_pending_blank(&self) -> bool {
        self.pending.iter().all(|b| matches!(b, b'\r' | b'\n'))
    }

    /// Returns the trailing `\n` swallowed from a chunk-split CRLF block
    /// terminator at EOF, if that single byte is all that remains pending.
    pub fn take_swallowed_lf_tail(&mut self) -> Option<Bytes> {
        if self.swallowed_lf_pending && self.pending.as_ref() == b"\n" {
            self.pending.clear();
            self.scan_from = 0;
            self.searched_to = 0;
            self.swallowed_lf_pending = false;
            Some(Bytes::from_static(b"\n"))
        } else {
            None
        }
    }

    /// Discards pending bytes and per-block parse state.
    ///
    /// BOM detection is not re-armed once the stream has started.
    pub fn clear(&mut self) {
        self.pending.clear();
        self.scan_from = 0;
        self.searched_to = 0;
        self.swallow_lf = false;
        self.swallowed_lf_pending = false;
        self.data_ranges.clear();
        self.event_type = None;
        self.last_event_id = None;
        self.saw_comment = false;
        self.saw_non_data_field = false;
    }

    /// Ends the stream, returning any unterminated tail without dispatching it.
    pub fn finish(self) -> Option<Bytes> {
        if self.pending.is_empty() {
            None
        } else {
            Some(self.pending.freeze())
        }
    }

    /// Releases oversized buffer capacity after large blocks have drained.
    ///
    /// Byte ranges into `pending` stay valid because contents are preserved.
    pub fn trim_capacity(&mut self, max_retained: usize, small_event_fraction: usize) {
        let capacity = self.pending.capacity();
        if capacity <= max_retained {
            return;
        }
        if self.pending.is_empty() {
            self.pending = BytesMut::new();
        } else if self.pending.len().saturating_mul(small_event_fraction) <= capacity {
            let mut fresh = BytesMut::with_capacity(self.pending.len());
            fresh.extend_from_slice(&self.pending);
            self.pending = fresh;
        }
    }
}

/// Decodes a complete byte buffer, returning all terminated blocks and the
/// unterminated tail (if any).
pub fn decode_sse_blocks(input: &[u8]) -> (Vec<SseBlock>, Option<Bytes>) {
    let mut decoder = SseDecoder::new(usize::MAX);
    decoder.push(input);
    let mut blocks = Vec::new();
    while let Ok(Some(block)) = decoder.next_block() {
        blocks.push(block);
    }
    (blocks, decoder.finish())
}

/// Decodes a complete byte buffer, returning only dispatched SSE events and
/// discarding non-dispatch blocks incrementally without buffering them.
pub fn decode_sse_events(input: &[u8]) -> (Vec<SseFrame>, Option<Bytes>) {
    let mut decoder = SseDecoder::new(usize::MAX);
    decoder.push(input);
    let mut events = Vec::new();
    while let Ok(Some(block)) = decoder.next_block() {
        if let SseBlock::Event(frame) = block {
            events.push(frame);
        }
    }
    (events, decoder.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn single(input: &[u8]) -> SseBlock {
        let (blocks, tail) = decode_sse_blocks(input);
        assert_eq!(tail, None, "unexpected tail for {input:?}");
        assert_eq!(blocks.len(), 1, "blocks for {input:?}: {blocks:?}");
        blocks.into_iter().next().expect("one block")
    }

    fn event(input: &[u8]) -> SseFrame {
        match single(input) {
            SseBlock::Event(frame) => frame,
            other => panic!("expected event for {input:?}, got {other:?}"),
        }
    }

    fn non_dispatch(input: &[u8]) -> NonDispatchKind {
        match single(input) {
            SseBlock::NonDispatch(block) => {
                assert_eq!(block.raw().as_ref(), input);
                block.kind()
            }
            other => panic!("expected non-dispatch for {input:?}, got {other:?}"),
        }
    }

    #[test]
    fn non_dispatch_blocks() {
        assert_eq!(non_dispatch(b": keep-alive\n\n"), NonDispatchKind::Comment);
        assert_eq!(non_dispatch(b":\n\n"), NonDispatchKind::Comment);
        assert_eq!(non_dispatch(b"\n"), NonDispatchKind::Blank);
        assert_eq!(
            non_dispatch(b"event: ping\n\n"),
            NonDispatchKind::FieldsWithoutData
        );
        assert_eq!(
            non_dispatch(b"id: 1\nretry: 1000\n\n"),
            NonDispatchKind::FieldsWithoutData
        );
        let (blocks, tail) = decode_sse_blocks(b"\n\n");
        assert_eq!(tail, None);
        assert_eq!(blocks.len(), 2);
        assert!(blocks.iter().all(|b| matches!(b, SseBlock::NonDispatch(_))));
    }

    #[test]
    fn empty_data_dispatches() {
        assert_eq!(event(b"data:\n\n").data().as_ref(), b"");
        assert_eq!(event(b"data: \n\n").data().as_ref(), b"");
        assert_eq!(event(b"data\n\n").data().as_ref(), b"");
    }

    #[test]
    fn multi_line_data_and_space_stripping() {
        let frame = event(b"data:  a\ndata: b\n\n");
        assert_eq!(frame.data().as_ref(), b" a\nb");
        assert_eq!(frame.event_type(), None);
    }

    #[test]
    fn last_event_name_wins_and_ids() {
        let frame = event(b"event: a\nevent: b\nid: 7\ndata: x\n\n");
        assert_eq!(frame.event_type(), Some(&b"b"[..]));
        assert_eq!(frame.last_event_id(), Some(&b"7"[..]));
        let plugin = frame.to_plugin_event().expect("utf8");
        assert_eq!(plugin.event, "b");
        assert_eq!(plugin.data.as_ref(), b"x");
        assert_eq!(event(b"id: a\0b\ndata: x\n\n").last_event_id(), None);
        assert_eq!(
            event(b"event: \xff\ndata: x\n\n").to_plugin_event(),
            Err(NonUtf8EventName)
        );
    }

    #[test]
    fn line_endings() {
        for input in [
            &b"data: x\n\n"[..],
            b"data: x\r\n\r\n",
            b"data: x\r\r",
            b"data: x\n\r\n",
            b"data: x\r\n\n",
        ] {
            let frame = event(input);
            assert_eq!(frame.data().as_ref(), b"x", "{input:?}");
            assert_eq!(frame.raw().as_ref(), input);
        }
    }

    #[test]
    fn lone_cr_at_chunk_end_waits_or_dispatches() {
        let mut decoder = SseDecoder::new(usize::MAX);
        decoder.push(b"data: x\r");
        assert_eq!(decoder.next_block(), Ok(None));
        decoder.push(b"\n\r");
        let Ok(Some(SseBlock::Event(frame))) = decoder.next_block() else {
            panic!("expected event");
        };
        assert_eq!(frame.raw().as_ref(), b"data: x\r\n\r");
        decoder.push(b"\n");
        assert_eq!(decoder.next_block(), Ok(None));
        assert!(decoder.is_pending_blank());
        assert_eq!(decoder.finish().as_deref(), Some(&b"\n"[..]));
    }

    #[test]
    fn bom_stripped_raw_preserved() {
        let input = b"\xEF\xBB\xBFdata: x\n\n";
        let frame = event(input);
        assert_eq!(frame.data().as_ref(), b"x");
        assert_eq!(frame.raw().as_ref(), input);

        let mut decoder = SseDecoder::new(usize::MAX);
        decoder.push(b"\xEF\xBB");
        assert_eq!(decoder.next_block(), Ok(None));
        decoder.push(b"\xBFevent: e\ndata: y\n\n\xEF\xBB\xBFdata: z\n\n");
        let Ok(Some(SseBlock::Event(first))) = decoder.next_block() else {
            panic!("expected event");
        };
        assert_eq!(first.event_type(), Some(&b"e"[..]));
        // A BOM is only stripped at stream start.
        let Ok(Some(SseBlock::NonDispatch(second))) = decoder.next_block() else {
            panic!("expected non-dispatch");
        };
        assert_eq!(second.kind(), NonDispatchKind::FieldsWithoutData);
    }

    #[test]
    fn budget_exceeded() {
        let mut decoder = SseDecoder::new(8);
        decoder.push(b"data: 0123456789");
        assert_eq!(
            decoder.next_block(),
            Err(SseDecodeError::BlockTooLarge { len: 16, max: 8 })
        );
    }

    #[test]
    fn finish_returns_tail_without_dispatch() {
        let (blocks, tail) = decode_sse_blocks(b"data: a\n\ndata: b\n");
        assert_eq!(blocks.len(), 1);
        assert_eq!(tail.as_deref(), Some(&b"data: b\n"[..]));
    }

    #[test]
    fn trim_capacity_releases_buffer() {
        let mut decoder = SseDecoder::new(usize::MAX);
        decoder.push(&[b'a'; 4096]);
        decoder.push(b"\n\n");
        assert!(matches!(decoder.next_block(), Ok(Some(_))));
        decoder.trim_capacity(1024, 8);
        assert!(decoder.pending.capacity() <= 1024);
    }

    const CORPUS: &[u8] = b"\xEF\xBB\xBF: hello\n\nevent: message_start\ndata: {\"a\":1}\n\n\
data:\r\n\r\ndata: one\rdata:  two\r\rid: 3\nretry: 10\n\n\
event: a\r\nevent: b\r\ndata: x\r\n\n: c\r\n\r\ndata: y\n\r\ndata: tail";

    type Summary = (bool, Option<Vec<u8>>, Vec<u8>);

    fn summarize(chunks: &[&[u8]]) -> (Vec<Summary>, Vec<u8>) {
        let mut decoder = SseDecoder::new(usize::MAX);
        let mut summary = Vec::new();
        let mut raw = Vec::new();
        for chunk in chunks {
            decoder.push(chunk);
            while let Some(block) = decoder.next_block().expect("within budget") {
                raw.extend_from_slice(block.raw());
                summary.push(match &block {
                    SseBlock::Event(f) => {
                        (true, f.event_type().map(<[u8]>::to_vec), f.data().to_vec())
                    }
                    SseBlock::NonDispatch(_) => (false, None, Vec::new()),
                });
            }
        }
        if let Some(tail) = decoder.finish() {
            raw.extend_from_slice(&tail);
        }
        (summary, raw)
    }

    #[test]
    fn every_split_of_each_line_ending_gives_the_same_events() {
        for ending in ["\n", "\r", "\r\n"] {
            let input = "event: a\ndata: one\ndata: two\n\n: c\n\ndata: three\n\ndata: tail"
                .replace('\n', ending);
            let input = input.as_bytes();
            let whole = summarize(&[input]);
            let events: Vec<_> = whole.0.iter().filter(|block| block.0).collect();
            assert_eq!(events.len(), 2, "{ending:?}");
            assert_eq!(events[0].2, b"one\ntwo", "{ending:?}");
            assert_eq!(whole.1, input, "{ending:?}");
            for cut in 0..=input.len() {
                let (head, tail) = input.split_at(cut);
                assert_eq!(summarize(&[head, tail]), whole, "{ending:?} at {cut}");
            }
            let bytes: Vec<_> = input.chunks(1).collect();
            assert_eq!(summarize(&bytes), whole, "{ending:?} by byte");
        }
    }

    proptest! {
        #[test]
        fn chunking_is_invariant(mut cuts in proptest::collection::vec(0..=CORPUS.len(), 0..24)) {
            cuts.sort_unstable();
            let mut chunks = Vec::new();
            let mut start = 0;
            for cut in cuts {
                chunks.push(&CORPUS[start..cut]);
                start = cut;
            }
            chunks.push(&CORPUS[start..]);
            let (expected, expected_raw) = summarize(&[CORPUS]);
            let (actual, actual_raw) = summarize(&chunks);
            prop_assert_eq!(&expected_raw, &CORPUS.to_vec());
            prop_assert_eq!(actual_raw, expected_raw);
            prop_assert_eq!(actual, expected);
        }
    }
}
