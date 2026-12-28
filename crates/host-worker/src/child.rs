//! A host's side of one worker process.

use std::fmt;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use alpha2_os::{KillOnCloseJob, SharedRegion, WorkerRegion};

use super::frame::{Frame, WireError, read_frame, skip_to_magic, write_frame};

const WATCH_INTERVAL: Duration = Duration::from_millis(50);
const REAP_POLL: Duration = Duration::from_millis(10);
/// How long a worker asked to end may take before it is killed.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

#[cfg(unix)]
type WorkerInput = std::os::unix::net::UnixStream;
#[cfg(unix)]
type WorkerOutput = std::os::unix::net::UnixStream;
#[cfg(not(unix))]
type WorkerInput = std::process::ChildStdin;
#[cfg(not(unix))]
type WorkerOutput = std::process::ChildStdout;

/// Answers whether the call a worker runs was cancelled.
pub type CancelCheck = Arc<dyn Fn() -> bool + Send + Sync>;

/// What a host's diagnostics and errors call a kind of worker, and how it asks one to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerKind {
    /// The word before each diagnostic, also part of the names of the host's threads.
    pub name: &'static str,
    /// What an error calls the process.
    pub title: &'static str,
    /// The tag of the empty frame that asks the worker to end.
    pub shutdown: u8,
}

/// Shared memory a host hands to a worker.
#[expect(
    clippy::len_without_is_empty,
    reason = "a region is never made without bytes"
)]
pub trait HandedRegion {
    /// Its length in bytes.
    fn len(&self) -> usize;
    /// The descriptor the worker maps.
    #[cfg(unix)]
    fn descriptor(&self) -> std::os::fd::BorrowedFd<'_>;
    /// The value of a handle duplicated into `process`.
    ///
    /// # Errors
    /// When the handle cannot be duplicated.
    #[cfg(windows)]
    fn share_with(&self, process: &Child) -> std::io::Result<u64>;
}

macro_rules! handed_region {
    ($region:ty) => {
        impl HandedRegion for $region {
            fn len(&self) -> usize {
                Self::len(self)
            }

            #[cfg(unix)]
            fn descriptor(&self) -> std::os::fd::BorrowedFd<'_> {
                Self::descriptor(self)
            }

            #[cfg(windows)]
            fn share_with(&self, process: &Child) -> std::io::Result<u64> {
                Self::share_with(self, process)
            }
        }
    };
}

handed_region!(SharedRegion);
handed_region!(WorkerRegion);

/// Why the host killed a worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Killed {
    /// The caller's cancel.
    Cancelled,
    /// The exchange ran past its deadline.
    Deadline,
    /// The process took more memory than its limit and
    /// [`UNSEEN_MEMORY_BYTES`](alpha2_os::UNSEEN_MEMORY_BYTES) (macOS).
    Memory,
    /// The worker broke the protocol.
    Wire,
}

/// Why a worker did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartError(String);

impl fmt::Display for StartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for StartError {}

/// How a process ended by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ended {
    /// The signal that ended it (Unix).
    pub signal: Option<i32>,
    /// Its exit code; the unsigned value on Windows.
    pub exit: Option<i64>,
}

/// Reads an exit status.
#[must_use]
pub fn ended(status: Option<ExitStatus>) -> Ended {
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        status.and_then(|status| status.signal())
    };
    #[cfg(not(unix))]
    let signal = None;
    let exit = status.and_then(|status| status.code()).map(|code| {
        if cfg!(windows) {
            i64::from(code.cast_unsigned())
        } else {
            i64::from(code)
        }
    });
    Ended { signal, exit }
}

struct Watch {
    /// The worker until it is reaped.
    child: Option<Child>,
    job: Option<KillOnCloseJob>,
    cancel: Option<CancelCheck>,
    footprint_limit: Option<u64>,
    /// When the running exchange must have ended.
    ends: Option<Instant>,
    killed: Option<Killed>,
    done: bool,
}

impl Watch {
    /// Reaps the worker once it has ended, after killing what it left in its process tree.
    fn reap_ended(&mut self) -> Option<ExitStatus> {
        let child = self.child.as_mut()?;
        if !alpha2_os::child_exited(child).unwrap_or(true) {
            return None;
        }
        let _ = alpha2_os::kill_process_tree(child);
        let status = child.wait().ok();
        self.child = None;
        self.job = None;
        status
    }

