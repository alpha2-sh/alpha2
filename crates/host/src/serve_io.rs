//! How `serve` reads and writes its frames ([`alpha2_host_protocol::host_frames`]).
//!
//! The `alpha2-requests` thread owns stdin: it answers each `cancel` and `status` request at once
//! and queues every other frame for the request thread, so a cancel reaches a running export
//! without waiting. Every frame `serve` writes goes through one [`Responder`], which writes it
//! whole, its header as UTF-8 JSON and each attachment from its own buffer.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use alpha2_host_protocol::host_frames::{
    Attachment, FrameLimits, MAGIC, ReadFrame, frame_head, read_frame, split_attachments,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::PROTOCOL_VERSION;
use crate::lifecycle::Lifecycle;
use crate::protocol::{
    HostError, MAX_CONTROL_HEADER_BYTES, MAX_REQUEST_ATTACHMENT_BYTES, MAX_REQUEST_HEADER_BYTES,
    MAX_RESPONSE_HEADER_BYTES, parse_cancel, parse_status,
};

const MAX_QUEUED_BYTES: usize = 256 * 1024 * 1024;

const REQUEST_LIMITS: FrameLimits = FrameLimits {
    header_bytes: MAX_REQUEST_HEADER_BYTES,
    attachment_bytes: MAX_REQUEST_ATTACHMENT_BYTES,
};

/// JSON with every non-ASCII character escaped as `\uXXXX`.
///
/// `PowerShell` 5.1 decodes a native program's output in the console's OEM code page, where raw
/// UTF-8 would come out garbled.
pub(crate) fn json_line(value: &Value) -> Vec<u8> {
    let mut line = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut line, AsciiFormatter);
    // A `Value` always serializes: its keys are strings and its numbers finite.
    let _ = value.serialize(&mut serializer);
    line
}

struct AsciiFormatter;

impl serde_json::ser::Formatter for AsciiFormatter {
    fn write_string_fragment<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> std::io::Result<()> {
        let mut ascii_from = 0;
        for (at, character) in fragment.char_indices() {
            if character.is_ascii() {
                continue;
            }
            writer.write_all(&fragment.as_bytes()[ascii_from..at])?;
            let mut units = [0_u16; 2];
            for unit in character.encode_utf16(&mut units) {
                write!(writer, "\\u{unit:04x}")?;
            }
            ascii_from = at + character.len_utf8();
        }
        writer.write_all(&fragment.as_bytes()[ascii_from..])
    }
}

static UNSENT_BYTES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn unsent_attachment_bytes() -> u64 {
    UNSENT_BYTES.load(Ordering::Acquire)
}

pub(crate) struct UnsentAttachment(Attachment);

impl UnsentAttachment {
    fn length(&self) -> u64 {
        self.0.bytes.len() as u64
    }
}

impl From<Attachment> for UnsentAttachment {
    fn from(attachment: Attachment) -> Self {
        let unsent = Self(attachment);
        UNSENT_BYTES.fetch_add(unsent.length(), Ordering::AcqRel);
        unsent
    }
}

impl Drop for UnsentAttachment {
    fn drop(&mut self) {
        UNSENT_BYTES.fetch_sub(self.length(), Ordering::AcqRel);
    }
}

type Output = Box<dyn Write + Send>;

const WRITE_PIECE_BYTES: usize = 64 * 1024;

fn write_pieces(output: &mut Output, bytes: &[u8]) -> std::io::Result<()> {
    for piece in bytes.chunks(WRITE_PIECE_BYTES) {
        output.write_all(piece)?;
    }
    Ok(())
}

fn write_parts(
    output: &mut Output,
    head: &[u8],
    attachments: Vec<UnsentAttachment>,
) -> Result<(), HostError> {
    let written = write_pieces(output, head).and_then(|()| {
        for attachment in attachments {
            write_pieces(output, &attachment.0.bytes)?;
        }
        output.flush()
    });
    written.map_err(HostError::io)
}

/// The protocol stream, or a test's stand-in, shared by every thread that writes a frame.
pub(crate) struct Responder {
    output: Mutex<Output>,
    header_limit: usize,
}

