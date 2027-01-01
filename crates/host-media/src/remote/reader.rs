//! Readers of a remote object: [`RemoteReader`] through the block cache, [`RemoteStream`] past it.

use std::cell::Cell;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::time::Duration;

use super::fetch::{self, Ended, Known, Progress};
use super::flight::{Flight, FlightTable};
use super::{BLOCK_BYTES, RemoteError, RemoteFailure, RemoteObject};

const FIRST_WINDOW: u64 = 1024 * 1024;
const MAX_WINDOW: u64 = 8 * 1024 * 1024;
const SEQUENTIAL_SKIP: u64 = 1024 * 1024;
const STREAM_CHUNKS: usize = 32;
const MAX_CONCURRENT_FETCHES: usize = 4;

#[derive(Default)]
struct FetchSlots {
    taken: Mutex<usize>,
    freed: Condvar,
}

impl FetchSlots {
    fn try_take(self: &Arc<Self>) -> Option<FetchSlot> {
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        (*taken < MAX_CONCURRENT_FETCHES).then(|| {
            *taken += 1;
            FetchSlot(Arc::clone(self))
        })
    }

    fn wait(&self, limit: Duration) {
        let taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        if *taken >= MAX_CONCURRENT_FETCHES {
            drop(
                self.freed
                    .wait_timeout(taken, limit)
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }
}

struct FetchSlot(Arc<FetchSlots>);

impl Drop for FetchSlot {
    fn drop(&mut self) {
        *self.0.taken.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.freed.notify_all();
    }
}

/// A cursor over a remote object, reading blocks through the session's cache. It waits on a range
/// another reader of the object fetches, and else has one fetch in flight: sequential reads grow
/// the read-ahead window from 1 MiB to 8 MiB, any other seek gives the open fetch up and asks for
/// one block. A read-ahead that fails fails no read.
///
/// A failed or cancelled read returns an [`io::Error`] that [`RemoteError::of`] reads, never one
/// of kind [`io::ErrorKind::Interrupted`].
pub struct RemoteReader {
    object: Arc<RemoteObject>,
    position: u64,
    last_end: u64,
    window: u64,
    own: Option<Arc<Flight>>,
    fetch_failed: bool,
    slots: Arc<FetchSlots>,
}

impl RemoteReader {
    pub(super) fn new(object: Arc<RemoteObject>) -> Self {
        object.shared.readers.fetch_add(1, Ordering::AcqRel);
        Self {
            object,
            position: 0,
            last_end: 0,
            window: BLOCK_BYTES,
            own: None,
            fetch_failed: false,
            slots: Arc::default(),
        }
    }

    /// The object's length in bytes.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.object.len()
    }

    /// Whether the object holds no byte.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.object.is_empty()
    }

    fn blocks(&self) -> u64 {
        self.object.len().div_ceil(BLOCK_BYTES)
    }

    fn grown_window(&self) -> u64 {
        let grown = if self.window < FIRST_WINDOW {
            FIRST_WINDOW
        } else {
            (self.window * 2).min(MAX_WINDOW)
        };
        grown.min(self.object.shared.window_cap())
    }

    fn abandon_own(&mut self, table: &mut FlightTable) {
        if let Some(own) = self.own.take() {
            table.abandon(&own);
        }
    }

    fn note_failed_fetch(&mut self) {
        if self.own.as_ref().is_some_and(|own| own.failure().is_some()) {
            self.own = None;
            self.fetch_failed = true;
        }
    }

