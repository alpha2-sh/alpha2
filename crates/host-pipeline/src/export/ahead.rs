//! Streams opened before the frame that reads them is due.

use std::collections::HashSet;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use alpha2_engine::EngineProject;
use alpha2_media::{CancelToken, SourceId};
use alpha2_time::{MediaTime, TimeRange};

use super::run::{Cursor, SourceError, SourceStream, StreamSources};
use crate::cursor::{DecodeCursorKey, decode_cursor_key, decodes_on};

/// Opens a source's stream on any thread.
pub type SharedOpener =
    Arc<dyn Fn(&SourceId) -> Result<SourceStream, SourceError> + Send + Sync + 'static>;

/// The opener of [`StreamSources::shared`].
pub type BoxedOpener =
    Box<dyn FnMut(&SourceId) -> Result<SourceStream, SourceError> + Send + 'static>;

const WAIT_STEP: Duration = Duration::from_millis(1);

pub(super) struct Opening {
    cursor: DecodeCursorKey,
    time: MediaTime,
    cancel: CancelToken,
    thread: Option<JoinHandle<Result<Cursor, SourceError>>>,
}

impl Opening {
    fn start(
        open: SharedOpener,
        next: Next,
        idle: Option<Cursor>,
    ) -> Result<Self, (DecodeCursorKey, MediaTime)> {
        let Next { cursor, time, .. } = next;
        let cancel = CancelToken::default();
        let (source, token) = (cursor.0.clone(), cancel.clone());
        let thread = std::thread::Builder::new()
            .name("alpha2-open-ahead".into())
            .spawn(move || {
                let mut entry = match idle {
                    Some(entry) => entry,
                    None => Cursor::opened(open(&source)?, 0),
                };
                entry.stand_at(time, &token)?;
                Ok(entry)
            });
        match thread {
            Ok(thread) => Ok(Self {
                cursor,
                time,
                cancel,
                thread: Some(thread),
            }),
            Err(_) => Err((cursor, time)),
        }
    }

    pub(super) fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    fn leads_to(&self, cursor: &DecodeCursorKey, time: MediaTime) -> bool {
        self.cursor == *cursor && !self.cancel.is_cancelled() && decodes_on(self.time, time)
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) struct Spare {
    pub(super) cursor: DecodeCursorKey,
    pub(super) ready_at: Option<MediaTime>,
    pub(super) entry: Cursor,
}

struct Next {
    cursor: DecodeCursorKey,
    time: MediaTime,
    parked: Option<DecodeCursorKey>,
}

impl StreamSources<BoxedOpener> {
    /// Opens sources with `open`, which [`Self::open_ahead`] also calls on a thread of its own.
    #[must_use]
    pub fn shared(open: SharedOpener) -> Self {
        let mut sources = Self::new(boxed(Arc::clone(&open)));
        sources.shared = Some(open);
        sources
    }

    /// Opens the sources read from now on with `open`; open cursors stay.
    pub fn set_shared_opener(&mut self, open: SharedOpener) {
        self.set_opener(boxed(Arc::clone(&open)));
        self.shared = Some(open);
        self.refused.clear();
    }
}

fn boxed(open: SharedOpener) -> BoxedOpener {
    Box::new(move |source| open(source))
}

impl<F> StreamSources<F> {
    /// Opens the stream of the next cursor that starts to read `snapshot` after `now` and until
    /// `until` on a thread of its own, up to the frame it starts with, unless an open stream leads
    /// there. With `looped`, what follows its end is its start. One is opened at a time: call this
    /// after each frame drawn while playing forward. A failure is met again by the frame that
    /// needs the stream. Does nothing without [`Self::with_reads`] and [`Self::shared`].
    pub fn open_ahead(
        &mut self,
        snapshot: &EngineProject,
        (now, until): (MediaTime, MediaTime),
        looped: Option<TimeRange>,
    ) {
        self.adopt_opened();
        if self.opening.is_some() {
            return;
        }
        let Some(open) = self.shared.clone() else {
            return;
        };
        let Some(next) = self.next_to_open(snapshot, (now, until), looped) else {
            return;
        };
        let idle = self.take_idle(&next);
        if idle.is_none() && !self.has_room(now) {
            return;
        }
        match Opening::start(open, next, idle) {
            Ok(opening) => self.opening = Some(opening),
            Err(refused) => {
                self.refused.insert(refused);
            }
        }
    }