impl Responder {
    pub(crate) fn new(output: Output) -> Self {
        Self::with_header_limit(output, MAX_RESPONSE_HEADER_BYTES as usize)
    }

    pub(crate) const fn with_header_limit(output: Output, header_limit: usize) -> Self {
        Self {
            output: Mutex::new(output),
            header_limit,
        }
    }

    /// `header` as UTF-8 JSON, or `RESOURCE_LIMIT` when it is longer than the header limit.
    fn header_bytes(&self, header: &Value) -> Result<Vec<u8>, HostError> {
        let line = serde_json::to_vec(header).map_err(HostError::json)?;
        if line.len() > self.header_limit {
            return Err(HostError::new(
                "RESOURCE_LIMIT",
                format!(
                    "the response header is {} bytes, more than the {} a response header may be",
                    line.len(),
                    self.header_limit
                ),
            )
            .with_details(json!({"headerBytes": line.len(), "limit": self.header_limit})));
        }
        Ok(line)
    }

    /// Standard output, taken over so that nothing else this process prints reaches it
    /// ([`alpha2_os::claim_stdout`]).
    pub(crate) fn claimed_stdout() -> Self {
        match alpha2_os::claim_stdout() {
            Ok(stream) => Self::new(Box::new(stream)),
            Err(error) => {
                alpha2_os::diagnostic!(
                    "alpha2-host: standard output is shared with native code: {error}"
                );
                Self::new(Box::new(std::io::stdout()))
            }
        }
    }

    /// Writes [`MAGIC`], before the first frame.
    ///
    /// # Errors
    /// When the output refuses it.
    pub(crate) fn start(&self) -> Result<(), HostError> {
        self.write(&MAGIC, Vec::new())
    }

    /// # Errors
    /// When the output refuses the frame (a client that closed the pipe).
    pub(crate) fn send(&self, header: &Value) -> Result<(), HostError> {
        self.send_with(header, Vec::new())
    }

    /// Lists `attachments` in the header and writes the frame whole, so another thread's frame
    /// never lands inside it.
    ///
    /// # Errors
    /// When the output refuses the frame, or the attachments exceed a frame. `RESOURCE_LIMIT`,
    /// with nothing written, when the header is longer than a response header may be.
    pub(crate) fn send_with(
        &self,
        header: &Value,
        attachments: Vec<UnsentAttachment>,
    ) -> Result<(), HostError> {
        let header = if attachments.is_empty() {
            self.header_bytes(header)?
        } else {
            let mut header = header.clone();
            header["attachments"] = attachments
                .iter()
                .map(|attachment| json!({"type": attachment.0.kind, "bytes": attachment.length()}))
                .collect();
            self.header_bytes(&header)?
        };
        let lengths = attachments
            .iter()
            .map(|attachment| attachment.0.bytes.len());
        let head = frame_head(&header, lengths).map_err(HostError::io)?;
        drop(header);
        self.write(&head, attachments)
    }