    fn start_until_a_known_block(
        &mut self,
        table: &mut FlightTable,
        slot: FetchSlot,
        block: u64,
        window: u64,
    ) -> Result<(), RemoteError> {
        self.abandon_own(table);
        let last = (block + (window / BLOCK_BYTES).max(1)).min(self.blocks());
        let end = {
            let cache = self.object.shared.cache();
            (block + 1..last)
                .find(|next| cache.contains((self.object.id, *next)) || table.is_on_its_way(*next))
                .unwrap_or(last)
        };
        let flight = table.start(block, end);
        self.own = Some(Arc::clone(&flight));
        let object = Arc::clone(&self.object);
        let thread_flight = Arc::clone(&flight);
        std::thread::Builder::new()
            .name("alpha2-remote-fetch".into())
            .spawn(move || {
                let _slot = slot;
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    fly(&object, &thread_flight, block, end);
                }));
            })
            .map(drop)
            .map_err(|error| {
                self.abandon_own(table);
                table.remove(&flight);
                RemoteError::new(
                    RemoteFailure::Unreachable,
                    format!("{}: no thread to fetch with: {error}", self.object.shown),
                )
            })
    }

    fn block(&mut self, index: u64, sequential: bool) -> Result<Arc<[u8]>, RemoteError> {
        let object = Arc::clone(&self.object);
        let shared = &object.shared;
        let key = (object.id, index);
        if let Some(bytes) = shared.cache().get(key) {
            return Ok(bytes);
        }
        self.note_failed_fetch();
        if !sequential {
            let mut table = object.flights.table();
            if self
                .own
                .as_ref()
                .is_some_and(|own| !table.brings(own, index))
            {
                self.abandon_own(&mut table);
            }
        }
        shared.cache().wait_on(key);
        let mut joined: Option<Arc<Flight>> = None;
        let mut window = sequential.then(|| self.grown_window());
        let last_byte = Cell::new(Duration::ZERO);
        let result = fetch::wait_for(
            shared,
            &object.shown,
            || last_byte.get(),
            |poll| {
                let mut table = object.flights.table();
                if let Some(bytes) = shared.cache().get(key) {
                    return Some(Ok(bytes));
                }
                if let Some(flight) = &joined {
                    if let Some(failure) = flight.failure() {
                        return Some(Err(failure.clone()));
                    }
                    if !table.brings(flight, index) {
                        last_byte.set(last_byte.get().max(flight.progress.last_byte()));
                        table.leave(flight, index);
                        joined = None;
                    }
                }
                if joined.is_none() {
                    joined = table.join(index);
                }
                if joined.is_none() {
                    let Some(slot) = self.slots.try_take() else {
                        drop(table);
                        self.slots.wait(poll);
                        return None;
                    };
                    let length = window.take().map_or(BLOCK_BYTES, |window| {
                        self.window = window;
                        window
                    });
                    if let Err(error) =
                        self.start_until_a_known_block(&mut table, slot, index, length)
                    {
                        return Some(Err(error));
                    }
                    joined = table.join(index);
                }
                object.flights.wait(table, poll);
                if let Some(flight) = &joined {
                    last_byte.set(last_byte.get().max(flight.progress.last_byte()));
                }
                None
            },
        );
        shared.cache().done_waiting(key);
        let mut table = object.flights.table();
        if let Some(flight) = &joined {
            table.leave(flight, index);
        }
        if result.is_err() {
            self.abandon_own(&mut table);
        }
        self.fetch_failed = result.is_err();
        result
    }

    fn read_ahead(&mut self, index: u64) {
        self.note_failed_fetch();
        if self.fetch_failed {
            return;
        }
        let object = Arc::clone(&self.object);
        let mut table = object.flights.table();
        if self.own.as_ref().is_some_and(|own| table.is_flying(own)) {
            return;
        }
        let window = self.grown_window();
        let end = (index + window / BLOCK_BYTES).min(self.blocks());
        let missing = {
            let cache = object.shared.cache();
            (index..end)
                .find(|block| !cache.contains((object.id, *block)) && !table.is_on_its_way(*block))
        };
        if let Some(block) = missing
            && let Some(slot) = self.slots.try_take()
        {
            self.window = window;
            self.fetch_failed = self
                .start_until_a_known_block(&mut table, slot, block, window)
                .is_err();
        }
    }
}

