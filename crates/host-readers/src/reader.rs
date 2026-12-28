use std::fs::File;
use std::io::{BufReader, BufWriter, Write as _};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use alpha2_extensions::{
    ExtensionError, FramePixels, FrameShape, FrameShare, Registry, ResourceResolver,
    SharedResolver, VisualFrame, VisualSource,
};
use alpha2_host_worker::{
    BROKEN_WIRE_EXIT, Frame, Input, WireError, descriptors_pending, enter, read_frame, take_region,
    write_frame,
};
use alpha2_model::ProviderSource;
use alpha2_os::MappedRegionMut;
use alpha2_time::MediaTime;

use crate::protocol::{
    self, Failure, FontRefusal, HostMessage, MAX_MESSAGE_BYTES, MAX_PART_BYTES, MAX_QUESTIONS,
    Picture, PixelLayout, Place, ReaderMessage, tag,
};

fn end() -> ! {
    alpha2_os::exit_without_handlers(BROKEN_WIRE_EXIT)
}

struct Wire {
    input: BufReader<Input>,
    output: BufWriter<File>,
}

impl Wire {
    fn next(&mut self) -> Frame {
        match read_frame(&mut self.input, MAX_MESSAGE_BYTES) {
            Ok(frame) if frame.tag != tag::REGION && descriptors_pending(&self.input) => end(),
            Ok(frame) if frame.tag == tag::SHUTDOWN => alpha2_os::exit_without_handlers(0),
            Ok(frame) => frame,
            Err(WireError::Closed { clean: true }) => alpha2_os::exit_without_handlers(0),
            Err(_) => end(),
        }
    }

    fn message(&mut self) -> HostMessage {
        let frame = self.next();
        if frame.tag != tag::MESSAGE {
            end();
        }
        protocol::parse_host(&frame.payload).unwrap_or_else(|_| end())
    }

    fn bytes(&mut self, length: u64) -> Arc<[u8]> {
        let Ok(length) = usize::try_from(length) else {
            end();
        };
        let mut bytes: Arc<[u8]> = std::iter::repeat_n(0, length).collect();
        let Some(mut rest) = Arc::get_mut(&mut bytes) else {
            end();
        };
        while !rest.is_empty() {
            let part = self.next();
            if part.tag != tag::BYTES || part.payload.is_empty() || part.payload.len() > rest.len()
            {
                end();
            }
            let (filled, left) = rest.split_at_mut(part.payload.len());
            filled.copy_from_slice(&part.payload);
            rest = left;
        }
        bytes
    }

    fn write(&mut self, message: &ReaderMessage) {
        let Ok(payload) = serde_json::to_vec(message) else {
            end();
        };
        if write_frame(&mut self.output, tag::MESSAGE, &[&payload]).is_err() {
            end();
        }
    }

    fn answer(&mut self, sequence: u32, message: &ReaderMessage) {
        let Ok(payload) = serde_json::to_vec(message) else {
            end();
        };
        if payload.len() > MAX_MESSAGE_BYTES {
            self.write(&ReaderMessage::Failed {
                sequence,
                failure: Failure::from(&ExtensionError::Budget(
                    "the description of the file is too long".to_owned(),
                )),
            });
        } else if write_frame(&mut self.output, tag::MESSAGE, &[&payload]).is_err() {
            end();
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for part in bytes.chunks(MAX_PART_BYTES) {
            if write_frame(&mut self.output, tag::BYTES, &[part]).is_err() {
                end();
            }
        }
    }
}

struct KeptFonts {
    digest: String,
    files: Vec<Arc<[u8]>>,
}

struct Host {
    wire: Mutex<Wire>,
    fonts: Mutex<Option<KeptFonts>>,
    questions: AtomicUsize,
}

impl Host {
    fn wire(&self) -> MutexGuard<'_, Wire> {
        self.wire.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn may_ask(&self) -> bool {
        self.questions.fetch_add(1, Ordering::Relaxed) < MAX_QUESTIONS
    }