    fn is_past_footprint_limit(&self) -> bool {
        self.footprint_limit
            .zip(self.child.as_ref().and_then(alpha2_os::child_footprint))
            .is_some_and(|(limit, footprint)| footprint > limit)
    }

    fn kill(&mut self, why: Killed) {
        if self.killed.is_none() {
            self.killed = Some(why);
        }
        if let Some(child) = self.child.as_mut() {
            let _ = alpha2_os::kill_process_tree(child);
        }
        self.job = None;
    }
}

struct Released {
    child: Option<Child>,
    job: Option<KillOnCloseJob>,
    killed: bool,
}

struct Shared {
    watch: Mutex<Watch>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Watch> {
        self.watch.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end_watch(&self) -> Released {
        let released = {
            let mut watch = self.lock();
            watch.done = true;
            watch.cancel = None;
            watch.ends = None;
            Released {
                child: watch.child.take(),
                job: watch.job.take(),
                killed: watch.killed.is_some(),
            }
        };
        self.wake.notify_all();
        released
    }
}

fn watcher(shared: &Shared) {
    let mut watch = shared.lock();
    while !watch.done {
        if watch.killed.is_none() {
            if watch.cancel.as_ref().is_some_and(|cancelled| cancelled()) {
                watch.kill(Killed::Cancelled);
            } else if watch.ends.is_some_and(|ends| Instant::now() >= ends) {
                watch.kill(Killed::Deadline);
            } else if watch.is_past_footprint_limit() {
                watch.kill(Killed::Memory);
            }
        }
        watch = if watch.cancel.is_some() || watch.ends.is_some() {
            shared
                .wake
                .wait_timeout(watch, WATCH_INTERVAL)
                .unwrap_or_else(PoisonError::into_inner)
                .0
        } else {
            shared
                .wake
                .wait(watch)
                .unwrap_or_else(PoisonError::into_inner)
        };
    }
}

fn join_job(
    kind: WorkerKind,
    child: &mut Child,
    memory_ceiling: Option<u64>,
) -> Result<KillOnCloseJob, StartError> {
    memory_ceiling
        .map_or_else(KillOnCloseJob::new, KillOnCloseJob::with_memory_limit)
        .and_then(|job| job.assign(child).map(|()| job))
        .map_err(|error| {
            let _ = alpha2_os::kill_process_tree(child);
            let _ = child.wait();
            StartError(format!(
                "the {} could not join its kill-on-close job: {error}",
                kind.title
            ))
        })
}

fn drain_lines(stream: impl Read, longest: usize, mut line: impl FnMut(&[u8])) {
    let mut reader = BufReader::new(stream);
    let mut held = Vec::new();
    loop {
        let (consumed, ended) = match reader.fill_buf() {
            Ok([]) | Err(_) => break,
            Ok(available) => {
                let newline = available.iter().position(|byte| *byte == b'\n');
                let take = newline.map_or(available.len(), |at| at + 1);
                let room = (longest + 1).saturating_sub(held.len());
                held.extend_from_slice(&available[..take.min(room)]);
                (take, newline.is_some())
            }
        };
        reader.consume(consumed);
        if ended {
            line(without_end(&held));
            held.clear();
        }
    }
    if !held.is_empty() {
        line(without_end(&held));
    }
}

fn without_end(line: &[u8]) -> &[u8] {
    let text = line.strip_suffix(b"\n").unwrap_or(line);
    text.strip_suffix(b"\r").unwrap_or(text)
}

#[cfg(unix)]
type Channel = (WorkerInput, WorkerOutput);

#[cfg(not(unix))]
struct Channel;

#[cfg(unix)]
fn open_channel(spawn: &mut Command) -> std::io::Result<Channel> {
    use std::os::fd::OwnedFd;
    let (host, worker) = std::os::unix::net::UnixStream::pair()?;
    spawn
        .stdin(Stdio::from(OwnedFd::from(worker.try_clone()?)))
        .stdout(Stdio::from(OwnedFd::from(worker)));
    Ok((host.try_clone()?, host))
}

#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "the socket pair of Unix may fail")]
fn open_channel(spawn: &mut Command) -> std::io::Result<Channel> {
    spawn.stdin(Stdio::piped()).stdout(Stdio::piped());
    Ok(Channel)
}

#[cfg(unix)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the pipes of other platforms may be missing"
)]
const fn channel_ends(channel: Channel, _child: &mut Child) -> Option<(WorkerInput, WorkerOutput)> {
    Some(channel)
}