struct FlightGuard<'a> {
    object: &'a RemoteObject,
    flight: &'a Arc<Flight>,
    ended: bool,
}

impl FlightGuard<'_> {
    fn end(mut self, failure: Option<RemoteError>) {
        self.ended = true;
        self.object.flights.end(self.flight, failure);
    }
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        if !self.ended {
            self.object.flights.end(
                self.flight,
                Some(RemoteError::new(
                    RemoteFailure::Unreachable,
                    format!("{}: fetch worker panicked", self.object.shown),
                )),
            );
        }
    }
}

fn fly(object: &RemoteObject, flight: &Arc<Flight>, first_block: u64, end_block: u64) {
    let guard = FlightGuard {
        object,
        flight,
        ended: false,
    };
    let shared = &object.shared;
    let total = object.len();
    let mut known = Known::Facts(object.facts.clone());
    let mut block = first_block;
    let mut partial = Vec::with_capacity(usize::try_from(BLOCK_BYTES).unwrap_or_default());
    let stop = || shared.cancel.is_cancelled() || !object.flights.table().is_needed(flight);
    let result = fetch::fetch_range(
        shared,
        &object.url,
        &object.shown,
        &mut known,
        first_block * BLOCK_BYTES,
        (end_block * BLOCK_BYTES).min(total),
        &flight.progress,
        &stop,
        &mut |mut chunk| {
            while !chunk.is_empty() {
                let block_end = ((block + 1) * BLOCK_BYTES).min(total);
                let wanted = block_end - block * BLOCK_BYTES - partial.len() as u64;
                let taken = usize::try_from(wanted)
                    .unwrap_or(usize::MAX)
                    .min(chunk.len());
                partial.extend_from_slice(&chunk[..taken]);
                chunk = &chunk[taken..];
                if (partial.len() as u64) < block_end - block * BLOCK_BYTES {
                    continue;
                }
                shared
                    .cache()
                    .insert((object.id, block), Arc::from(std::mem::take(&mut partial)));
                block += 1;
                object.flights.arrived(flight, block);
            }
            true
        },
    );
    match result {
        Err(error) => guard.end(Some(error)),
        Ok(Ended::Stopped) => guard.end(None),
        Ok(Ended::Whole(body)) => {
            guard.end(None);
            body.finish_after_handing_out_the_bytes();
        }
    }
}

impl Read for RemoteReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let total = self.object.len();
        if buffer.is_empty() || self.position >= total {
            return Ok(0);
        }
        let index = self.position / BLOCK_BYTES;
        let sequential =
            self.position >= self.last_end && self.position - self.last_end <= SEQUENTIAL_SKIP;
        if !sequential {
            self.window = BLOCK_BYTES;
        }
        let object = Arc::clone(&self.object);
        let bytes = self
            .block(index, sequential)
            .map_err(|error| error.with_url(object.source_url()))?;
        let offset = usize::try_from(self.position - index * BLOCK_BYTES).unwrap_or(usize::MAX);
        let available = bytes.get(offset..).unwrap_or_default();
        let read = available.len().min(buffer.len());
        buffer[..read].copy_from_slice(&available[..read]);
        self.position += read as u64;
        self.last_end = self.position;
        if sequential {
            self.read_ahead(index);
        }
        Ok(read)
    }
}

impl Seek for RemoteReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let target = match position {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(offset) => self.object.len().checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        };
        let target = target.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "a seek before the first byte")
        })?;
        self.position = target;
        Ok(target)
    }
}

impl Drop for RemoteReader {
    fn drop(&mut self) {
        let object = Arc::clone(&self.object);
        self.abandon_own(&mut object.flights.table());
        self.object.shared.readers.fetch_sub(1, Ordering::AcqRel);
    }
}

enum StreamMessage {
    Bytes(Vec<u8>),
    End,
    Failed(RemoteError),
}