    /// [`Self::send`], or `None` without writing when another thread holds the output.
    pub(crate) fn try_send(&self, header: &Value) -> Option<Result<(), HostError>> {
        let mut output = match self.output.try_lock() {
            Ok(output) => output,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        let head = self
            .header_bytes(header)
            .and_then(|header| frame_head(&header, []).map_err(HostError::io));
        Some(head.and_then(|head| write_parts(&mut output, &head, Vec::new())))
    }

    fn write(&self, head: &[u8], attachments: Vec<UnsentAttachment>) -> Result<(), HostError> {
        let mut output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        write_parts(&mut output, head, attachments)
    }
}

/// What `serve` writes first, [`MAGIC`] and its `ready` state, before anything that can take long.
pub(crate) fn write_ready(out: &Responder, lifecycle: &Lifecycle) -> Result<(), HostError> {
    out.start()?;
    out.send(&lifecycle.state_message())
}

pub(crate) enum InputFrame {
    /// A header in UTF-8, and its attachments or why they do not match the header.
    Request {
        header: String,
        attachments: Result<Vec<Attachment>, String>,
    },
    /// A frame of this many bytes, over a limit of [`REQUEST_LIMITS`].
    TooLarge(u64),
    NotUtf8,
    /// Stdin ended.
    End,
    /// Reading stdin failed, or the reader panicked: what was written after is lost.
    Failed(HostError),
}

impl InputFrame {
    fn queued_bytes(&self) -> usize {
        match self {
            Self::Request {
                header,
                attachments,
            } => {
                header.len()
                    + attachments.as_ref().map_or(0, |attachments| {
                        attachments.iter().map(|part| part.bytes.len()).sum()
                    })
            }
            Self::TooLarge(_) | Self::NotUtf8 | Self::End | Self::Failed(_) => 0,
        }
    }
}

#[derive(Default)]
struct QueueState {
    bytes: usize,
    closed: bool,
}

#[derive(Default)]
struct Queued {
    state: Mutex<QueueState>,
    taken: Condvar,
}

pub(crate) enum SendOutcome {
    Sent,
    Closed,
    QueueFull(InputFrame),
}

pub(crate) struct FrameSender {
    sender: Sender<InputFrame>,
    queued: Arc<Queued>,
}

pub(crate) struct Requests {
    receiver: Receiver<InputFrame>,
    queued: Arc<Queued>,
}

pub(crate) fn request_queue() -> (FrameSender, Requests) {
    let (sender, receiver) = std::sync::mpsc::channel();
    let queued = Arc::new(Queued::default());
    (
        FrameSender {
            sender,
            queued: Arc::clone(&queued),
        },
        Requests { receiver, queued },
    )
}

impl FrameSender {
    pub(crate) fn is_closed(&self) -> bool {
        self.queued
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .closed
    }

    pub(crate) fn try_send(&self, frame: InputFrame) -> SendOutcome {
        let bytes = frame.queued_bytes();
        let mut state = self
            .queued
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.closed {
            return SendOutcome::Closed;
        }
        if bytes > 0 && state.bytes > 0 && state.bytes.saturating_add(bytes) > MAX_QUEUED_BYTES {
            return SendOutcome::QueueFull(frame);
        }
        state.bytes = state.bytes.saturating_add(bytes);
        if self.sender.send(frame).is_err() {
            state.bytes = state.bytes.saturating_sub(bytes);
            state.closed = true;
            return SendOutcome::Closed;
        }
        SendOutcome::Sent
    }
}

impl Drop for Requests {
    fn drop(&mut self) {
        let mut state = self
            .queued
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.closed = true;
        drop(state);
        self.queued.taken.notify_all();
    }
}

impl Requests {
    pub(crate) fn next(&self) -> InputFrame {
        let Ok(frame) = self.receiver.recv() else {
            return InputFrame::End;
        };
        self.taken(frame)
    }

    /// `None` when no frame arrived within `limit`.
    pub(crate) fn next_within(&self, limit: Duration) -> Option<InputFrame> {
        match self.receiver.recv_timeout(limit) {
            Ok(frame) => Some(self.taken(frame)),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(InputFrame::End),
        }
    }

    /// A frame already read, without waiting for one.
    pub(crate) fn queued(&self) -> Option<InputFrame> {
        self.receiver.try_recv().ok().map(|frame| self.taken(frame))
    }