    fn font_bytes(&self) -> u64 {
        self.fonts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map_or(0, |kept| {
                kept.files.iter().map(|file| file.len() as u64).sum()
            })
    }
}

impl ResourceResolver for Host {
    fn bytes(&self, locator: &str) -> Result<Arc<[u8]>, ExtensionError> {
        if !self.may_ask() {
            return Err(ExtensionError::Budget(format!(
                "a file that names more than {MAX_QUESTIONS} others"
            )));
        }
        let mut wire = self.wire();
        wire.write(&ReaderMessage::Need {
            locator: locator.to_owned(),
        });
        match wire.message() {
            HostMessage::Resource { bytes } => Ok(wire.bytes(bytes)),
            HostMessage::NoResource { failure } => Err(failure.into()),
            _ => end(),
        }
    }

    fn fonts(&self) -> Vec<Arc<[u8]>> {
        let mut kept = self.fonts.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.may_ask() {
            return Vec::new();
        }
        let mut wire = self.wire();
        wire.write(&ReaderMessage::NeedFonts {
            held: kept.as_ref().map(|kept| kept.digest.clone()),
        });
        match wire.message() {
            HostMessage::Fonts { lengths, digest } => {
                *kept = None;
                let files = lengths
                    .into_iter()
                    .map(|length| wire.bytes(length))
                    .collect::<Vec<_>>();
                *kept = Some(KeptFonts {
                    digest,
                    files: files.clone(),
                });
                files
            }
            HostMessage::SameFonts => kept
                .as_ref()
                .map_or_else(|| end(), |kept| kept.files.clone()),
            _ => end(),
        }
    }
}

struct OpenDocument {
    source: Box<dyn VisualSource>,
    share: FrameShare,
    shown: Option<Shown>,
    #[cfg(feature = "fault-files")]
    fault: Option<Arc<[u8]>>,
}

#[derive(PartialEq)]
enum Shown {
    Rendered(FramePixels),
    Drawn(FrameShape),
}

struct Reader {
    registry: Registry,
    host: Arc<Host>,
    open: Option<OpenDocument>,
    region: Option<MappedRegionMut>,
    streams: bool,
}

/// Reads files for the host that started this process, whose last argument is the memory limit in
/// bytes. Call it from a hidden subcommand, before anything opens a descriptor; it never returns.
///
/// The memory limit is exact when [`alpha2_os::LimitedAllocator`] is the global allocator.
pub fn main() -> ! {
    let (input, output) = enter("source reader");
    let Some(memory_limit) = std::env::args()
        .next_back()
        .and_then(|limit| limit.parse::<u64>().ok())
        .filter(|limit| *limit > 0)
    else {
        alpha2_os::diagnostic!("source reader: the last argument is no memory limit");
        end();
    };
    if let Err(error) = alpha2_os::limit_own_memory(memory_limit) {
        alpha2_os::diagnostic!("source reader: its memory limit: {error}");
        end();
    }
    let mut wire = Wire { input, output };
    if wire.output.write_all(&protocol::MAGIC).is_err() {
        end();
    }
    wire.write(&ReaderMessage::Hello {
        wire: protocol::READER_WIRE_VERSION,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        memory_limit,
    });
    let mut reader = Reader {
        registry: Registry::with_defaults(),
        host: Arc::new(Host {
            wire: Mutex::new(wire),
            fonts: Mutex::new(None),
            questions: AtomicUsize::new(0),
        }),
        open: None,
        region: None,
        streams: false,
    };
    loop {
        reader.serve();
    }
}

impl Reader {
    fn serve(&mut self) {
        let message = self.host.wire().message();
        self.host.questions.store(0, Ordering::Relaxed);
        match message {
            HostMessage::Open {
                sequence,
                source,
                bytes,
                share,
            } => {
                self.open = None;
                let bytes = bytes.map(|length| self.host.wire().bytes(length));
                let opened = self.open(sequence, &source, bytes, share);
                self.answer(sequence, opened);
            }
            HostMessage::Render {
                sequence,
                ticks,
                fit,
                share,
            } => self.render(sequence, MediaTime::from_ticks(ticks), fit, share),
            HostMessage::Probe { sequence, bytes } => {
                let bytes = self.host.wire().bytes(bytes);
                #[cfg(feature = "fault-files")]
                crate::faults::run(&bytes, "probe");
                let probed =
                    self.registry
                        .probe(&bytes)
                        .transpose()
                        .map(|found| ReaderMessage::Probed {
                            sequence,
                            report: found.map(|(_, mut report)| {
                                report.diagnostics =
                                    protocol::bounded_diagnostics(&report.diagnostics);
                                report
                            }),
                        });
                self.answer(sequence, probed);
            }
            HostMessage::Font { sequence, bytes } => {
                let bytes = self.host.wire().bytes(bytes);
                #[cfg(feature = "fault-files")]
                crate::faults::run(&bytes, "font");
                let refusal = alpha2_text::check_font_file("", &bytes)
                    .and_then(|faces| alpha2_text::read_whole_font(&faces))
                    .err()
                    .map(|(face, error)| FontRefusal {
                        face,
                        reason: error.to_string(),
                    });
                self.answer(sequence, Ok(ReaderMessage::FontRead { sequence, refusal }));
            }
            HostMessage::Reset { sequence } => {
                self.open = None;
                self.region = None;
                self.streams = false;
                let live = alpha2_os::live_bytes().saturating_sub(self.host.font_bytes());
                self.answer(sequence, Ok(ReaderMessage::Closed { sequence, live }));
            }
            _ => end(),
        }
    }

