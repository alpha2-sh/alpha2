//! The thread that owns what `serve` writes, and the watch on a client that stops reading.

use std::io::{Error, Result, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use alpha2_host_protocol::host_frames::Attachment;

use crate::heartbeat::WorkerHeartbeat;

static UNSENT_BYTES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn unsent_attachment_bytes() -> u64 {
    UNSENT_BYTES.load(Ordering::Acquire)
}

pub(crate) struct UnsentAttachment(Attachment);

impl UnsentAttachment {
    pub(crate) const fn kind(&self) -> &str {
        self.0.kind.as_str()
    }

    pub(crate) const fn length(&self) -> usize {
        self.0.bytes.len()
    }
}

impl From<Attachment> for UnsentAttachment {
    fn from(attachment: Attachment) -> Self {
        let unsent = Self(attachment);
        UNSENT_BYTES.fetch_add(unsent.length() as u64, Ordering::AcqRel);
        unsent
    }
}

impl Drop for UnsentAttachment {
    fn drop(&mut self) {
        UNSENT_BYTES.fetch_sub(self.length() as u64, Ordering::AcqRel);
    }
}

pub(crate) type Output = Box<dyn Write + Send>;

pub(crate) struct Frame {
    pub(crate) head: Vec<u8>,
    pub(crate) attachments: Vec<UnsentAttachment>,
}

struct QueuedFrame {
    frame: Frame,
    written: SyncSender<Result<()>>,
}

struct WatchedOutput {
    output: Mutex<Output>,
    heartbeat: Arc<WorkerHeartbeat>,
    abandoned: AtomicBool,
}

const WRITE_PIECE_BYTES: usize = 64 * 1024;

impl WatchedOutput {
    fn write(&self, frame: Frame) -> Result<()> {
        let output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        self.write_to(output, frame)
    }

    fn write_to(&self, mut output: MutexGuard<'_, Output>, frame: Frame) -> Result<()> {
        let _work = self.heartbeat.begin_work();
        self.write_parts(&mut output, frame)
    }

    fn write_before(&self, frame: Frame, deadline: Instant) -> Option<Result<()>> {
        loop {
            match self.output.try_lock() {
                Ok(output) => return Some(self.write_to(output, frame)),
                Err(TryLockError::Poisoned(output)) => {
                    return Some(self.write_to(output.into_inner(), frame));
                }
                Err(TryLockError::WouldBlock) if Instant::now() >= deadline => return None,
                Err(TryLockError::WouldBlock) => std::thread::sleep(FREE_OUTPUT_POLL),
            }
        }
    }

    fn write_parts(&self, output: &mut Output, frame: Frame) -> Result<()> {
        self.write_pieces(output, &frame.head)?;
        for attachment in frame.attachments {
            self.write_pieces(output, &attachment.0.bytes)?;
        }
        output.flush()
    }

    fn write_pieces(&self, output: &mut Output, bytes: &[u8]) -> Result<()> {
        for piece in bytes.chunks(WRITE_PIECE_BYTES) {
            output.write_all(piece)?;
            self.heartbeat.beat();
        }
        Ok(())
    }

    fn write_queued(&self, frames: Receiver<QueuedFrame>) {
        for QueuedFrame { frame, written } in frames {
            let _ = written.send(self.write(frame));
        }
    }
}

pub(crate) struct FrameOutput {
    watched: Arc<WatchedOutput>,
    frames: Option<Sender<QueuedFrame>>,
}

const ABANDONED_POLL: Duration = Duration::from_millis(100);
const FREE_OUTPUT_POLL: Duration = Duration::from_millis(5);

fn queue(frames: &Sender<QueuedFrame>, frame: Frame) -> Result<Receiver<Result<()>>> {
    let (written, outcome) = std::sync::mpsc::sync_channel(1);
    frames
        .send(QueuedFrame { frame, written })
        .map_err(|_| output_ended())?;
    Ok(outcome)
}

fn output_ended() -> Error {
    Error::other("the thread that writes the output ended")
}

impl FrameOutput {
    pub(crate) fn new(output: Output) -> Self {
        let mut started = Self::without_thread(output);
        let (frames, queued) = std::sync::mpsc::channel();
        let watched = Arc::clone(&started.watched);
        started.frames = std::thread::Builder::new()
            .name("alpha2-output".to_owned())
            .spawn(move || watched.write_queued(queued))
            .is_ok()
            .then_some(frames);
        started
    }

    fn without_thread(output: Output) -> Self {
        Self {
            watched: Arc::new(WatchedOutput {
                output: Mutex::new(output),
                heartbeat: Arc::default(),
                abandoned: AtomicBool::new(false),
            }),
            frames: None,
        }
    }

    pub(crate) fn write(&self, frame: Frame) -> Result<()> {
        let _idle = crate::heartbeat::request_idle();
        let Some(frames) = &self.frames else {
            return self.watched.write(frame);
        };
        let outcome = queue(frames, frame)?;
        loop {
            match outcome.recv_timeout(ABANDONED_POLL) {
                Ok(written) => return written,
                Err(RecvTimeoutError::Disconnected) => return Err(output_ended()),
                Err(RecvTimeoutError::Timeout) if self.is_abandoned() => {
                    return Err(Error::other("the client stopped reading the output"));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    pub(crate) fn write_within(&self, frame: Frame, limit: Duration) -> Option<Result<()>> {
        let Some(frames) = &self.frames else {
            return self.watched.write_before(frame, Instant::now() + limit);
        };
        let outcome = match queue(frames, frame) {
            Ok(outcome) => outcome,
            Err(error) => return Some(Err(error)),
        };
        match outcome.recv_timeout(limit) {
            Ok(written) => Some(written),
            Err(RecvTimeoutError::Disconnected) => Some(Err(output_ended())),
            Err(RecvTimeoutError::Timeout) => None,
        }
    }

    fn is_abandoned(&self) -> bool {
        self.watched.abandoned.load(Ordering::Acquire)
    }

    pub(crate) fn stuck_past(&self, limit: Duration) -> Option<Duration> {
        self.watched.heartbeat.stuck_past(limit)
    }

    pub(crate) fn abandon(&self) {
        self.watched.abandoned.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Writes {
        lengths: Vec<usize>,
        bytes: Vec<u8>,
    }

    #[derive(Clone, Default)]
    struct Recorded(Arc<Mutex<Writes>>);

    impl Write for Recorded {
        fn write(&mut self, bytes: &[u8]) -> Result<usize> {
            let mut recorded = self.0.lock().expect("recorded");
            recorded.lengths.push(bytes.len());
            recorded.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn frame() -> (Frame, Vec<u8>) {
        let parts = [vec![7_u8; 1 << 20], vec![9_u8; 100_000]];
        let head = vec![b'h'; 100];
        let whole = [head.as_slice(), &parts[0], &parts[1]].concat();
        let attachments = parts
            .into_iter()
            .map(|bytes| {
                UnsentAttachment::from(Attachment {
                    kind: "image/png".to_owned(),
                    bytes,
                })
            })
            .collect();
        (Frame { head, attachments }, whole)
    }

    #[test]
    fn a_frame_is_written_in_pieces_with_and_without_the_output_thread() {
        for start in [FrameOutput::new, FrameOutput::without_thread] {
            let recorded = Recorded::default();
            let output = start(Box::new(recorded.clone()));
            let (first, whole) = frame();
            output.write(first).expect("write");
            let Writes { lengths, bytes } =
                std::mem::take(&mut *recorded.0.lock().expect("recorded"));
            assert!(
                lengths.iter().all(|length| *length <= WRITE_PIECE_BYTES),
                "{lengths:?}"
            );
            assert!(bytes.iter().eq(&whole), "the frame changed on its way");
        }
    }

    struct Slow {
        recorded: Recorded,
        entered: std::sync::mpsc::Sender<()>,
    }

    impl Write for Slow {
        fn write(&mut self, bytes: &[u8]) -> Result<usize> {
            let _ = self.entered.send(());
            std::thread::sleep(Duration::from_millis(500));
            self.recorded.write(bytes)
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn short_frame(head: &[u8]) -> Frame {
        Frame {
            head: head.to_vec(),
            attachments: Vec::new(),
        }
    }

    #[test]
    fn a_frame_with_a_limit_waits_for_the_frame_on_its_way() {
        for start in [FrameOutput::new, FrameOutput::without_thread] {
            let recorded = Recorded::default();
            let (entered, entries) = std::sync::mpsc::channel();
            let output = Arc::new(start(Box::new(Slow {
                recorded: recorded.clone(),
                entered,
            })));
            let earlier = Arc::clone(&output);
            let earlier = std::thread::spawn(move || earlier.write(short_frame(b"first")));
            entries.recv().expect("the first frame is on its way");
            output
                .write_within(short_frame(b"second"), Duration::from_secs(30))
                .expect("the output became free within the limit")
                .expect("write");
            earlier.join().expect("join").expect("write");
            assert_eq!(recorded.0.lock().expect("recorded").bytes, b"firstsecond");
        }
    }

    struct Blocked;

    impl Write for Blocked {
        fn write(&mut self, _: &[u8]) -> Result<usize> {
            loop {
                std::thread::park();
            }
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn an_abandoned_output_lets_every_caller_go() {
        let output = Arc::new(FrameOutput::new(Box::new(Blocked)));
        let callers = [(); 2].map(|()| {
            let output = Arc::clone(&output);
            std::thread::spawn(move || output.write(frame().0))
        });
        let limit = Duration::from_millis(50);
        let started = std::time::Instant::now();
        while output.stuck_past(limit).is_none() {
            assert!(started.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(output.write_within(frame().0, limit).is_none());
        output.abandon();
        for caller in callers {
            let refused = caller.join().expect("caller").expect_err("nobody reads");
            assert!(refused.to_string().contains("stopped reading"), "{refused}");
        }
    }
}
