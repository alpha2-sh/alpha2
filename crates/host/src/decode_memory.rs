use alpha2_eval::SourceRead;
use alpha2_media::SourceId;

use crate::config::{decoder_session_bytes, hardware_session_bytes};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecoderDemand {
    pub frame_bytes: u64,
    pub software_reads: usize,
    pub hardware_reads: usize,
    pub hardware_threads: i64,
    pub falls_back: bool,
    pub shares_memory: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecoderShape {
    pub sessions: usize,
    pub threads: i64,
}

impl DecoderDemand {
    pub fn session_bytes(&self, shape: DecoderShape) -> u64 {
        let software = if self.hardware_reads == 0 {
            shape.sessions
        } else {
            self.software_reads.min(shape.sessions)
        };
        let hardware = shape.sessions - software;
        let of = |sessions: usize, bytes: u64| {
            bytes.saturating_mul(u64::try_from(sessions).unwrap_or(u64::MAX))
        };
        of(
            software + usize::from(self.falls_back),
            decoder_session_bytes(self.frame_bytes, shape.threads),
        )
        .saturating_add(of(
            hardware,
            hardware_session_bytes(
                self.frame_bytes,
                shape.threads.min(self.hardware_threads),
                self.shares_memory,
            ),
        ))
    }

    pub fn queue_bytes(&self) -> u64 {
        let on_gpu = if self.shares_memory {
            self.hardware_reads
        } else {
            0
        };
        self.frame_bytes.saturating_mul(
            u64::try_from(self.software_reads.saturating_add(on_gpu)).unwrap_or(u64::MAX),
        )
    }

    pub fn fitted(&self, most: DecoderShape, sessions_given: bool, room: u64) -> DecoderShape {
        let reads = self.software_reads.saturating_add(self.hardware_reads);
        let least = if sessions_given {
            most.sessions
        } else {
            most.sessions.min(reads.max(1))
        };
        let fits = |sessions: usize, threads: i64| {
            self.session_bytes(DecoderShape { sessions, threads }) <= room
        };
        let threads = (1..=most.threads.max(1))
            .rev()
            .find(|&threads| fits(least, threads));
        let sessions = match threads {
            Some(threads) => (least..=most.sessions)
                .rev()
                .find(|&sessions| fits(sessions, threads))
                .unwrap_or(least),
            None if sessions_given => least,
            None => (1..=least)
                .rev()
                .find(|&sessions| fits(sessions, 1))
                .unwrap_or(1),
        };
        DecoderShape {
            sessions,
            threads: threads.unwrap_or(1),
        }
    }
}

pub fn peak_reads(reads: &[SourceRead], counted: impl Fn(&SourceId) -> bool) -> usize {
    let mut events = reads
        .iter()
        .filter(|read| counted(&read.source_id))
        .flat_map(|read| [(read.span.start(), 1), (read.span.end(), -1)])
        .collect::<Vec<(_, isize)>>();
    events.sort_unstable();
    let mut open = 0_usize;
    let mut peak = 0;
    for (_, change) in events {
        open = open.saturating_add_signed(change);
        peak = peak.max(open);
    }
    peak
}

#[cfg(test)]
#[path = "decode_memory_tests.rs"]
mod tests;
