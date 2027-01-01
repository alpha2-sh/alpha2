pub(crate) mod corpus;
pub(crate) mod cut;
mod demux;
mod edits;
mod layout;
mod mux;
mod sound;
mod write;

use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::{ContainerReader, Packet, TrackId};

pub(crate) fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus")
}

pub(crate) fn cases_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases")
}

pub(super) fn expected() -> serde_json::Value {
    let text = std::fs::read_to_string(cases_dir().join("container-mp4-expected.json"))
        .expect("container-mp4-expected.json");
    serde_json::from_str(&text).expect("expected JSON")
}

/// The inputs under `tests/corpus/hostile/<target>/`, in that fuzz target's layout, by name.
pub(crate) fn hostile_inputs(target: &str) -> Vec<(String, Vec<u8>)> {
    let dir = corpus_dir().join("hostile").join(target);
    let mut inputs = std::fs::read_dir(&dir)
        .expect("hostile inputs")
        .map(|entry| {
            let path = entry.expect("entry").path();
            let name = path
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned();
            (name, std::fs::read(&path).expect("read"))
        })
        .collect::<Vec<_>>();
    inputs.sort();
    assert!(!inputs.is_empty(), "{}", dir.display());
    inputs
}

/// Every packet of `track`, in decode order.
pub(crate) fn packets(reader: &mut dyn ContainerReader, track: TrackId) -> Vec<Packet> {
    let mut packets = Vec::new();
    while let Some(packet) = reader.next_packet(track).expect("packet") {
        packets.push(packet);
    }
    packets
}

/// An in-memory file the test keeps a handle to after the writer is done with it.
#[derive(Clone, Default)]
pub(crate) struct Shared(Arc<Mutex<Cursor<Vec<u8>>>>);

impl Shared {
    pub(crate) fn contents(&self) -> Vec<u8> {
        self.0.lock().expect("buffer").get_ref().clone()
    }
}

impl Read for Shared {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.0.lock().expect("buffer").read(buffer)
    }
}

impl Write for Shared {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("buffer").write(buffer)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Seek for Shared {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        self.0.lock().expect("buffer").seek(position)
    }
}