    /// Gives up the stream being opened ahead, and keeps those already open for any cursor of
    /// their source.
    pub fn cancel_ahead(&mut self) {
        self.give_up_opening(|_| true);
        for spare in &mut self.spares {
            spare.ready_at = None;
        }
        self.refused.clear();
    }

    /// The cursor whose stream is being opened ahead.
    #[must_use]
    pub fn opening_ahead(&self) -> Option<&DecodeCursorKey> {
        self.opening
            .as_ref()
            .filter(|opening| !opening.cancel.is_cancelled())
            .map(|opening| &opening.cursor)
    }

    pub(super) fn give_up_opening(&self, given_up: impl Fn(&DecodeCursorKey) -> bool) {
        if let Some(opening) = self.opening.as_ref()
            && given_up(&opening.cursor)
        {
            opening.cancel.cancel();
        }
    }

    pub(super) fn adopt_opened(&mut self) {
        let Some(mut opening) = self.opening.take_if(|opening| opening.is_finished()) else {
            return;
        };
        let opened = opening.thread.take().map(JoinHandle::join);
        if opening.cancel.is_cancelled() {
            return;
        }
        let (cursor, time) = (opening.cursor.clone(), opening.time);
        let Some(Ok(Ok(entry))) = opened else {
            self.refused.insert((cursor, time));
            return;
        };
        self.note_opened(&cursor.0, &entry.stream);
        if !entry.is_video() {
            self.streams.entry(cursor).or_insert(entry);
            return;
        }
        for spare in &mut self.spares {
            if spare.cursor == cursor {
                spare.ready_at = None;
            }
        }
        self.spares.push(Spare {
            cursor,
            ready_at: Some(time),
            entry,
        });
    }

    pub(super) fn await_opening(
        &mut self,
        cursor: &DecodeCursorKey,
        time: MediaTime,
        cancel: &CancelToken,
    ) -> Result<(), SourceError> {
        while self
            .opening
            .as_ref()
            .is_some_and(|opening| opening.leads_to(cursor, time) && !opening.is_finished())
        {
            if cancel.is_cancelled() {
                return Err(SourceError::Cancelled);
            }
            std::thread::sleep(WAIT_STEP);
        }
        self.adopt_opened();
        Ok(())
    }

    pub(super) fn take_ready(
        &mut self,
        cursor: &DecodeCursorKey,
        time: MediaTime,
    ) -> Option<Cursor> {
        let ready = self.spares.iter().position(|spare| {
            spare.cursor == *cursor && spare.ready_at.is_some_and(|ready| decodes_on(ready, time))
        })?;
        Some(self.spares.swap_remove(ready).entry)
    }

    pub(super) fn take_idle_spare(&mut self, source: &SourceId) -> Option<Cursor> {
        let idle = self
            .spares
            .iter()
            .position(|spare| spare.cursor.0 == *source && spare.ready_at.is_none())?;
        Some(self.spares.swap_remove(idle).entry)
    }

    fn take_idle(&mut self, next: &Next) -> Option<Cursor> {
        self.take_idle_spare(&next.cursor.0).or_else(|| {
            let parked = next.parked.as_ref()?;
            self.streams.remove(parked)
        })
    }

    fn has_room(&mut self, now: MediaTime) -> bool {
        let Some(limit) = self.session_limit else {
            return true;
        };
        while self.open_streams() >= limit {
            if self.close_idle_spare() {
                continue;
            }
            let reads = self.reads.as_ref();
            let unread = self
                .streams
                .iter()
                .filter(|(cursor, entry)| {
                    let read = reads.is_none_or(|reads| reads.next_read(cursor, now) == Some(now));
                    entry.is_video() && (entry.parked || !read)
                })
                .min_by_key(|(cursor, entry)| (!entry.parked, entry.used, *cursor))
                .map(|(cursor, _)| cursor.clone());
            let Some(unread) = unread else {
                return false;
            };
            self.close_stream(&unread);
        }
        true
    }