    fn taken(&self, frame: InputFrame) -> InputFrame {
        let mut state = self
            .queued
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.bytes = state.bytes.saturating_sub(frame.queued_bytes());
        drop(state);
        self.queued.taken.notify_all();
        frame
    }
}

/// Only the `attachments` field is read; the rest of the header is skipped, not parsed into a tree.
#[derive(serde::Deserialize)]
struct Declared {
    #[serde(default)]
    attachments: Value,
}

fn input_frame(frame: alpha2_host_protocol::host_frames::Frame) -> InputFrame {
    let Ok(header) = String::from_utf8(frame.header) else {
        return InputFrame::NotUtf8;
    };
    let attachments = if frame.attachments.is_empty() {
        Ok(Vec::new())
    } else {
        serde_json::from_str::<Declared>(&header)
            .map_err(|error| format!("invalid request: {error}"))
            .and_then(|declared| {
                split_attachments(
                    &json!({ "attachments": declared.attachments }),
                    frame.attachments,
                )
            })
    };
    InputFrame::Request {
        header,
        attachments,
    }
}

pub(crate) fn read_requests(
    input: &mut impl Read,
    frames: &FrameSender,
    out: &Responder,
    lifecycle: &Lifecycle,
) {
    loop {
        if frames.is_closed() {
            return;
        }
        let frame = match read_frame(input, REQUEST_LIMITS) {
            Ok(ReadFrame::Frame(frame)) => input_frame(frame),
            Ok(ReadFrame::TooLarge {
                header_bytes,
                attachment_bytes,
            }) => InputFrame::TooLarge(u64::from(header_bytes) + u64::from(attachment_bytes)),
            Ok(ReadFrame::End) => {
                crate::extract_request::close_ack_routes();
                let _ = frames.try_send(InputFrame::End);
                return;
            }
            Err(error) => {
                crate::extract_request::close_ack_routes();
                let _ = frames.try_send(InputFrame::Failed(HostError::new(
                    "IO_ERROR",
                    format!("reading requests failed: {error}"),
                )));
                return;
            }
        };
        if frames.is_closed() {
            return;
        }
        let frame = match frame {
            InputFrame::Request {
                header,
                attachments,
            } if !matches!(&attachments, Ok(attachments) if attachments.is_empty())
                && crate::protocol::operation_from_header(&header).as_deref()
                    == Some("extract.ack") =>
            {
                crate::extract_request::refuse_ack(
                    &crate::protocol::request_id_from_header(&header),
                    HostError::new("INVALID_REQUEST", "an extract.ack takes no attachments"),
                );
                continue;
            }
            InputFrame::Request {
                header,
                attachments: Ok(attachments),
            } if attachments.is_empty() => {
                match crate::protocol::operation_from_header(&header).as_deref() {
                    Some("extract.ack") => {
                        let request_id = crate::protocol::request_id_from_header(&header);
                        let _ = crate::extract_request::route_ack(&request_id, header);
                        continue;
                    }
                    Some("cancel") if header.len() <= MAX_CONTROL_HEADER_BYTES => {
                        let mut answer = cancel_answer(&header);
                        answer["hostState"] = json!(lifecycle.state().as_str());
                        let _ = out.send(&answer);
                        continue;
                    }
                    Some("status") if header.len() <= MAX_CONTROL_HEADER_BYTES => {
                        let mut answer = status_answer(&header, lifecycle);
                        answer["hostState"] = json!(lifecycle.state().as_str());
                        let _ = out.send(&answer);
                        continue;
                    }
                    _ => InputFrame::Request {
                        header,
                        attachments: Ok(attachments),
                    },
                }
            }
            other => other,
        };
        match frames.try_send(frame) {
            SendOutcome::Sent => {}
            SendOutcome::Closed => return,
            SendOutcome::QueueFull(frame) => {
                let answer = queue_full_answer(&frame, lifecycle);
                let _ = out.send(&answer);
            }
        }
    }
}

fn queue_full_answer(frame: &InputFrame, lifecycle: &Lifecycle) -> Value {
    let (request_id, is_export) = match frame {
        InputFrame::Request { header, .. } => (
            crate::protocol::request_id_from_header(header),
            crate::protocol::operation_from_header(header).as_deref() == Some("export"),
        ),
        InputFrame::TooLarge(_) | InputFrame::NotUtf8 | InputFrame::End | InputFrame::Failed(_) => {
            ("unknown".to_owned(), false)
        }
    };
    let error = HostError::new("RESOURCE_LIMIT", "queued request bytes exceed limit");
    let error = if is_export {
        let failure = crate::failure::startup_failure_json(error.code, &error.message, None);
        error.with_failure(failure)
    } else {
        error
    };
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "requestId": request_id,
        "ok": false,
        "error": error,
        "hostState": lifecycle.state().as_str(),
    })
}

