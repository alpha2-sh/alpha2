use alpha2_model::{
    CaptionCue, Easing, Paint, Rgba, RunState, TextShadow, TextStroke, TextStyle, TextUnit,
};
use alpha2_time::MediaTime;

use crate::ComposeError;
use crate::compile::Context;
use crate::spec::{
    Anim, Audio, CaptionStyle, Captions, Counter, Cue, Ellipsis, FileKind, Fit, Layout, Media,
    MediaItem, MusicBed, Node, Ramp, Reveal, RevealKind, RevealUnit, Slideshow, Text, TextRole,
};

use super::prim::TextFitting;
use super::{
    AudioPrim, COUNTER_MAX, CaptionBar, CaptionsPrim, Content, CounterContent, Head, LayoutInput,
    Prim, REVEAL_MAX_OVERLAP, RevealPrim, SequencePrim, TextContent, VideoContent, Visual,
    inset_sides, seconds_to_ticks,
};

impl Context<'_> {
    /// The media node an item stands for.
    pub(super) fn item_media(item: &MediaItem, path: &str) -> Result<Media, ComposeError> {
        match item {
            MediaItem::Path(file) => Ok(Media::new(file.clone())),
            MediaItem::Node(node) => match &**node {
                Node::Media(media) => Ok(media.clone()),
                _ => Err(Self::error(path, "this takes a file path or a media node")),
            },
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn lower_media(&mut self, media: &Media, path: &str) -> Result<Prim, ComposeError> {
        let head = Self::head(path, media.id.as_ref(), media.at, media.duration)?;
        let kind = media
            .kind
            .unwrap_or_else(|| crate::kind_of_path(&media.path));
        let facts = self.facts.media.get(&media.path);
        let size = facts.and_then(|facts| Some((facts.width?, facts.height?)));
        let missing = |what: &str| {
            Self::error(
                &format!("{path}.path"),
                format!(
                    "no {what} for \"{}\" in the facts; gather them for every file `requirements` lists",
                    media.path
                ),
            )
        };
        let blur = match media.blur {
            Some(blur) if !(blur.is_finite() && (0.0..=1.0).contains(&blur)) => {
                return Err(Self::error(
                    &format!("{path}.blur"),
                    format!("{blur} is outside 0..=1"),
                ));
            }
            blur => blur,
        };
        let content = match kind {
            FileKind::Audio => {
                return Err(Self::error(
                    &format!("{path}.path"),
                    format!("\"{}\" is a sound file: use an audio node", media.path),
                ));
            }
            FileKind::Image => {
                let size = size.ok_or_else(|| missing("picture size"))?;
                self.tell_video_fields(media, path);
                Content::Image {
                    file: media.path.clone(),
                    size,
                    blur,
                }
            }
            FileKind::Video => {
                let facts = facts.ok_or_else(|| missing("media facts"))?;
                let frame_ticks = frame_ticks(facts.frame_rate.unwrap_or(self.rate));
                let trim = (media.trim_start, media.trim_end);
                let trim = self.trim(path, &media.path, trim, frame_ticks, "trim_end")?;
                let speed = media.speed.unwrap_or(1.0);
                if !(speed.is_finite() && speed > 0.0) {
                    return Err(Self::error(
                        &format!("{path}.speed"),
                        format!("{speed} is not a speed: it is positive"),
                    ));
                }
                let speed_points = Self::speed_points(path, media)?;
                if media.reverse && !speed_points.is_empty() {
                    return Err(Self::error(
                        &format!("{path}.reverse"),
                        "a video with speed_points plays forward",
                    ));
                }
                let pitch_cents = media.pitch_cents.unwrap_or(0.0);
                if !pitch_cents.is_finite() || pitch_cents.abs() > alpha2_model::MAX_PITCH_CENTS {
                    return Err(Self::error(
                        &format!("{path}.pitch_cents"),
                        format!(
                            "{pitch_cents} is outside -{0}..={0} (cents)",
                            alpha2_model::MAX_PITCH_CENTS
                        ),
                    ));
                }
                let video = VideoContent {
                    file: media.path.clone(),
                    size: size.ok_or_else(|| missing("picture size"))?,
                    trim_start: trim.start,
                    trim_end: trim.end,
                    speed,
                    speed_points,
                    reverse: media.reverse,
                    preserve_pitch: media.preserve_pitch.unwrap_or(true),
                    pitch_cents,
                    looped: media.r#loop,
                    frame_interpolation: media.frame_interpolation.unwrap_or_default(),
                    when_short: media.when_short,
                    when_long: media.when_long.unwrap_or(crate::spec::WhenLong::Trim),
                    volume: media
                        .volume
                        .map_or(Ok(1.0), |volume| Self::gain(path, "volume", volume))?,
                    muted: media.muted,
                    has_audio: match facts.has_audio {
                        Some(has_audio) => has_audio,
                        None if media.muted => false,
                        None => return Err(missing("has_audio")),
                    },
                    blur,
                    frame_ticks,
                };
                if !video.speed_points.is_empty() && video.natural() < 1 {
                    return Err(Self::error(
                        &format!("{path}.speed_points"),
                        "the video never plays: its speed is 0 from the start",
                    ));
                }
                Content::Video(video)
            }
        };
        let zoom = media
            .zoom
            .as_ref()
            .map(|zoom| {
                Self::anim(&format!("{path}.zoom"), zoom, |value| {
                    value.is_finite() && *value > 0.0
                })
            })
            .transpose()?;
        Ok(Prim::Visual(Box::new(Visual {
            head,
            inset: inset_sides(media.inset),
            fit: media.fit.unwrap_or_default(),
            align: media.align.unwrap_or_default(),
            opacity: Self::unit(path, "opacity", media.opacity, 1.0)?,
            fade_in: Self::optional_time(path, "fade_in", media.fade_in)?.unwrap_or(0),
            fade_out: Self::optional_time(path, "fade_out", media.fade_out)?.unwrap_or(0),
            zoom,
            motion_blur: media.motion_blur,
            content,
        })))
    }

    fn tell_video_fields(&mut self, media: &Media, path: &str) {
        let written = [
            ("trim_start", media.trim_start.is_some()),
            ("trim_end", media.trim_end.is_some()),
            ("speed", media.speed.is_some()),
            ("speed_points", !media.speed_points.is_empty()),
            ("preserve_pitch", media.preserve_pitch.is_some()),
            ("pitch_cents", media.pitch_cents.is_some()),
            ("loop", media.r#loop),
            ("reverse", media.reverse),
            ("frame_interpolation", media.frame_interpolation.is_some()),
            ("when_short", media.when_short.is_some()),
            ("when_long", media.when_long.is_some()),
            ("volume", media.volume.is_some()),
        ];
        for (field, _) in written.into_iter().filter(|(_, written)| *written) {
            self.warn(
                &crate::diagnose::LINT_FIELD_WITHOUT_EFFECT,
                &format!("{path}.{field}"),
                format!("\"{}\" is a still, which has no {field}", media.path),
            );
        }
    }

    fn gain(path: &str, field: &str, value: f32) -> Result<f32, ComposeError> {
        if value.is_finite() && (0.0..=alpha2_model::MAX_GAIN).contains(&value) {
            Ok(value)
        } else {
            Err(Self::error(
                &format!("{path}.{field}"),
                format!(
                    "{value} is outside 0..={} (linear gain)",
                    alpha2_model::MAX_GAIN
                ),
            ))
        }
    }

    pub(super) fn lower_counter(
        &mut self,
        counter: &Counter,
        path: &str,
    ) -> Result<Prim, ComposeError> {
        for (field, value) in [("start", counter.start), ("end", counter.end)] {
            if !value.is_finite() || value.abs() > COUNTER_MAX {
                return Err(Self::error(
                    &format!("{path}.{field}"),
                    format!(
                        "{value} is not a number a counter shows (at most {COUNTER_MAX:e} either way)"
                    ),
                ));
            }
        }
        let count = Self::optional_time(path, "count_duration", counter.count_duration)?;
        if count == Some(0) {
            return Err(Self::error(
                &format!("{path}.count_duration"),
                "a count lasts longer than zero",
            ));
        }
        let format = counter.format.clone().unwrap_or_default();
        let decimals = format.decimals.unwrap_or(0);
        if decimals > 6 {
            return Err(Self::error(
                &format!("{path}.format.decimals"),
                format!("{decimals} decimals: at most 6"),
            ));
        }
        let font_px = match &counter.font_size {
            Some(size) => self.text_px(&format!("{path}.font_size"), size)?,
            None => self.role_size(counter.style.unwrap_or(TextRole::Title)),
        };
        Ok(Prim::Visual(Box::new(Visual {
            head: Self::head(path, counter.id.as_ref(), counter.at, counter.duration)?,
            inset: inset_sides(counter.inset),
            fit: Fit::None,
            align: counter.align.unwrap_or_default(),
            opacity: Self::unit(path, "opacity", counter.opacity, 1.0)?,
            fade_in: 0,
            fade_out: 0,
            zoom: None,
            motion_blur: false,
            content: Content::Counter(Box::new(CounterContent {
                start: counter.start,
                end: counter.end,
                count,
                easing: Self::easing(path, counter.easing.as_ref())?,
                decimals,
                thousands: format.thousands.unwrap_or_default(),
                point: format.point.unwrap_or_else(|| ".".to_owned()),
                prefix: format.prefix.unwrap_or_default(),
                suffix: format.suffix.unwrap_or_default(),
                font_px,
                family: counter
                    .font_family
                    .clone()
                    .or_else(|| self.theme.font_family.clone()),
                color: counter
                    .color
                    .as_ref()
                    .map_or(self.theme.text, |color| self.solid(color)),
                strokes: counter.strokes.clone(),
                shadows: counter.shadows.clone(),
            })),
        })))
    }

    fn text_px(&self, path: &str, size: &crate::spec::Size) -> Result<f32, ComposeError> {
        let px = self.size_px(path, size)?;
        self.font_fits(
            path,
            px,
            alpha2_model::MAX_TEXT_GENERATOR_FONT_SIZE,
            "a text",
        )?;
        Ok(px)
    }

    fn role_size(&self, role: TextRole) -> f32 {
        let fraction = match role {
            TextRole::Title => self.theme.title_size,
            TextRole::Subtitle => self.theme.subtitle_size,
            TextRole::Body => self.theme.body_size,
            TextRole::Label => self.theme.label_size,
        };
        self.theme_px(fraction)
    }

    /// The font sizes in pixels `text` is fitted between, and what ends a line it cuts.
    fn text_fit(&self, text: &Text, font_px: f32, path: &str) -> Result<TextFitting, ComposeError> {
        if text.max_lines == Some(0) {
            return Err(Self::error(
                &format!("{path}.max_lines"),
                "a text takes at least one line",
            ));
        }
        let fit = match text.fit {
            Some(fit) => {
                let max = fit.max.unwrap_or(font_px);
                let valid = |size: f32| size.is_finite() && size > 0.0;
                if !valid(fit.min) || !valid(max) || fit.min > max {
                    return Err(Self::error(
                        &format!("{path}.fit"),
                        "a fit is from a positive font size up to one at least as large",
                    ));
                }
                let most = alpha2_model::MAX_TEXT_GENERATOR_FONT_SIZE;
                self.font_fits(&format!("{path}.fit.min"), fit.min, most, "a text")?;
                self.font_fits(&format!("{path}.fit.max"), max, most, "a text")?;
                Some((fit.min, max))
            }
            None => text.max_lines.map(|_| (0.3 * font_px, font_px)),
        };
        let ellipsis = match &text.ellipsis {
            None | Some(Ellipsis::Shown(true)) => alpha2_model::BlockEllipsis::Ellipsis,
            Some(Ellipsis::Shown(false)) => alpha2_model::BlockEllipsis::NoEllipsis,
            Some(Ellipsis::Text(mark)) => alpha2_model::BlockEllipsis::String(mark.clone()),
        };
        Ok((
            fit,
            (text.max_lines.is_some() || text.ellipsis.is_some()).then_some(ellipsis),
        ))
    }

    pub(super) fn layout_inputs(
        &mut self,
        layout: &Layout,
        tree: &alpha2_model::Generator,
        path: &str,
    ) -> Result<Vec<LayoutInput>, ComposeError> {
        if layout.inputs.len() > alpha2_model::MAX_GENERATOR_INPUTS {
            return Err(Self::error(
                &format!("{path}.inputs"),
                format!(
                    "a layout shows at most {} inputs",
                    alpha2_model::MAX_GENERATOR_INPUTS
                ),
            ));
        }
        let shown = tree.image_inputs();
        if let Some(name) = shown
            .iter()
            .find(|name| !layout.inputs.contains_key(**name))
        {
            return Err(Self::error(
                &format!("{path}.root"),
                format!("an image box shows \"{name}\", which `inputs` does not name"),
            ));
        }
        let mut inputs = Vec::with_capacity(layout.inputs.len());
        for (name, node) in &layout.inputs {
            let at = format!("{path}.inputs.{name}");
            if !shown.contains(name.as_str()) {
                return Err(Self::error(&at, "no image box shows this input"));
            }
            let prim = self.lower_picture(node, &at, "a layout's picture")?;
            let bare = serde_json::to_value(node).is_ok_and(|value| {
                value.as_object().is_some_and(|fields| {
                    fields
                        .keys()
                        .all(|field| ["type", "id", "path", "kind"].contains(&field.as_str()))
                })
            });
            let still_image_and_size = match &prim {
                Prim::Visual(visual) if bare => match &visual.content {
                    Content::Image { file, size, .. } => Some((file.clone(), *size)),
                    _ => None,
                },
                _ => None,
            };
            inputs.push(LayoutInput {
                name: name.clone(),
                prim,
                still_image_and_size,
            });
        }
        Ok(inputs)
    }

    fn reveal(
        &self,
        reveal: &Reveal,
        font_px: f32,
        path: &str,
    ) -> Result<Option<RevealPrim>, ComposeError> {
        let (easing, settles) = Self::timed_easing(path, reveal.easing.as_ref())?;
        if let Easing::Steps(steps) = &easing
            && matches!(
                steps.position,
                alpha2_model::StepPosition::End | alpha2_model::StepPosition::Both
            )
        {
            return Err(Self::error(
                &format!("{path}.easing"),
                "a reveal's steps rise at the start or at neither end (jump-start or \
                 jump-none), so a shown unit stays shown",
            ));
        }
        let duration = match (reveal.duration, settles) {
            (Some(seconds), _) => Self::time(path, "duration", seconds)?,
            (None, Some(seconds)) => Self::time(path, "easing", seconds)?,
            (None, None) => seconds_to_ticks(self.theme.fade_seconds),
        };
        let order = reveal.order.unwrap_or_default();
        if reveal.seed.is_some() && order != alpha2_model::RangeOrder::Random {
            return Err(Self::error(
                &format!("{path}.seed"),
                "seed is for a random order only",
            ));
        }
        let stagger = match reveal.stagger {
            Some(seconds) => Self::time(path, "stagger", seconds)?,
            None => duration / 2,
        };
        if duration > 0 && stagger == 0 {
            return Err(Self::error(
                &format!("{path}.stagger"),
                "a reveal's stagger is longer than zero",
            ));
        }
        if duration > 0 && duration / stagger > REVEAL_MAX_OVERLAP {
            return Err(Self::error(
                path,
                format!(
                    "a unit takes {} staggers; at most {REVEAL_MAX_OVERLAP} units change at once",
                    duration / stagger
                ),
            ));
        }
        let rise = match (reveal.kind.unwrap_or(RevealKind::Fade), reveal.distance) {
            (RevealKind::Fade, Some(_)) => {
                return Err(Self::error(
                    &format!("{path}.distance"),
                    "distance is for a rise only",
                ));
            }
            (RevealKind::Fade, None) => 0.0,
            (RevealKind::Rise, Some(distance)) => Self::pixels(path, "distance", distance)?,
            (RevealKind::Rise, None) => 0.5 * font_px,
        };
        Ok((duration > 0).then(|| RevealPrim {
            unit: match reveal.by {
                RevealUnit::Character => TextUnit::CharactersExcludingSpaces,
                RevealUnit::Word => TextUnit::Words,
                RevealUnit::Line => TextUnit::Lines,
            },
            stagger,
            duration,
            rise,
            easing,
            order,
            seed: reveal.seed.unwrap_or(0),
        }))
    }

    pub(super) fn lower_text(&mut self, text: &Text, path: &str) -> Result<Prim, ComposeError> {
        if text.text.is_empty() {
            return Err(Self::error(&format!("{path}.text"), "text is not empty"));
        }
        Self::text_length(&text.text, &format!("{path}.text"))?;
        let font_px = match &text.font_size {
            Some(size) => self.text_px(&format!("{path}.font_size"), size)?,
            None => self.role_size(text.style),
        };
        let fade = Self::optional_time(path, "fade", text.fade)?.unwrap_or(0);
        let (fit, ellipsis) = self.text_fit(text, font_px, path)?;
        let reveal = text
            .reveal
            .as_ref()
            .map(|reveal| self.reveal(reveal, font_px, &format!("{path}.reveal")))
            .transpose()?
            .flatten();
        Ok(Prim::Visual(Box::new(Visual {
            head: Self::head(path, text.id.as_ref(), text.at, text.duration)?,
            inset: inset_sides(text.inset),
            fit: Fit::None,
            align: text.align.unwrap_or_default(),
            opacity: Self::unit(path, "opacity", text.opacity, 1.0)?,
            fade_in: fade,
            fade_out: fade,
            zoom: None,
            motion_blur: text.motion_blur,
            content: Content::Text(TextContent {
                text: text.text.clone(),
                font_px,
                family: text
                    .font_family
                    .clone()
                    .or_else(|| self.theme.font_family.clone()),
                color: text
                    .color
                    .as_ref()
                    .map_or(self.theme.text, |color| self.solid(color)),
                background: text.background.as_ref().map(|color| self.solid(color)),
                strokes: text.strokes.clone(),
                shadows: text.shadows.clone(),
                max_lines: text.max_lines,
                fit,
                ellipsis,
                reveal,
            }),
        })))
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn lower_captions(
        &mut self,
        captions: &Captions,
        path: &str,
    ) -> Result<Prim, ComposeError> {
        let head = Self::head(path, captions.id.as_ref(), captions.at, captions.duration)?;
        let given = [
            !captions.cues.is_empty(),
            !captions.words.is_empty(),
            captions.file.is_some(),
            captions.srt.is_some(),
            captions.vtt.is_some(),
        ];
        if given.iter().filter(|given| **given).count() != 1 {
            return Err(Self::error(
                path,
                "captions take exactly one of cues, words, file, srt and vtt",
            ));
        }
        if captions.max_chars.is_some() && captions.words.is_empty() {
            return Err(Self::error(
                &format!("{path}.max_chars"),
                "it groups `words`, which these captions do not have",
            ));
        }
        if captions.highlight.is_some()
            && !matches!(captions.style, CaptionStyle::Karaoke | CaptionStyle::Pop)
        {
            return Err(Self::error(
                &format!("{path}.highlight"),
                "only the styles `karaoke` and `pop` highlight a word",
            ));
        }
        let vertical = self.vertical();
        let cues = if !captions.cues.is_empty() {
            Self::cues(&captions.cues, &format!("{path}.cues"))?
        } else if !captions.words.is_empty() {
            let max_chars = captions.max_chars.unwrap_or(if vertical { 32 } else { 42 });
            Self::group_words(&captions.words, max_chars, &format!("{path}.words"))?
        } else {
            let (text, field, vtt) = if let Some(file) = &captions.file {
                let text = self.facts.texts.get(file).ok_or_else(|| {
                    Self::error(&format!("{path}.file"), format!(
                        "no text for \"{file}\" in the facts; read every file `requirements` lists"
                    ))
                })?;
                let vtt = file.to_ascii_lowercase().ends_with(".vtt")
                    || text.trim_start_matches('\u{feff}').starts_with("WEBVTT");
                (text.as_str(), "file", vtt)
            } else if let Some(srt) = &captions.srt {
                (srt.as_str(), "srt", false)
            } else {
                (captions.vtt.as_deref().unwrap_or_default(), "vtt", true)
            };
            let imported = if vtt {
                alpha2_model::parse_webvtt(text)
            } else {
                alpha2_model::parse_srt(text)
            }
            .map_err(|error| Self::error(&format!("{path}.{field}"), error.to_string()))?;
            if imported.skipped > 0 {
                self.warn(
                    &crate::diagnose::LINT_SKIPPED_CAPTION_BLOCKS,
                    &format!("{path}.{field}"),
                    format!("{} blocks that are not cues were skipped", imported.skipped),
                );
            }
            imported.cues
        };
        if cues.is_empty() {
            return Err(Self::error(path, "the captions have no cues"));
        }
        let (width, height) = self.canvas_px();
        let mut font_px = match &captions.font_size {
            Some(size) => self.size_px(&format!("{path}.font_size"), size)?,
            None => self.theme_px(self.theme.caption_size),
        };
        let position = match captions.position {
            Some(position) if !(position.is_finite() && (0.0..=1.0).contains(&position)) => {
                return Err(Self::error(
                    &format!("{path}.position"),
                    format!("{position} is outside 0..=1"),
                ));
            }
            position => position,
        };
        let mut color = captions
            .color
            .as_ref()
            .map_or(self.theme.text, |color| self.solid(color));
        let mut style = TextStyle {
            font_family: self.theme.font_family.clone(),
            max_width: if vertical { 0.86 } else { 0.8 },
            anchor: alpha2_model::Vec2::new(0.5, 0.5),
            ..TextStyle::default()
        };
        let mut bar = None;
        let mut stroke = None;
        let mut grown = 1.0;
        let low = if vertical { 0.76 } else { 0.88 };
        let timed = cues
            .iter()
            .any(|cue| cue.text.runs().iter().any(|run| run.time.is_some()));
        let mut look = captions.style;
        if matches!(look, CaptionStyle::Karaoke | CaptionStyle::Pop) && !timed {
            self.warn(
                &crate::diagnose::LINT_CAPTIONS_WITHOUT_WORD_TIMES,
                &format!("{path}.style"),
                "the captions have no word times, so they draw as bold",
            );
            look = CaptionStyle::Bold;
        }
        let highlight = captions
            .highlight
            .as_ref()
            .map_or(self.theme.accent, |color| self.solid(color));
        let y = match look {
            CaptionStyle::Outline => {
                stroke = Some((0.85, 0.12));
                position.unwrap_or(low)
            }
            CaptionStyle::Boxed => {
                style.background =
                    Some(alpha2_model::TextBackground::padded(self.theme.panel, 0.3));
                position.unwrap_or(low)
            }
            CaptionStyle::BarBottom => {
                let center = position.unwrap_or(if vertical { 0.8125 } else { 0.88 });
                let bar_height = (2.4 * font_px / height).max(if vertical { 0.125 } else { 0.15 });
                bar = Some(CaptionBar {
                    center,
                    least_height: bar_height,
                    padding: BAR_PADDING * font_px / height,
                    color: self.theme.panel,
                });
                center
            }
            CaptionStyle::BoldCenter => {
                font_px *= BOLD_CENTER_SCALE;
                grown = BOLD_CENTER_SCALE;
                stroke = Some((0.85, 0.16));
                position.unwrap_or(if vertical { 0.62 } else { 0.7 })
            }
            CaptionStyle::Bold | CaptionStyle::Karaoke | CaptionStyle::Pop => {
                if captions.color.is_none() {
                    color = Rgba::new(1.0, 1.0, 1.0, 1.0);
                }
                stroke = Some((1.0, 0.12));
                style.shadows = vec![TextShadow::new(
                    Rgba::new(0.0, 0.0, 0.0, 0.6),
                    alpha2_model::Vec2::new(0.0, 0.05),
                    0.15,
                )];
                match look {
                    CaptionStyle::Karaoke => {
                        style.animators = [RunState::Spoken, RunState::Active]
                            .map(|state| highlight_animator(state, 0, highlight, None))
                            .into();
                    }
                    CaptionStyle::Pop => {
                        style.animators = vec![highlight_animator(
                            RunState::Active,
                            seconds_to_ticks(0.06),
                            highlight,
                            Some(alpha2_model::Vec2::new(1.15, 1.15)),
                        )];
                    }
                    _ => {}
                }
                position.unwrap_or(low)
            }
        };
        self.font_fits(
            &match captions.font_size {
                Some(_) => format!("{path}.font_size"),
                None => "spec.theme.caption_size".to_owned(),
            },
            font_px / grown,
            alpha2_model::MAX_CAPTION_FONT_SIZE / grown,
            "a caption of this style",
        )?;
        style.fill = Paint::Solid { color }.into();
        style.strokes = bands(color, stroke);
        style.font_size = font_px / self.short_side();
        style.position = alpha2_model::Vec2::new(0.5, y);
        let _ = width;
        // Each speaker's look is a style named after them, picked up by their cues.
        let mut styles = std::collections::BTreeMap::new();
        for (name, speaker) in &captions.speakers {
            Self::speaker_name(name, &format!("{path}.speakers"))?;
            let color = speaker.color.as_ref().map(|color| self.solid(color));
            let strokes = color
                .map(|color| bands(color, stroke))
                .filter(|strokes| *strokes != style.strokes);
            let own_bar = bar.as_ref().filter(|_| speaker.position.is_some());
            styles.insert(
                name.clone(),
                alpha2_model::TextStylePatch {
                    fill: color.map(|color| Paint::Solid { color }.into()),
                    position: speaker.position,
                    strokes,
                    background: own_bar.map(|bar| {
                        Some(alpha2_model::TextBackground {
                            extent: alpha2_model::TextBoxExtent::Block,
                            bleed: alpha2_model::TextBoxBleed {
                                left: true,
                                right: true,
                                ..alpha2_model::TextBoxBleed::default()
                            },
                            min_size: alpha2_model::Vec2::new(
                                0.0,
                                (bar.least_height * height / font_px).min(32.0),
                            ),
                            ..alpha2_model::TextBackground::padded(bar.color, BAR_PADDING)
                        })
                    }),
                    ..alpha2_model::TextStylePatch::default()
                },
            );
        }
        if styles.len() > alpha2_model::MAX_CAPTION_STYLES {
            return Err(Self::error(
                &format!("{path}.speakers"),
                format!(
                    "{} speakers; at most {} take a look",
                    styles.len(),
                    alpha2_model::MAX_CAPTION_STYLES
                ),
            ));
        }
        Ok(Prim::Captions(Box::new(CaptionsPrim {
            head,
            cues,
            style,
            styles,
            bar,
        })))
    }

    fn speaker_name(name: &str, path: &str) -> Result<(), ComposeError> {
        if name.is_empty() || name.len() > alpha2_model::MAX_CAPTION_NAME_BYTES {
            return Err(Self::error(
                path,
                format!(
                    "{name:?} is not a speaker name of 1 to {} bytes",
                    alpha2_model::MAX_CAPTION_NAME_BYTES
                ),
            ));
        }
        Ok(())
    }

    fn cues(cues: &[Cue], path: &str) -> Result<Vec<CaptionCue>, ComposeError> {
        let mut out = Vec::with_capacity(cues.len());
        for (index, cue) in cues.iter().enumerate() {
            let at = format!("{path}[{index}]");
            let start = Self::time(&at, "start", cue.start)?;
            let end = Self::time(&at, "end", cue.end)?;
            if end <= start {
                return Err(Self::error(&at, "a cue ends after it starts"));
            }
            if cue.text.trim().is_empty() {
                return Err(Self::error(&format!("{at}.text"), "a cue has text"));
            }
            Self::text_length(&cue.text, &format!("{at}.text"))?;
            if let Some(speaker) = &cue.speaker {
                Self::speaker_name(speaker, &format!("{at}.speaker"))?;
            }
            let mut caption = crate::compile::cue(start, end, cue.text.clone());
            caption.speaker.clone_from(&cue.speaker);
            out.push(caption);
        }
        out.sort_by_key(|cue| cue.timeline_range.start());
        Ok(out)
    }

    /// Words grouped into cues by [`alpha2_model::group_words`], after the checks cues get.
    fn group_words(
        words: &[Cue],
        max_chars: u32,
        path: &str,
    ) -> Result<Vec<CaptionCue>, ComposeError> {
        let words = Self::cues(words, path)?
            .into_iter()
            .map(|word| alpha2_model::DataWord {
                start: word.timeline_range.start(),
                end: word.timeline_range.end(),
                text: word.text.text().into_owned(),
                speaker: word.speaker,
            })
            .collect::<Vec<_>>();
        Ok(alpha2_model::group_words(&words, max_chars))
    }

    pub(super) fn lower_audio(&mut self, audio: &Audio, path: &str) -> Result<Prim, ComposeError> {
        let head = Self::head(path, audio.id.as_ref(), audio.at, audio.duration)?;
        let trim = self.trim(
            path,
            &audio.path,
            (audio.trim_start, audio.trim_end),
            frame_ticks(self.rate),
            "trim_end",
        )?;
        self.audio_prim(
            head,
            &audio.path,
            trim,
            audio.r#loop,
            audio.volume,
            audio.fade_in,
            audio.fade_out,
            audio.duck_under.as_ref(),
            audio.duck_depth_db,
            (0.0, 0.0),
        )
    }

    pub(super) fn lower_music_bed(
        &mut self,
        music: &MusicBed,
        path: &str,
    ) -> Result<Prim, ComposeError> {
        let head = Self::head(path, music.id.as_ref(), music.at, music.duration)?;
        let trim = self.trim(
            path,
            &music.path,
            (None, None),
            frame_ticks(self.rate),
            "it to an audio node with trim_end",
        )?;
        self.audio_prim(
            head,
            &music.path,
            trim,
            music.r#loop,
            music.volume,
            music.fade_in,
            music.fade_out,
            music.duck_under.as_ref(),
            music.duck_depth_db,
            (1.0, 2.0),
        )
    }

    fn trim(
        &mut self,
        path: &str,
        file: &str,
        (start, end): (Option<f64>, Option<f64>),
        frame_ticks: i64,
        instead: &str,
    ) -> Result<std::ops::Range<i64>, ComposeError> {
        let first = self.facts_start(file, &format!("{path}.path"))?;
        let (start, start_name) = match Self::optional_time(path, "trim_start", start)? {
            Some(start) => (start, "trim_start"),
            None => (first, "its first picture or sound"),
        };
        let written = Self::optional_time(path, "trim_end", end)?;
        let measured = self
            .facts
            .media
            .get(file)
            .is_some_and(|facts| facts.duration_ticks.is_some());
        let (written, length) = match written {
            Some(written) if !measured => (written, written),
            written => {
                let length = self.facts_duration(file, &format!("{path}.path"), instead)?;
                (written.unwrap_or(length), length)
            }
        };
        let end = written.min(length);
        if end <= start {
            return Err(Self::error(
                path,
                format!(
                    "it plays nothing: it ends at {} s of the file, not after {start_name} ({} s)",
                    crate::compile::seconds(end),
                    crate::compile::seconds(start)
                ),
            ));
        }
        if written - length > frame_ticks {
            self.warn(
                &crate::diagnose::LINT_TRIM_PAST_END,
                &format!("{path}.trim_end"),
                format!(
                    "the file ends at {} s, before this, so it is played to its end",
                    crate::compile::seconds(length)
                ),
            );
        }
        Ok(start..end)
    }

    #[allow(clippy::too_many_arguments)]
    fn audio_prim(
        &self,
        head: Head,
        file: &str,
        trim: std::ops::Range<i64>,
        looped: bool,
        volume: Option<f32>,
        fade_in: Option<f64>,
        fade_out: Option<f64>,
        duck_under: Option<&String>,
        duck_depth_db: Option<f32>,
        fades: (f64, f64),
    ) -> Result<Prim, ComposeError> {
        let path = head.path.clone();
        if self.facts.media.get(file).and_then(|facts| facts.has_audio) == Some(false) {
            return Err(Self::error(
                &format!("{path}.path"),
                format!("\"{file}\" has no sound"),
            ));
        }
        if duck_depth_db.is_some() && duck_under.is_none() {
            return Err(Self::error(
                &format!("{path}.duck_depth_db"),
                "it ducks under nothing: name a node in `duck_under`",
            ));
        }
        let depth = duck_depth_db.unwrap_or(-12.0);
        if !(depth.is_finite() && (alpha2_model::MIN_LEVEL_DB..=0.0).contains(&depth)) {
            return Err(Self::error(
                &format!("{path}.duck_depth_db"),
                format!("{depth} is outside {}..=0 dB", alpha2_model::MIN_LEVEL_DB),
            ));
        }
        Ok(Prim::Audio(Box::new(AudioPrim {
            file: file.to_owned(),
            trim_start: trim.start,
            trim_end: trim.end,
            looped,
            volume: volume.map_or(Ok(1.0), |volume| Self::gain(&path, "volume", volume))?,
            fade_in: Self::time(&path, "fade_in", fade_in.unwrap_or(fades.0))?,
            fade_out: Self::time(&path, "fade_out", fade_out.unwrap_or(fades.1))?,
            duck_under: duck_under.cloned(),
            duck_depth_db: depth,
            head,
        })))
    }

    pub(super) fn lower_slideshow(
        &mut self,
        slideshow: &Slideshow,
        path: &str,
    ) -> Result<Prim, ComposeError> {
        if slideshow.items.is_empty() {
            return Err(Self::error(
                &format!("{path}.items"),
                "a slideshow has at least one slide",
            ));
        }
        let theme_transition = self.theme.transition.clone();
        let transition =
            self.transition(path, slideshow.transition.as_ref(), Some(&theme_transition))?;
        let overlap = transition
            .as_ref()
            .map_or(0.0, |transition| transition.duration);
        let slides = slideshow.items.len();
        if slideshow.seconds.is_some() && slideshow.fit_to.is_some() {
            return Err(Self::error(
                &format!("{path}.fit_to"),
                "the slides last `seconds` each: give one of `seconds` and `fit_to`",
            ));
        }
        let field = if slideshow.fit_to.is_some() {
            "fit_to"
        } else {
            "seconds"
        };
        #[allow(clippy::cast_precision_loss)]
        let seconds = match (slideshow.seconds, &slideshow.fit_to) {
            (Some(seconds), _) => seconds,
            (None, Some(file)) => {
                let field = format!("{path}.fit_to");
                let length = self.facts_duration(file, &field, "seconds")?
                    - self.facts_start(file, &field)?;
                (crate::compile::seconds(length) - overlap) / slides as f64 + overlap
            }
            (None, None) => self.theme.still_seconds,
        };
        if !(seconds.is_finite() && seconds > overlap) {
            return Err(Self::error(
                &format!("{path}.{field}"),
                format!(
                    "each slide lasts {seconds} s, which is not longer than its {overlap} s transition"
                ),
            ));
        }
        // A middle slide is joined at both ends, so its two transitions must not overlap.
        if slides >= 3 && seconds < 2.0 * overlap {
            return Err(Self::error(
                &format!("{path}.{field}"),
                format!(
                    "each slide lasts {seconds} s, shorter than the two {overlap} s transitions \
                     around a middle slide"
                ),
            ));
        }
        let mut children = Vec::with_capacity(slides);
        for (index, item) in slideshow.items.iter().enumerate() {
            let at = format!("{path}.items[{index}]");
            let mut media = Self::item_media(item, &at)?;
            media.fit = Some(media.fit.or(slideshow.fit).unwrap_or(Fit::Cover));
            if media.duration.is_none() {
                media.duration = Some(seconds);
            }
            if let (None, Some(zoom)) = (&media.zoom, slideshow.ken_burns) {
                media.zoom = Some(Anim::Ramp(Ramp {
                    from: 1.0,
                    to: zoom,
                    ease: None,
                    at: None,
                    duration: None,
                }));
            }
            children.push(self.lower(&Node::Media(media), &at)?);
        }
        Ok(Prim::Sequence(SequencePrim {
            head: Self::head(path, slideshow.id.as_ref(), slideshow.at, None)?,
            children,
            transition,
        }))
    }
}

fn frame_ticks(rate: alpha2_time::FrameRate) -> i64 {
    rate.frame_start(1)
        .map_or(1, alpha2_time::MediaTime::ticks)
        .max(1)
}

const BOLD_CENTER_SCALE: f32 = 1.35;

const BAR_PADDING: f32 = 0.3;

fn bands(text: Rgba, stroke: Option<(f32, f32)>) -> Vec<TextStroke> {
    let linear = |value: f32| {
        if value <= 0.040_45 {
            value / 12.92
        } else {
            libm::powf((value + 0.055) / 1.055, 2.4)
        }
    };
    let luminance =
        0.2126 * linear(text.red) + 0.7152 * linear(text.green) + 0.0722 * linear(text.blue);
    let equal_contrast = 0.179;
    let value = if luminance > equal_contrast { 0.0 } else { 1.0 };
    let stroke =
        stroke.map(|(alpha, width)| TextStroke::new(Rgba::new(value, value, value, alpha), width));
    stroke.into_iter().collect()
}

/// An animator that turns the words in `state` the `highlight` color, and with `scale`
/// grows them, over a `ramp` of ticks.
fn highlight_animator(
    state: RunState,
    ramp: i64,
    highlight: Rgba,
    scale: Option<alpha2_model::Vec2>,
) -> alpha2_model::TextAnimator {
    alpha2_model::TextAnimator {
        selector: alpha2_model::TextSelector::Timing {
            state,
            ramp: MediaTime(ramp),
            sweep: false,
        },
        properties: alpha2_model::TextAnimatorProperties {
            fill: Some(alpha2_model::Animated::Constant { value: highlight }),
            scale: scale.map(|value| alpha2_model::Animated::Constant { value }),
            ..alpha2_model::TextAnimatorProperties::default()
        },
    }
}