    fn next_to_open(
        &self,
        snapshot: &EngineProject,
        (now, until): (MediaTime, MediaTime),
        looped: Option<TimeRange>,
    ) -> Option<Next> {
        let reads = self.reads.as_ref()?;
        let rate = snapshot.project().settings.frame_rate;
        let frame_at = |time: MediaTime, wrapped: bool| {
            let frame = rate.frame_at_or_before(time)?;
            let start = rate.frame_start(frame)?;
            if start < time && !wrapped {
                rate.frame_start(frame + 1)
            } else {
                Some(start)
            }
        };
        let times_at = |time: MediaTime| {
            let needs = snapshot.frame_needs(time).unwrap_or_default();
            needs
                .iter()
                .map(|need| (decode_cursor_key(need), need.media_time))
                .collect::<Vec<_>>()
        };
        let time_of = |times: &[(DecodeCursorKey, MediaTime)], cursor: &DecodeCursorKey| {
            let found = times.iter().find(|(read, _)| read == cursor);
            found.map(|(_, time)| *time)
        };

        let mut claimed = HashSet::new();
        let mut unserved = None;
        for start in reads.starting_within((now, until), looped) {
            let cursor = start.cursor;
            if self.is_supplied(&cursor.0) || self.is_open_still(&cursor) {
                continue;
            }
            let Some(at) = frame_at(start.at, start.wrapped) else {
                continue;
            };
            let Some(time) = time_of(&times_at(at), &cursor) else {
                continue;
            };
            let waiting = self.spares.iter().any(|spare| {
                spare.cursor == cursor
                    && spare.ready_at.is_some_and(|ready| decodes_on(ready, time))
            });
            let leads = |entry: &Cursor, from: Option<MediaTime>| {
                entry.is_video()
                    && from
                        .or_else(|| entry.position())
                        .is_some_and(|from| decodes_on(from, time))
            };
            let own = self
                .streams
                .get(&cursor)
                .is_some_and(|entry| leads(entry, None));
            if waiting || own {
                continue;
            }
            let before = MediaTime::from_ticks(at.ticks() - 1);
            let last_times = frame_at(before, true).map(times_at).unwrap_or_default();
            let handed_on = self
                .streams
                .iter()
                .filter(|(other, entry)| {
                    other.0 == cursor.0 && **other != cursor && !claimed.contains(*other) && {
                        let ends = !start.wrapped && reads.finished(other, at);
                        let last = if ends {
                            time_of(&last_times, other)
                        } else {
                            None
                        };
                        (entry.parked || ends) && leads(entry, last)
                    }
                })
                .map(|(other, _)| other.clone())
                .min();
            if let Some(handed_on) = handed_on {
                claimed.insert(handed_on);
            } else if unserved.is_none() && !self.refused.contains(&(cursor.clone(), time)) {
                unserved = Some((cursor, time));
            }
        }
        let (cursor, time) = unserved?;
        let parked = self
            .streams
            .iter()
            .filter(|(other, entry)| {
                other.0 == cursor.0 && entry.parked && !claimed.contains(*other)
            })
            .map(|(other, _)| other.clone())
            .min();
        Some(Next {
            cursor,
            time,
            parked,
        })
    }

    fn is_open_still(&self, cursor: &DecodeCursorKey) -> bool {
        let shown = self.stills.get(&cursor.0);
        shown.is_some_and(|still| still.strong_count() > 0)
            || self
                .streams
                .get(cursor)
                .is_some_and(|entry| !entry.is_video())
    }

    #[cfg(feature = "providers")]
    fn is_supplied(&self, source: &SourceId) -> bool {
        self.providers
            .as_ref()
            .is_some_and(|providers| providers.supplies(source))
    }

    #[cfg(not(feature = "providers"))]
    #[expect(clippy::unused_self, reason = "the providers feature reads it")]
    const fn is_supplied(&self, _source: &SourceId) -> bool {
        false
    }
}