    fn answer(&self, sequence: u32, answer: Result<ReaderMessage, ExtensionError>) {
        let message = answer.unwrap_or_else(|error| ReaderMessage::Failed {
            sequence,
            failure: Failure::from(&error),
        });
        self.host.wire().answer(sequence, &message);
    }

    fn open(
        &mut self,
        sequence: u32,
        source: &ProviderSource,
        bytes: Option<Arc<[u8]>>,
        share: u64,
    ) -> Result<ReaderMessage, ExtensionError> {
        #[cfg(feature = "fault-files")]
        let fault = bytes.clone();
        #[cfg(feature = "fault-files")]
        if let Some(fault) = &fault {
            crate::faults::run(fault, "open");
        }
        let share = FrameShare::new(usize::try_from(share).unwrap_or(usize::MAX));
        let resolver = Arc::clone(&self.host) as SharedResolver;
        let source = self.registry.open_within(source, bytes, resolver, &share)?;
        let mut report = source.report().clone();
        report.diagnostics = protocol::bounded_diagnostics(&report.diagnostics);
        let resident = source.resident_bytes() as u64;
        self.streams = false;
        self.open = Some(OpenDocument {
            source,
            share,
            shown: None,
            #[cfg(feature = "fault-files")]
            fault,
        });
        Ok(ReaderMessage::Opened {
            sequence,
            report,
            resident,
        })
    }

    fn render(&mut self, sequence: u32, time: MediaTime, fit: (u32, u32), share: u64) {
        let Some(document) = &mut self.open else {
            end();
        };
        #[cfg(feature = "fault-files")]
        if let Some(fault) = &document.fault {
            crate::faults::run(fault, "render");
        }
        document
            .share
            .set(usize::try_from(share).unwrap_or(usize::MAX));
        match document.source.shape(time, fit) {
            Some(Ok(next)) => {
                let drawn = self.draw(sequence, next);
                return drawn.unwrap_or_else(|error| self.answer(sequence, Err(error)));
            }
            Some(Err(error)) => return self.answer(sequence, Err(error)),
            None => {}
        }
        let frame = match document.source.render(time, fit) {
            Ok(frame) => frame,
            Err(error) => return self.answer(sequence, Err(error)),
        };
        let resident = document.source.resident_bytes() as u64;
        let format = match &frame.pixels {
            FramePixels::Rgba8(_) => PixelLayout::Rgba8,
            FramePixels::LinearF16(_) => PixelLayout::LinearF16,
            _ => {
                let unknown = ExtensionError::Unsupported("frames of another precision".into());
                return self.answer(sequence, Err(unknown));
            }
        };
        let same = document
            .shown
            .as_ref()
            .is_some_and(|shown| is_same(shown, &frame.pixels));
        document.shown = Some(Shown::Rendered(frame.pixels.clone()));
        let length = frame.pixels.byte_len();
        let place = if same {
            Place::Same
        } else if let Some(memory) = self.region(length) {
            write_pixels(&frame.pixels, &mut memory[..length]);
            Place::Region {
                offset: 0,
                length: length as u64,
            }
        } else {
            Place::Stream {
                length: length as u64,
            }
        };
        let picture = describe(&frame, format);
        self.answer(
            sequence,
            Ok(ReaderMessage::Drawn {
                sequence,
                picture,
                place,
                resident,
            }),
        );
        if matches!(place, Place::Stream { .. }) {
            match &frame.pixels {
                FramePixels::Rgba8(pixels) => self.host.wire().write_bytes(pixels),
                other => {
                    let mut bytes = vec![0; length];
                    write_pixels(other, &mut bytes);
                    self.host.wire().write_bytes(&bytes);
                }
            }
        }
    }