fn cancel_answer(header: &str) -> Value {
    match parse_cancel(header) {
        Ok(cancel) => {
            let state = crate::termination::terminations().cancel_request(&cancel.target);
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "requestId": cancel.request_id,
                "ok": true,
                "result": { "target": cancel.target, "state": state },
            })
        }
        Err(error) => json!({
            "protocolVersion": PROTOCOL_VERSION,
            "requestId": crate::protocol::request_id_from_header(header),
            "ok": false,
            "error": HostError::from(error),
        }),
    }
}

fn status_answer(header: &str, lifecycle: &Lifecycle) -> Value {
    match parse_status(header) {
        Ok(request_id) => json!({
            "protocolVersion": PROTOCOL_VERSION,
            "requestId": request_id,
            "ok": true,
            "result": lifecycle.status(),
        }),
        Err(error) => json!({
            "protocolVersion": PROTOCOL_VERSION,
            "requestId": crate::protocol::request_id_from_header(header),
            "ok": false,
            "error": HostError::from(error),
        }),
    }
}

pub(crate) fn start_reader(
    out: Arc<Responder>,
    lifecycle: Arc<Lifecycle>,
) -> Result<Requests, HostError> {
    let (sender, requests) = request_queue();
    std::thread::Builder::new()
        .name("alpha2-requests".to_owned())
        .spawn(move || {
            read_requests_guarded(&mut std::io::stdin().lock(), &sender, &out, &lifecycle);
        })
        .map_err(HostError::io)?;
    Ok(requests)
}

/// [`read_requests`], whose panic ends the input as a failure the dispatcher reports.
fn read_requests_guarded(
    input: &mut impl Read,
    frames: &FrameSender,
    out: &Responder,
    lifecycle: &Lifecycle,
) {
    let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        read_requests(input, frames, out, lifecycle);
    }));
    if let Err(payload) = read {
        crate::extract_request::close_ack_routes();
        let _ = frames.try_send(InputFrame::Failed(HostError::new(
            "INTERNAL",
            format!(
                "the request reader panicked: {}",
                crate::failure::panic_message(&*payload)
            ),
        )));
    }
}

#[cfg(test)]
pub(crate) fn requests_of(input: &[u8], out: &Responder, lifecycle: &Lifecycle) -> Requests {
    requests_from(&mut &input[..], out, lifecycle)
}

/// [`requests_of`] from any reader.
#[cfg(test)]
pub(crate) fn requests_from(
    input: &mut impl Read,
    out: &Responder,
    lifecycle: &Lifecycle,
) -> Requests {
    let (sender, requests) = request_queue();
    read_requests_guarded(input, &sender, out, lifecycle);
    requests
}

/// One request frame per line of `lines`, for tests written as JSON lines.
#[cfg(test)]
pub(crate) fn frames_of_lines(lines: &[u8]) -> Vec<u8> {
    let mut frames = Vec::new();
    for line in lines.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        frames.extend(frame_head(line, []).expect("a test frame"));
    }
    frames
}

/// Each frame's header and attachments, from bytes `serve` wrote after its [`MAGIC`].
#[cfg(test)]
pub(crate) fn messages_of(mut output: &[u8]) -> Vec<(Value, Vec<Attachment>)> {
    let limits = FrameLimits {
        header_bytes: u32::MAX,
        attachment_bytes: u32::MAX,
    };
    let mut messages = Vec::new();
    while let ReadFrame::Frame(frame) = read_frame(&mut output, limits).expect("a slice reads") {
        let header: Value = serde_json::from_slice(&frame.header).expect("a header is JSON");
        let attachments = split_attachments(&header, frame.attachments).expect("attachments");
        messages.push((header, attachments));
    }
    assert!(
        output.is_empty(),
        "{} bytes after the last frame",
        output.len()
    );
    messages
}

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct Captured(Arc<Mutex<Vec<u8>>>);

#[cfg(test)]
impl Captured {
    pub(crate) fn responder(&self) -> Responder {
        Responder::new(Box::new(self.clone()))
    }