#[cfg(not(unix))]
fn channel_ends(_channel: Channel, child: &mut Child) -> Option<(WorkerInput, WorkerOutput)> {
    Some((child.stdin.take()?, child.stdout.take()?))
}

fn write_message(
    input: &mut WorkerInput,
    tag: u8,
    parts: &[&[u8]],
    region: Option<&dyn HandedRegion>,
) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(region) = region {
        let mut frame = Vec::new();
        write_frame(&mut frame, tag, parts)?;
        return alpha2_os::write_with_descriptor(input, &frame, region.descriptor());
    }
    #[cfg(not(unix))]
    let _ = region;
    write_frame(input, tag, parts)
}

/// A worker process and the thread that watches its cancel and its deadline. Dropping it kills
/// and reaps the process.
pub struct LiveWorker {
    kind: WorkerKind,
    shared: Arc<Shared>,
    input: Option<WorkerInput>,
    output: BufReader<WorkerOutput>,
    sequence: u32,
}

impl fmt::Debug for LiveWorker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LiveWorker")
            .field("kind", &self.kind)
            .field("pid", &self.pid())
            .field("sequence", &self.sequence)
            .finish_non_exhaustive()
    }
}

impl LiveWorker {
    /// Starts `command` in a process tree of its own, with its standard input and output as the
    /// pipes and `cancel` watched. `error_line` gets each line of its standard error, cut after
    /// `longest_line` bytes and one more.
    ///
    /// `memory_limit` is the limit the worker puts on itself with
    /// [`alpha2_os::limit_own_memory`]. Past it and [`alpha2_os::UNSEEN_MEMORY_BYTES`], Windows
    /// refuses the worker memory and, while an exchange runs, a host on macOS kills it.
    ///
    /// # Errors
    /// When the process or one of its threads does not start.
    pub fn start(
        kind: WorkerKind,
        mut command: Command,
        cancel: CancelCheck,
        memory_limit: Option<u64>,
        longest_line: usize,
        error_line: impl FnMut(&[u8]) + Send + 'static,
    ) -> Result<Self, StartError> {
        command.stderr(Stdio::piped());
        alpha2_os::own_process_tree(&mut command);
        super::program::name_as_own(&mut command);
        let channel = open_channel(&mut command)
            .map_err(|error| StartError(format!("the {}'s channel: {error}", kind.title)))?;
        let program = command.get_program().to_owned();
        let spawned = command.spawn();
        drop(command);
        let mut child = spawned.map_err(|error| {
            StartError(format!(
                "the {} {} did not start: {error}",
                kind.title,
                program.display()
            ))
        })?;
        let memory_ceiling =
            memory_limit.map(|limit| limit.saturating_add(alpha2_os::UNSEEN_MEMORY_BYTES));
        let job = join_job(kind, &mut child, memory_ceiling)?;
        let (Some((input, output)), Some(errors)) =
            (channel_ends(channel, &mut child), child.stderr.take())
        else {
            let _ = alpha2_os::kill_process_tree(&mut child);
            let _ = child.wait();
            return Err(StartError(format!("the {} has no pipes", kind.title)));
        };
        let worker = Self {
            kind,
            shared: Arc::new(Shared {
                watch: Mutex::new(Watch {
                    child: Some(child),
                    job: Some(job),
                    cancel: Some(cancel),
                    footprint_limit: memory_ceiling,
                    ends: None,
                    killed: None,
                    done: false,
                }),
                wake: Condvar::new(),
            }),
            input: Some(input),
            output: BufReader::new(output),
            sequence: 0,
        };
        std::thread::Builder::new()
            .name(format!("alpha2-{}-stderr", kind.name))
            .spawn(move || drain_lines(errors, longest_line, error_line))
            .and_then(|_| {
                let watched = Arc::clone(&worker.shared);
                std::thread::Builder::new()
                    .name(format!("alpha2-{}-watch", kind.name))
                    .spawn(move || watcher(&watched))
            })
            .map_err(|error| {
                worker.kill(Killed::Wire);
                StartError(format!("the {}'s threads: {error}", kind.title))
            })?;
        Ok(worker)
    }