    fn draw(&mut self, sequence: u32, shape: FrameShape) -> Result<(), ExtensionError> {
        let length = shape.byte_len();
        let same = self
            .open
            .as_ref()
            .is_some_and(|document| document.shown == Some(Shown::Drawn(shape)));
        let in_region = !same && self.region(length).is_some();
        let Some(document) = &mut self.open else {
            end();
        };
        let mut streamed = Vec::new();
        let place = if same {
            Place::Same
        } else {
            let stated = length as u64;
            let region = self.region.as_mut().filter(|_| in_region);
            let (memory, place) = if let Some(region) = region {
                let memory = &mut region.as_mut_slice()[..length];
                memory.fill(0);
                let place = Place::Region {
                    offset: 0,
                    length: stated,
                };
                (memory, place)
            } else {
                streamed.resize(length, 0);
                (streamed.as_mut_slice(), Place::Stream { length: stated })
            };
            #[cfg(feature = "fault-files")]
            if let Some(fault) = &document.fault {
                crate::faults::run(fault, &format!("draw{}", shape.index));
            }
            document.source.draw(&shape, memory)?;
            document.shown = Some(Shown::Drawn(shape));
            place
        };
        let drawn = ReaderMessage::Drawn {
            sequence,
            picture: Picture {
                width: shape.width,
                height: shape.height,
                format: PixelLayout::Rgba8,
                index: shape.index,
                start: shape.start.ticks(),
                end: shape.end.map(MediaTime::ticks),
                diagnostics: Vec::new(),
            },
            place,
            resident: document.source.resident_bytes() as u64,
        };
        self.answer(sequence, Ok(drawn));
        if !streamed.is_empty() {
            self.host.wire().write_bytes(&streamed);
        }
        Ok(())
    }

    fn region(&mut self, length: usize) -> Option<&mut [u8]> {
        if self
            .region
            .as_ref()
            .is_none_or(|region| region.len() < length)
            && !self.streams
        {
            self.region = None;
            let mut wire = self.host.wire();
            wire.write(&ReaderMessage::NeedRegion {
                bytes: length as u64,
            });
            let frame = wire.next();
            if frame.tag == tag::REGION {
                let Some((handle, len)) = take_region(&mut wire.input, &frame.payload) else {
                    end();
                };
                self.region = MappedRegionMut::open(handle, len).ok();
            } else if !matches!(
                protocol::parse_host(&frame.payload),
                Ok(HostMessage::NoRegion)
            ) {
                end();
            }
            self.streams = self.region.is_none();
        }
        self.region
            .as_mut()
            .filter(|region| region.len() >= length)
            .map(MappedRegionMut::as_mut_slice)
    }
}

fn is_same(shown: &Shown, pixels: &FramePixels) -> bool {
    match (shown, pixels) {
        (Shown::Rendered(FramePixels::Rgba8(shown)), FramePixels::Rgba8(pixels)) => {
            Arc::ptr_eq(shown, pixels)
        }
        (Shown::Rendered(FramePixels::LinearF16(shown)), FramePixels::LinearF16(pixels)) => {
            Arc::ptr_eq(shown, pixels)
        }
        _ => false,
    }
}

fn write_pixels(pixels: &FramePixels, into: &mut [u8]) {
    match pixels {
        FramePixels::Rgba8(pixels) => into.copy_from_slice(pixels),
        FramePixels::LinearF16(halves) => {
            for (into, half) in into.as_chunks_mut::<2>().0.iter_mut().zip(halves.iter()) {
                *into = half.to_ne_bytes();
            }
        }
        _ => end(),
    }
}

fn describe(frame: &VisualFrame, format: PixelLayout) -> Picture {
    Picture {
        width: frame.width,
        height: frame.height,
        format,
        index: frame.index,
        start: frame.start.ticks(),
        end: frame.end.map(MediaTime::ticks),
        diagnostics: protocol::bounded_diagnostics(&frame.diagnostics),
    }
}