    pub(crate) fn responder_with_header_limit(&self, limit: usize) -> Responder {
        Responder::with_header_limit(Box::new(self.clone()), limit)
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[cfg(test)]
impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alpha2_host_protocol::host_frames::frame_bytes;
    use std::collections::VecDeque;
    use std::sync::mpsc;

    struct ChannelReader {
        rx: mpsc::Receiver<Vec<u8>>,
        buffer: VecDeque<u8>,
    }

    impl Read for ChannelReader {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            while self.buffer.is_empty() {
                match self.rx.recv() {
                    Ok(chunk) => self.buffer.extend(chunk),
                    Err(_) => return Ok(0),
                }
            }
            let count = out.len().min(self.buffer.len());
            for slot in out.iter_mut().take(count) {
                *slot = self.buffer.pop_front().expect("buffered byte");
            }
            Ok(count)
        }
    }

    #[derive(Default)]
    struct Writes {
        lengths: Vec<usize>,
        bytes: Vec<u8>,
    }

    #[derive(Clone, Default)]
    struct Recorded(Arc<Mutex<Writes>>);

    impl Write for Recorded {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let mut recorded = self.0.lock().expect("recorded");
            recorded.lengths.push(bytes.len());
            recorded.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn an_attachment_is_written_from_its_own_buffer() {
        let parts = [vec![7_u8; 1 << 20], vec![9_u8; 100_000]];
        let attachments = parts
            .iter()
            .map(|bytes| {
                UnsentAttachment::from(Attachment {
                    kind: "image/png".to_owned(),
                    bytes: bytes.clone(),
                })
            })
            .collect();
        let recorded = Recorded::default();
        Responder::new(Box::new(recorded.clone()))
            .send_with(&json!({"requestId": "1"}), attachments)
            .expect("send");
        let Writes { lengths, bytes } = std::mem::take(&mut *recorded.0.lock().expect("recorded"));
        assert!(
            lengths.iter().all(|length| *length <= WRITE_PIECE_BYTES),
            "{lengths:?}"
        );
        let messages = messages_of(&bytes);
        assert_eq!(messages.len(), 1);
        let (header, read) = &messages[0];
        assert_eq!(read.len(), 2);
        for (read, sent) in read.iter().zip(&parts) {
            assert!(
                read.bytes.iter().eq(sent),
                "an attachment changed on its way"
            );
        }
        let header = serde_json::to_vec(header).expect("header");
        let frame = frame_bytes(&header, &[&parts[0], &parts[1]]).expect("frame");
        assert!(bytes.iter().eq(&frame));
    }

    #[test]
    fn dropping_requests_exits_an_active_reader_thread() {
        let (chunk_tx, chunk_rx) = mpsc::channel();
        let (frame_tx, requests) = request_queue();
        let captured = Captured::default();
        let out = Arc::new(captured.responder());
        let lifecycle = Arc::new(Lifecycle::new(crate::lifecycle::SoftLimits::OFF));
        let reader_out = Arc::clone(&out);
        let reader_lifecycle = Arc::clone(&lifecycle);
        let (done_tx, done_rx) = mpsc::channel();

        let handle = std::thread::spawn(move || {
            let mut input = ChannelReader {
                rx: chunk_rx,
                buffer: VecDeque::new(),
            };
            read_requests(&mut input, &frame_tx, &reader_out, &reader_lifecycle);
            let _ = done_tx.send(frame_tx.is_closed());
        });

        let first = frame_bytes(
            br#"{"protocolVersion":2,"requestId":"r1","operation":"capabilities"}"#,
            &[],
        )
        .expect("frame");
        chunk_tx.send(first).expect("send first");
        assert!(matches!(requests.next(), InputFrame::Request { .. }));

        drop(requests);

        let second = frame_bytes(
            br#"{"protocolVersion":2,"requestId":"s1","operation":"status"}"#,
            &[],
        )
        .expect("frame");
        let _ = chunk_tx.send(second);

        let closed = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reader exits after Requests is dropped");
        assert!(closed);
        handle.join().expect("reader thread joined");
        assert_eq!(captured.bytes(), b"");
    }