    /// Whether the process runs and nothing killed it.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        let mut watch = self.shared.lock();
        if watch.killed.is_some() || watch.done {
            return false;
        }
        match watch.child.as_mut() {
            Some(child) => matches!(alpha2_os::child_exited(child), Ok(false)),
            None => false,
        }
    }

    /// The process id until the process is reaped.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.shared.lock().child.as_ref().map(Child::id)
    }

    /// Watches `cancel` from now on, with no deadline running.
    pub fn watch_cancel(&self, cancel: CancelCheck) {
        {
            let mut watch = self.shared.lock();
            watch.cancel = Some(cancel);
            watch.ends = None;
        }
        self.shared.wake.notify_all();
    }

    /// Watches nothing from now on; whether the worker can take more work.
    #[must_use]
    pub fn unwatch(&self) -> bool {
        let clean = {
            let mut watch = self.shared.lock();
            watch.cancel = None;
            watch.ends = None;
            watch.killed.is_none() && !watch.done
        };
        self.shared.wake.notify_all();
        clean
    }

    /// Kills the worker once `deadline` from now has passed.
    pub fn arm(&self, deadline: Duration) {
        self.shared.lock().ends = Instant::now().checked_add(deadline);
        self.shared.wake.notify_all();
    }

    /// Takes the deadline back.
    pub fn disarm(&self) {
        self.shared.lock().ends = None;
    }

    /// Kills the process tree; the first reason is kept.
    pub fn kill(&self, why: Killed) {
        self.shared.lock().kill(why);
    }

    /// Why the host killed the worker, if it did.
    #[must_use]
    pub fn killed(&self) -> Option<Killed> {
        self.shared.lock().killed
    }

    /// The exit status once the process ends within [`SHUTDOWN_GRACE`]; `None` while it lives,
    /// after the host killed it, or when it was reaped before.
    #[must_use]
    pub fn exit_status(&self) -> Option<ExitStatus> {
        let asked = Instant::now();
        loop {
            {
                let mut watch = self.shared.lock();
                if watch.child.is_none() || watch.killed.is_some() {
                    return None;
                }
                if let Some(status) = watch.reap_ended() {
                    return Some(status);
                }
            }
            if asked.elapsed() >= SHUTDOWN_GRACE {
                return None;
            }
            std::thread::sleep(REAP_POLL);
        }
    }

    /// Counts a request and returns its number, which starts at 1.
    pub const fn next_sequence(&mut self) -> u32 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }

    /// Writes one frame; `region`'s descriptor goes with it on Unix.
    ///
    /// # Errors
    /// [`WireError::Closed`] after the worker was asked to end, or [`WireError::Io`].
    pub fn write(
        &mut self,
        tag: u8,
        parts: &[&[u8]],
        region: Option<&dyn HandedRegion>,
    ) -> Result<(), WireError> {
        match &mut self.input {
            Some(input) => write_message(input, tag, parts, region)
                .map_err(|error| WireError::Io(error.to_string())),
            None => Err(WireError::Closed { clean: true }),
        }
    }

    /// Skips what precedes the worker's magic, see [`skip_to_magic`].
    ///
    /// # Errors
    /// As [`skip_to_magic`].
    pub fn read_magic(&mut self, magic: &[u8; 8]) -> Result<(), WireError> {
        skip_to_magic(&mut self.output, magic)
    }

    /// Reads one frame of at most `max` payload bytes.
    ///
    /// # Errors
    /// As [`read_frame`].
    pub fn read(&mut self, max: usize) -> Result<Frame, WireError> {
        read_frame(&mut self.output, max)
    }

    /// The payload of the frame that hands `region` to the worker, which reads it with
    /// [`super::take_region`]: the `u64` length, and on Windows the `u64` value of a handle
    /// duplicated into the worker.
    ///
    /// # Errors
    /// When the handle cannot be duplicated (Windows).
    pub fn region_payload(&self, region: &dyn HandedRegion) -> std::io::Result<Vec<u8>> {
        let length = u64::try_from(region.len())
            .unwrap_or(u64::MAX)
            .to_le_bytes();
        #[cfg(windows)]
        {
            let watch = self.shared.lock();
            let child = watch
                .child
                .as_ref()
                .ok_or_else(|| std::io::Error::other("the worker has ended"))?;
            Ok([length, region.share_with(child)?.to_le_bytes()].concat())
        }
        #[cfg(not(windows))]
        Ok(length.to_vec())
    }

    fn ask_to_end(&mut self) -> bool {
        let Some(mut input) = self.input.take() else {
            return false;
        };
        let _ = write_frame(&mut input, self.kind.shutdown, &[]);
        true
    }

    /// Asks the process to end and waits for it, killing it past [`SHUTDOWN_GRACE`].
    pub fn terminate(mut self) {
        self.ask_to_end();
        let Released { child, job, killed } = self.shared.end_watch();
        if let Some(mut child) = child {
            reap(self.kind, &mut child, job, !killed);
        }
    }

    /// Asks the process to end and leaves it to a thread, which kills it past [`SHUTDOWN_GRACE`].
    /// Does nothing the second time.
    pub fn finish(&mut self) {
        if !self.ask_to_end() {
            return;
        }
        let Released { child, job, killed } = self.shared.end_watch();
        let Some(child) = child else {
            return;
        };
        let name = self.kind.name;
        spawn_reaper(self.kind, child, job, !killed, |run| {
            std::thread::Builder::new()
                .name(format!("alpha2-{name}-reap"))
                .spawn(run)
                .map(|_| ())
        });
    }
}

