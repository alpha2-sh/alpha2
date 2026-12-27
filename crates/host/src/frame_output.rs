//! The thread that owns what `serve` writes, and the watch on a client that stops reading.

use std::io::{Error, Result, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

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
    unwritten_frames: AtomicUsize,
    abandoned: AtomicBool,
}

const WRITE_PIECE_BYTES: usize = 64 * 1024;

impl WatchedOutput {
    fn write(&self, frame: Frame) -> Result<()> {
        let mut output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        let work = self.heartbeat.begin_work();
        let written = self.write_parts(&mut output, frame);
        drop(work);
        self.unwritten_frames.fetch_sub(1, Ordering::AcqRel);
        written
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
                unwritten_frames: AtomicUsize::new(0),
                abandoned: AtomicBool::new(false),
            }),
            frames: None,
        }
    }

    pub(crate) fn write(&self, frame: Frame) -> Result<()> {
        self.watched.unwritten_frames.fetch_add(1, Ordering::AcqRel);
        self.write_counted(frame)
    }

    pub(crate) fn try_write(&self, frame: Frame) -> Option<Result<()>> {
        self.watched
            .unwritten_frames
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(self.write_counted(frame))
    }

    fn write_counted(&self, frame: Frame) -> Result<()> {
        let _idle = crate::heartbeat::request_idle();
        let Some(frames) = &self.frames else {
            return self.watched.write(frame);
        };
        let (written, outcome) = std::sync::mpsc::sync_channel(1);
        let ended = || Error::other("the thread that writes the output ended");
        frames
            .send(QueuedFrame { frame, written })
            .map_err(|_| ended())?;
        loop {
            match outcome.recv_timeout(ABANDONED_POLL) {
                Ok(written) => return written,
                Err(RecvTimeoutError::Disconnected) => return Err(ended()),
                Err(RecvTimeoutError::Timeout) if self.is_abandoned() => {
                    return Err(Error::other("the client stopped reading the output"));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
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
            let (second, _) = frame();
            output
                .try_write(second)
                .expect("nothing else is on its way")
                .expect("write");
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
        assert!(output.try_write(frame().0).is_none());
        output.abandon();
        for caller in callers {
            let refused = caller.join().expect("caller").expect_err("nobody reads");
            assert!(refused.to_string().contains("stopped reading"), "{refused}");
        }
    }
}