/// The whole object from its first byte in one fetch, kept only until read: for reading a file
/// whole or hashing it, without filling the block cache.
pub struct RemoteStream {
    object: Arc<RemoteObject>,
    receiver: Option<mpsc::Receiver<StreamMessage>>,
    pending: Vec<u8>,
    taken: usize,
    ended: bool,
    stopped: Arc<AtomicBool>,
    progress: Arc<Progress>,
}

impl RemoteStream {
    pub(super) fn new(object: Arc<RemoteObject>) -> Self {
        Self {
            object,
            receiver: None,
            pending: Vec::new(),
            taken: 0,
            ended: false,
            stopped: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Progress::new()),
        }
    }

    /// The object's length in bytes.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.object.len()
    }

    /// Whether the object holds no byte.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.object.is_empty()
    }

    fn receiver(&mut self) -> Result<&mpsc::Receiver<StreamMessage>, RemoteError> {
        if self.receiver.is_none() {
            let (sender, receiver) = mpsc::sync_channel(STREAM_CHUNKS);
            let (object, stopped, progress) = (
                Arc::clone(&self.object),
                Arc::clone(&self.stopped),
                Arc::clone(&self.progress),
            );
            std::thread::Builder::new()
                .name("alpha2-remote-stream".into())
                .spawn(move || {
                    let shared = &object.shared;
                    let mut known = Known::Facts(object.facts.clone());
                    let stop = || stopped.load(Ordering::Acquire) || shared.cancel.is_cancelled();
                    let result = fetch::fetch_range(
                        shared,
                        &object.url,
                        &object.shown,
                        &mut known,
                        0,
                        object.len(),
                        &progress,
                        &stop,
                        &mut |chunk| sender.send(StreamMessage::Bytes(chunk.to_vec())).is_ok(),
                    );
                    let (message, body) = match result {
                        Ok(Ended::Whole(body)) => (StreamMessage::End, Some(body)),
                        Ok(Ended::Stopped) => {
                            (StreamMessage::Failed(RemoteError::cancelled()), None)
                        }
                        Err(error) => (StreamMessage::Failed(error), None),
                    };
                    let _ = sender.send(message);
                    if let Some(body) = body {
                        body.finish_after_handing_out_the_bytes();
                    }
                })
                .map_err(|error| {
                    RemoteError::new(
                        RemoteFailure::Unreachable,
                        format!("{}: no thread to fetch with: {error}", self.object.shown),
                    )
                })?;
            self.receiver = Some(receiver);
        }
        Ok(self
            .receiver
            .as_ref()
            .unwrap_or_else(|| unreachable!("set above")))
    }
}

impl Read for RemoteStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        while self.taken == self.pending.len() {
            if self.ended {
                return Ok(0);
            }
            let shared = Arc::clone(&self.object.shared);
            let (shown, progress) = (self.object.shown.clone(), Arc::clone(&self.progress));
            let url = self.object.source_url();
            let receiver = self
                .receiver()
                .map_err(|error| error.with_url(url.clone()))?;
            let message = fetch::wait_for(
                &shared,
                &shown,
                || progress.last_byte(),
                |poll| match receiver.recv_timeout(poll) {
                    Ok(message) => Some(Ok(message)),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => Some(Err(RemoteError::new(
                        RemoteFailure::Unreachable,
                        format!("{shown}: the fetch ended without an answer"),
                    ))),
                },
            )
            .map_err(|error| error.with_url(url))?;
            match message {
                StreamMessage::Bytes(bytes) => {
                    self.pending = bytes;
                    self.taken = 0;
                }
                StreamMessage::End => self.ended = true,
                StreamMessage::Failed(error) => {
                    return Err(error.with_url(self.object.source_url()).into());
                }
            }
        }
        let read = (self.pending.len() - self.taken).min(buffer.len());
        buffer[..read].copy_from_slice(&self.pending[self.taken..self.taken + read]);
        self.taken += read;
        Ok(read)
    }
}

impl Drop for RemoteStream {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::time::{Duration, Instant};