impl Drop for LiveWorker {
    fn drop(&mut self) {
        drop(self.input.take());
        let mut released = self.shared.end_watch();
        if let Some(child) = released.child.as_mut() {
            let _ = alpha2_os::kill_process_tree(child);
            let _ = child.wait();
        }
    }
}

/// Reaps `child`, which was asked to end, on the thread `spawn` starts; when that fails, kills
/// and reaps it here. An end other than the asked one is written as a diagnostic when `report`.
pub fn spawn_reaper(
    kind: WorkerKind,
    child: Child,
    job: Option<KillOnCloseJob>,
    report: bool,
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
) {
    let target = Arc::new(Mutex::new(Some((child, job))));
    let thread_target = Arc::clone(&target);
    let reaped = spawn(Box::new(move || {
        if let Some((mut child, job)) = thread_target
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            reap(kind, &mut child, job, report);
        }
    }));
    if let Err(error) = reaped {
        alpha2_os::diagnostic!("{}: the worker's reaper did not start: {error}", kind.name);
        if let Some((mut child, _job)) =
            target.lock().unwrap_or_else(PoisonError::into_inner).take()
        {
            let _ = alpha2_os::kill_process_tree(&mut child);
            let _ = child.wait();
        }
    }
}

fn reap(kind: WorkerKind, child: &mut Child, _job: Option<KillOnCloseJob>, report: bool) {
    let asked = Instant::now();
    loop {
        match alpha2_os::child_exited(child) {
            Ok(true) => {
                let _ = alpha2_os::kill_process_tree(child);
                match child.wait() {
                    Ok(status) if report && !status.success() => {
                        alpha2_os::diagnostic!(
                            "{}: the worker ended with {status} after its last reply",
                            kind.name
                        );
                    }
                    _ => {}
                }
                break;
            }
            Ok(false) if asked.elapsed() < SHUTDOWN_GRACE => std::thread::sleep(REAP_POLL),
            Ok(false) | Err(_) => {
                alpha2_os::diagnostic!(
                    "{}: the worker did not end within {} ms of its last reply; killed",
                    kind.name,
                    SHUTDOWN_GRACE.as_millis()
                );
                let _ = alpha2_os::kill_process_tree(child);
                let _ = child.wait();
                break;
            }
        }
    }
}