    #[test]
    fn a_single_frame_over_the_queue_limit_does_not_block_eof() {
        let attachment_len = MAX_QUEUED_BYTES - 1024;
        let header = format!(
            r#"{{"protocolVersion":2,"requestId":"big","operation":"compose","attachments":[{{"type":"application/octet-stream","bytes":{attachment_len}}}],"pad":"{}"}}"#,
            "x".repeat(2 * 1024 * 1024)
        );
        let attachment = vec![0_u8; attachment_len];
        let input = frame_bytes(header.as_bytes(), &[&attachment]).expect("frame");
        assert!(header.len() + attachment.len() > MAX_QUEUED_BYTES);

        let (frame_tx, requests) = request_queue();
        let captured = Captured::default();
        let out = Arc::new(captured.responder());
        let lifecycle = Arc::new(Lifecycle::new(crate::lifecycle::SoftLimits::OFF));
        let (done_tx, done_rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let mut cursor = std::io::Cursor::new(input);
            read_requests(&mut cursor, &frame_tx, &out, &lifecycle);
            let _ = done_tx.send(());
        });

        done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("EOF must not block behind a single >256 MiB frame");
        handle.join().expect("reader thread joined");

        assert!(matches!(requests.next(), InputFrame::Request { .. }));
        assert!(matches!(requests.next(), InputFrame::End));
        assert_eq!(captured.bytes(), b"");
    }

    #[test]
    fn queue_overflow_emits_resource_limit_and_keeps_reading_controls() {
        let padded = |id: &str, operation: &str, pad_bytes: usize| {
            let header = format!(
                r#"{{"protocolVersion":2,"requestId":"{id}","operation":"{operation}","pad":"{}"}}"#,
                "a".repeat(pad_bytes)
            );
            frame_bytes(header.as_bytes(), &[]).expect("frame")
        };
        let mut input = Vec::new();
        input.extend(padded("q1", "compose", 100 * 1024 * 1024));
        input.extend(padded("q2", "compose", 100 * 1024 * 1024));
        input.extend(padded("overflow-compose", "compose", 80 * 1024 * 1024));
        input.extend(padded("overflow-export", "export", 80 * 1024 * 1024));
        input.extend(
            frame_bytes(
                br#"{"protocolVersion":2,"requestId":"st","operation":"status"}"#,
                &[],
            )
            .expect("frame"),
        );

        let (frame_tx, requests) = request_queue();
        let captured = Captured::default();
        let out = captured.responder();
        let lifecycle = Lifecycle::new(crate::lifecycle::SoftLimits::OFF);
        let mut cursor = std::io::Cursor::new(input);
        read_requests(&mut cursor, &frame_tx, &out, &lifecycle);

        let messages = messages_of(&captured.bytes());
        assert_eq!(messages.len(), 3, "{messages:?}");

        assert_eq!(messages[0].0["requestId"], "overflow-compose");
        assert_eq!(messages[0].0["ok"], false);
        assert_eq!(messages[0].0["hostState"], "ready");
        assert_eq!(messages[0].0["error"]["code"], "RESOURCE_LIMIT");
        assert_eq!(
            messages[0].0["error"]["message"],
            "queued request bytes exceed limit"
        );
        assert!(messages[0].0["error"].get("failure").is_none());

        assert_eq!(messages[1].0["requestId"], "overflow-export");
        assert_eq!(messages[1].0["ok"], false);
        assert_eq!(messages[1].0["hostState"], "ready");
        assert_eq!(messages[1].0["error"]["code"], "RESOURCE_LIMIT");
        assert_eq!(
            messages[1].0["error"]["failure"]["hostCode"],
            "RESOURCE_LIMIT"
        );

        assert_eq!(messages[2].0["requestId"], "st");
        assert_eq!(messages[2].0["ok"], true);
        assert_eq!(messages[2].0["hostState"], "ready");

        assert!(matches!(requests.next(), InputFrame::Request { .. }));
        assert!(matches!(requests.next(), InputFrame::Request { .. }));
        assert!(matches!(requests.next(), InputFrame::End));
    }
}