    use alpha2_media::CancelToken;

    use super::*;
    use crate::remote::{
        MIN_CACHE_BYTES, RangeRequest, RangeResponse, RangeTransport, RemoteSession,
        ResponseHeaders, TransportFailure,
    };

    struct PanicOnSecondBlock {
        total: u64,
    }

    impl RangeTransport for PanicOnSecondBlock {
        fn get(&self, request: &RangeRequest) -> Result<RangeResponse, TransportFailure> {
            assert_eq!(request.first, 0, "injected transport panic");
            let last = request.last.min(self.total - 1);
            let len = usize::try_from(last - request.first + 1).unwrap();
            Ok(RangeResponse {
                status: 206,
                headers: ResponseHeaders {
                    content_range: Some(format!("bytes {}-{last}/{}", request.first, self.total)),
                    etag: Some("\"v1\"".into()),
                    ..ResponseHeaders::default()
                },
                body: Box::new(Cursor::new(vec![0u8; len])),
            })
        }
    }

    #[test]
    fn a_transport_panic_unblocks_the_reader_immediately() {
        let transport = Arc::new(PanicOnSecondBlock {
            total: BLOCK_BYTES * 2,
        });
        let session = RemoteSession::new(transport, CancelToken::default(), MIN_CACHE_BYTES);
        let object = session.open("https://media.example/clip.mp4").unwrap();
        let mut reader = object.reader();
        let started = Instant::now();
        let error = reader.block(1, false).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(error.failure, RemoteFailure::Unreachable);
    }

    struct CountingSlowTransport {
        total: u64,
        in_flight: std::sync::atomic::AtomicUsize,
        peak: std::sync::atomic::AtomicUsize,
    }

    impl RangeTransport for CountingSlowTransport {
        fn get(&self, request: &RangeRequest) -> Result<RangeResponse, TransportFailure> {
            let current = self.in_flight.fetch_add(1, Ordering::AcqRel) + 1;
            self.peak.fetch_max(current, Ordering::AcqRel);
            if request.first > 0 {
                let block = request.first / BLOCK_BYTES;
                if !block.is_multiple_of(8) {
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
            let last = request.last.min(self.total - 1);
            let len = usize::try_from(last - request.first + 1).unwrap();
            self.in_flight.fetch_sub(1, Ordering::AcqRel);
            Ok(RangeResponse {
                status: 206,
                headers: ResponseHeaders {
                    content_range: Some(format!("bytes {}-{last}/{}", request.first, self.total)),
                    etag: Some("\"v1\"".into()),
                    ..ResponseHeaders::default()
                },
                body: Box::new(Cursor::new(vec![0xABu8; len])),
            })
        }
    }

    #[test]
    fn rapid_seek_storm_never_exceeds_max_concurrent_fetches() {
        let transport = Arc::new(CountingSlowTransport {
            total: BLOCK_BYTES * 900,
            in_flight: std::sync::atomic::AtomicUsize::new(0),
            peak: std::sync::atomic::AtomicUsize::new(0),
        });
        let session = RemoteSession::new(
            Arc::clone(&transport) as Arc<dyn RangeTransport>,
            CancelToken::default(),
            MIN_CACHE_BYTES,
        );
        let object = session.open("https://media.example/scrub.mp4").unwrap();
        let mut reader = object.reader();
        let mut byte = [0u8; 1];
        for i in 1..=100u64 {
            reader.seek(SeekFrom::Start(i * 8 * BLOCK_BYTES)).unwrap();
            assert_eq!(reader.read(&mut byte).unwrap(), 1);
            assert_eq!(reader.read(&mut byte).unwrap(), 1);
        }
        assert!(
            transport.peak.load(Ordering::Acquire) <= MAX_CONCURRENT_FETCHES,
            "peak concurrent fetches {} exceeded cap {MAX_CONCURRENT_FETCHES}",
            transport.peak.load(Ordering::Acquire)
        );
    }
}
