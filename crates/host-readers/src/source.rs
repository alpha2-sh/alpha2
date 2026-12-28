use std::sync::Arc;

use alpha2_extensions::{
    ExtensionError, FramePixels, FrameShare, OpenSource, ProbeReport, SharedResolver, Timing,
    VisualFrame, VisualSource,
};
use alpha2_host_worker::CancelCheck;
use alpha2_model::ProviderSource;
use alpha2_time::MediaTime;

use crate::client::{Answer, current_cancel, wrong_answer};
use crate::pool::{Holder, Lease, Pool, ends_reader};
use crate::protocol::{HostMessage, Picture, PixelLayout, ReaderMessage};

pub(crate) struct ReaderSource {
    pool: Arc<Pool>,
    source: ProviderSource,
    bytes: Option<Arc<[u8]>>,
    resolver: SharedResolver,
    share: FrameShare,
    fit: Option<(u32, u32)>,
    report: ProbeReport,
    holder: Arc<Holder>,
    resident: u64,
    last: Option<((u32, u32), VisualFrame)>,
    failed: Option<ExtensionError>,
}

struct Opened {
    lease: Lease,
    report: ProbeReport,
    resident: u64,
}

fn open_in_reader(
    pool: &Arc<Pool>,
    source: &ProviderSource,
    bytes: Option<&Arc<[u8]>>,
    resolver: &SharedResolver,
    share: &FrameShare,
    cancel: &CancelCheck,
) -> Result<Opened, ExtensionError> {
    let mut lease = Lease::take(pool, cancel)?;
    let answer = lease.reader()?.call(
        |sequence| HostMessage::Open {
            sequence,
            source: source.clone(),
            bytes: bytes.map(|bytes| bytes.len() as u64),
            share: share.bytes() as u64,
        },
        bytes.map(AsRef::as_ref),
        &**resolver,
        cancel,
    );
    match answer {
        Ok(Answer {
            message: ReaderMessage::Opened {
                report, resident, ..
            },
            ..
        }) => Ok(Opened {
            lease,
            report,
            resident,
        }),
        Ok(_) => Err(wrong_answer()),
        Err(error) => {
            lease.settle(Some(&error));
            Err(error)
        }
    }
}

impl ReaderSource {
    pub(crate) fn open(pool: &Arc<Pool>, open: OpenSource<'_>) -> Result<Self, ExtensionError> {
        let opened = open_in_reader(
            pool,
            open.source,
            open.bytes.as_ref(),
            &open.resolver,
            open.share,
            &current_cancel(),
        )?;
        let holder = pool.holder();
        holder.put(opened.lease);
        Ok(Self {
            pool: Arc::clone(pool),
            source: open.source.clone(),
            bytes: open.bytes,
            resolver: open.resolver,
            share: open.share.clone(),
            fit: open.fit,
            report: opened.report,
            holder,
            resident: opened.resident,
            last: None,
            failed: None,
        })
    }

    fn lease(&mut self, cancel: &CancelCheck) -> Result<Lease, ExtensionError> {
        if let Some(lease) = self.holder.take() {
            return Ok(lease);
        }
        let opened = open_in_reader(
            &self.pool,
            &self.source,
            self.bytes.as_ref(),
            &self.resolver,
            &self.share,
            cancel,
        )?;
        self.last = None;
        self.resident = opened.resident;
        Ok(opened.lease)
    }

    fn draw(&mut self, time: MediaTime, fit: (u32, u32)) -> Result<VisualFrame, ExtensionError> {
        let cancel = current_cancel();
        let mut lease = self.lease(&cancel)?;
        let share = self.share.bytes() as u64;
        let answer = lease.reader()?.call(
            |sequence| HostMessage::Render {
                sequence,
                ticks: time.ticks(),
                fit,
                share,
            },
            None,
            &*self.resolver,
            &cancel,
        );
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                if !ends_reader(&error) {
                    self.holder.put(lease);
                }
                return Err(error);
            }
        };
        let ReaderMessage::Drawn {
            picture, resident, ..
        } = answer.message
        else {
            return Err(wrong_answer());
        };
        self.resident = resident;
        let frame = self.frame(picture, answer.pixels)?;
        if self.is_still() {
            lease.settle(None);
            if self.fit == Some(fit) {
                self.bytes = None;
            }
        } else {
            self.holder.put(lease);
        }
        Ok(frame)
    }

    fn frame(
        &self,
        picture: Picture,
        pixels: Option<Arc<[u8]>>,
    ) -> Result<VisualFrame, ExtensionError> {
        let pixels = match (pixels, &self.last) {
            (Some(pixels), _) => match picture.format {
                PixelLayout::Rgba8 => FramePixels::Rgba8(pixels),
                PixelLayout::LinearF16 => FramePixels::LinearF16(
                    pixels
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|half| u16::from_ne_bytes(*half))
                        .collect(),
                ),
            },
            (None, Some((_, last)))
                if (last.width, last.height) == (picture.width, picture.height) =>
            {
                last.pixels.clone()
            }
            _ => return Err(wrong_answer()),
        };
        Ok(VisualFrame::new(
            (picture.width, picture.height),
            pixels,
            picture.index,
            MediaTime::from_ticks(picture.start),
            picture.end.map(MediaTime::from_ticks),
            picture.diagnostics,
        ))
    }

    const fn is_still(&self) -> bool {
        matches!(self.report.timing, Timing::Static)
    }
}

impl VisualSource for ReaderSource {
    fn report(&self) -> &ProbeReport {
        &self.report
    }

    fn render(&mut self, time: MediaTime, fit: (u32, u32)) -> Result<VisualFrame, ExtensionError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        if self.is_still()
            && let Some((_, last)) = self.last.as_ref().filter(|(asked, _)| *asked == fit)
        {
            return Ok(last.clone());
        }
        let drawn = self.draw(time, fit);
        match &drawn {
            Ok(frame) => self.last = Some((fit, frame.clone())),
            Err(error @ ExtensionError::Reader { .. }) => self.failed = Some(error.clone()),
            Err(_) => {}
        }
        drawn
    }

    fn resident_bytes(&self) -> usize {
        let held = self.bytes.as_ref().map_or(0, |bytes| bytes.len())
            + self
                .last
                .as_ref()
                .map_or(0, |(_, frame)| frame.pixels.byte_len());
        if self.holder.is_empty() {
            held
        } else {
            held.saturating_add(usize::try_from(self.resident).unwrap_or(usize::MAX))
        }
    }
}

impl Drop for ReaderSource {
    fn drop(&mut self) {
        if let Some(lease) = self.holder.take() {
            lease.settle(None);
        }
    }
}
