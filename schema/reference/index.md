# alpha2 schema reference: index

Every group of the reference and its definitions. [README.md](README.md) says how to look one up.

## project

### [Document and settings](project/document.md)

The project document, its settings and the sources its clips read.

- [`Project`](project/document.md#project): The deserialized shape of a `Project` before its invariants are checked.
- [`ProjectId`](project/document.md#projectid): A stable project identifier.
- [`ProjectSettings`](project/document.md#projectsettings): Output-wide settings independent of a renderer or encoder.
- [`FrameRate`](project/document.md#framerate): A positive rational frame rate in reduced form, at most one frame per tick (120 000 fps).
- [`Shutter`](project/document.md#shutter): A rotary shutter: the part of each frame during which motion is recorded.
- [`HdrSources`](project/document.md#hdrsources): What a project does with HDR sources.
- [`MediaSource`](project/document.md#mediasource): A host-resolved media resource.
- [`SourceId`](project/document.md#sourceid): A stable media-source identifier.
- [`MediaKind`](project/document.md#mediakind): The payload domain of a source.
- [`MediaFingerprint`](project/document.md#mediafingerprint): Evidence of a source's media, each part recorded only when known.
- [`StreamTopology`](project/document.md#streamtopology): The streams a media file carries.
- [`VideoStreamShape`](project/document.md#videostreamshape): A video stream's displayed size and frame rate.
- [`AudioStreamShape`](project/document.md#audiostreamshape): An audio stream's channel count and sample rate.
- [`MissingFrames`](project/document.md#missingframes): How an image sequence shows a frame missing from its numbering.
- [`ProviderSource`](project/document.md#providersource): A source whose media an extension provider supplies, not the host's video and image decoders.
- [`LoopMode`](project/document.md#loopmode): How each pass of a `TimeMap::Loop` follows the one before.
- [`EffectResource`](project/document.md#effectresource): Host-resolved, non-media data consumed by one or more visual effects.
- [`EffectResourceId`](project/document.md#effectresourceid): A stable effect-resource identifier.
- [`EffectResourceKind`](project/document.md#effectresourcekind): Portable effect-resource categories supported by the render ABI.

### [Timeline, tracks and clips](project/timeline.md)

The timeline, its tracks and their clips, with time ranges, time maps and placement.

- [`Timeline`](project/timeline.md#timeline): Timeline tracks ordered from back to front for visual tracks.
- [`Track`](project/timeline.md#track): A homogeneous visual or audio timeline lane.
- [`TrackId`](project/timeline.md#trackid): A stable timeline-track identifier.
- [`TrackKind`](project/timeline.md#trackkind): The media domain accepted by a track.
- [`Clip`](project/timeline.md#clip): A reference to a source over independent timeline and source ranges.
- [`ClipId`](project/timeline.md#clipid): A stable timeline-clip identifier.
- [`TimeRange`](project/timeline.md#timerange): A half-open timeline interval `[start, end)`.
- [`MediaTime`](project/timeline.md#mediatime): A signed position or duration in timeline ticks (120 000 per second), at most the largest integer a JavaScript number holds exactly either way.
- [`TimeScale`](project/timeline.md#timescale): A positive rational rate of one time against another.
- [`TimeMap`](project/timeline.md#timemap): How a clip plays its source range over its timeline range.
- [`TimeKeyframe`](project/timeline.md#timekeyframe): One keyframe of a `TimeMap::Curve`.
- [`VisualProperties`](project/timeline.md#visualproperties): Resolution-independent visual presentation controls for a clip.
- [`Orient`](project/timeline.md#orient): How a transform turns with its position.
- [`ClipBlendMode`](project/timeline.md#clipblendmode): Blend mode, from W3C Compositing and Blending Level 1 (CSS `mix-blend-mode`) with the specification's formulas, plus `plus-lighter` from Level 2.
- [`ClipTransition`](project/timeline.md#cliptransition): A two-input transition over the overlap of two visual clips.
- [`ShapeMask`](project/timeline.md#shapemask): A shape that limits where a clip is visible.
- [`MaskMode`](project/timeline.md#maskmode): How a mask combines with the coverage of the masks before it.
- [`Matte`](project/timeline.md#matte): Another visual clip whose picture sets where this clip is visible.
- [`MatteMode`](project/timeline.md#mattemode): Which property of the matte clip's picture is coverage.
- [`CacheIntent`](project/timeline.md#cacheintent): Whether a runtime may keep and reuse a clip's rendered picture.
- [`FrameInterpolation`](project/timeline.md#frameinterpolation): What is shown at a source time between two frames of a video source.

### [Animation and values](project/animation.md)

Animated values, keyframes, interpolation and easing, and the value types they hold.

- [`Animated`](project/animation.md#animated): A value that is constant, controlled by sorted keyframes, split into one animated number per component, or following a data set.
- [`Keyframed`](project/animation.md#keyframed): A value that is constant or controlled by sorted keyframes.
- [`Keyframe`](project/animation.md#keyframe): One timestamped control value.
- [`AnimatedPoint`](project/animation.md#animatedpoint): A position that can move along curves between its keyframes.
- [`PointKeyframe`](project/animation.md#pointkeyframe): One keyframe of an `AnimatedPoint`.
- [`Interpolation`](project/animation.md#interpolation): Interpolation from one keyframe to the next.
- [`TimingInterpolation`](project/animation.md#timinginterpolation): Interpolation from one keyframe to the next for a value that is not a number: every kind but the value curve.
- [`Easing`](project/animation.md#easing): A timing curve from linear progress to eased progress, without a hold.
- [`EasingPoint`](project/animation.md#easingpoint): One point of a `points` curve.
- [`StepPosition`](project/animation.md#stepposition): Where a `steps` curve rises, as the CSS `steps()` positions.
- [`Extrapolation`](project/animation.md#extrapolation): What a keyframed value does before its first keyframe or after its last.
- [`ExtrapolationWithoutOffset`](project/animation.md#extrapolationwithoutoffset): What a keyframed value that has no difference to add does before its first keyframe or after its last: every choice but `repeat_offset`.
- [`HoldExtrapolation`](project/animation.md#holdextrapolation): What a keyframed value that only holds does before its first keyframe or after its last: `hold`, `repeat` or `ping_pong`.
- [`Vec2`](project/animation.md#vec2): A two-dimensional value in normalized output coordinates.
- [`Rgba`](project/animation.md#rgba): A straight (not premultiplied), sRGB-encoded color with alpha, each component in `0..=1`.
- [`Rgb`](project/animation.md#rgb): An opaque color as a color picker shows it: straight, sRGB-encoded components in `0..=1`.

### [Effects and compositions](project/effects.md)

Effect invocations and the composition graphs that build a clip's picture.

- [`ClipEffect`](project/effects.md#clipeffect): One versioned effect invocation: a composition's effect or transition node, a timeline transition, or an effect generator.
- [`EffectValue`](project/effects.md#effectvalue): Serializable value supplied to one runtime effect parameter.
- [`ClipComposition`](project/effects.md#clipcomposition): A clip's use of a `Composition`, and how its time maps onto it.
- [`Composition`](project/effects.md#composition): An acyclic graph of image operations with one selected output.
- [`CompositionId`](project/effects.md#compositionid): A stable composition-graph identifier.
- [`CompositionControl`](project/effects.md#compositioncontrol): A node setting a composition exposes to group nodes: an effect or transition parameter of one of its nodes.
- [`CompositionNode`](project/effects.md#compositionnode): One image operation in a `Composition`.
- [`NodeId`](project/effects.md#nodeid): A stable identifier of a node within one composition graph.
- [`NodeOp`](project/effects.md#nodeop): The operation of a `CompositionNode`.
- [`MergeLayer`](project/effects.md#mergelayer): One layer of a `NodeOp::Merge`.

### [Generators, shapes and paths](project/generators.md)

Generated sources, vector shapes and paths, and the paints that fill them.

- [`Generator`](project/generators.md#generator): The picture of a generated source.
- [`Paint`](project/generators.md#paint): A color or gradient.
- [`GradientStop`](project/generators.md#gradientstop): One color of a gradient.
- [`Spread`](project/generators.md#spread): What a linear or radial gradient shows outside its first and last stops.
- [`ShapeItem`](project/generators.md#shapeitem): One entry of a shapes generator's content tree.
- [`ShapeGeometry`](project/generators.md#shapegeometry): A geometry alone, as a mask's outline is.
- [`ShapeTransform`](project/generators.md#shapetransform): A group's placement.
- [`PolystarKind`](project/generators.md#polystarkind): What kind of figure a polystar is.
- [`Path`](project/generators.md#path): One or more subpaths.
- [`Subpath`](project/generators.md#subpath): A run of vertices joined by cubic Bezier segments.
- [`PathVertex`](project/generators.md#pathvertex): A path vertex and its tangents.
- [`FillRule`](project/generators.md#fillrule): Which regions of a path are inside it.
- [`LineCap`](project/generators.md#linecap): How an open stroke ends.
- [`LineJoin`](project/generators.md#linejoin): How stroke segments meet at a vertex.
- [`Dash`](project/generators.md#dash): A dash pattern.
- [`TrimMode`](project/generators.md#trimmode): What a trim measures.

### [Text](project/text.md)

Text content, its style, its boxes and the animators that move it by unit.

- [`TextContent`](project/text.md#textcontent): A text: one string, or runs whose texts joined are the text.
- [`TextRun`](project/text.md#textrun): A piece of a text with its own style, that animators' Class and Timing selectors can pick.
- [`TextRunStyle`](project/text.md#textrunstyle): A run's changes to its holder's text style, as an inline box's own CSS properties.
- [`TextStyle`](project/text.md#textstyle): How text looks and where it lies, for caption cues or a text `Generator`.
- [`TextStylePatch`](project/text.md#textstylepatch): Changes to a `TextStyle`.
- [`TextAlign`](project/text.md#textalign): How lines of text align within it.
- [`FontStyle`](project/text.md#fontstyle): Which faces of a family text prefers, as CSS `font-style`.
- [`FontSizeFit`](project/text.md#fontsizefit): The font sizes a text is fitted between, as fractions of the canvas's shorter side.
- [`LineClamp`](project/text.md#lineclamp): Lines past a clamp point are discarded, as CSS Overflow 4 `line-clamp` discards them.
- [`BlockEllipsis`](project/text.md#blockellipsis): What ends a line that a clamp cuts, as CSS `block-ellipsis`.
- [`TextStroke`](project/text.md#textstroke): A band around the glyphs and the strokes listed before it, drawn behind them.
- [`TextDash`](project/text.md#textdash): Dashes along a box border, as SVG `stroke-dasharray` and `stroke-dashoffset`: they start at the end of the top-left corner and run clockwise.
- [`TextShadow`](project/text.md#textshadow): A shadow of a text's glyphs and strokes, behind them.
- [`TextBackground`](project/text.md#textbackground): A box behind each line of text, as CSS draws an inline box's background with `box-decoration-break: clone`: each line's box has its own padding, radius and border.
- [`TextBoxBorder`](project/text.md#textboxborder): The border of a text box, drawn inside the box's edge.
- [`TextBoxExtent`](project/text.md#textboxextent): Which part of each line a text's background box spans, where tracking and pushing place its characters.
- [`TextInsets`](project/text.md#textinsets): A length on each side of a text box, as fractions of the font size: one number for every side, the CSS shorthand of one to four numbers ("0.1 0.3": top first, clockwise), or the sides object, missing sides 0.
- [`TextHighlight`](project/text.md#texthighlight): A box over the timed run being said, sliding from run to run, drawn over the background boxes and under the glyphs.
- [`HighlightGap`](project/text.md#highlightgap): What a highlight does after its run ends, before the next starts.
- [`TextReveal`](project/text.md#textreveal): A straight edge that shows a unit up to it, as a linear wipe: across the unit's box (its advances by its em boxes, outset by its strokes) in the direction `angle_degrees`.
- [`TextUnit`](project/text.md#textunit): The units a Range selector counts.
- [`TextAnimator`](project/text.md#textanimator): One animator: what it selects, and what it does to what it selects.
- [`AnimatorGrouping`](project/text.md#animatorgrouping): The units whose clusters scale and turn about one pivot, as After Effects' Anchor Point Grouping.
- [`TextAnimatorProperties`](project/text.md#textanimatorproperties): What an animator does to each character, in proportion to its selection.
- [`TextSelector`](project/text.md#textselector): How an animator selects characters.
- [`RangeShape`](project/text.md#rangeshape): How selection rises and falls across a Range selector's range.
- [`RangeUnits`](project/text.md#rangeunits): What a Range selector's start, end and offset count in.
- [`RunState`](project/text.md#runstate): Which runs a Timing selector selects.
- [`RunTime`](project/text.md#runtime): A run's time span.

### [Layout](project/layout.md)

Boxes laid out by CSS flexbox and grid rules, and the lengths they take.

- [`LayoutNode`](project/layout.md#layoutnode): One box of a layout tree.
- [`LayoutShape`](project/layout.md#layoutshape): A box's shapes, drawn as a shapes generator draws its items on a picture the size of the box's content box.
- [`Display`](project/layout.md#display): How a box lays its children out.
- [`Position`](project/layout.md#position): Whether a box is in its parent's flow.
- [`FlexDirection`](project/layout.md#flexdirection): The main axis of a flex container.
- [`FlexWrap`](project/layout.md#flexwrap): Whether a flex container's children wrap.
- [`JustifyContent`](project/layout.md#justifycontent): Where children lie along a container's main axis, or a grid's columns in it.
- [`AlignItems`](project/layout.md#alignitems): Where children lie across a flex container's main axis, or in their grid areas.
- [`AlignContent`](project/layout.md#aligncontent): Where the lines of a wrapping flex container, or a grid's rows, lie across the container.
- [`GridAutoFlow`](project/layout.md#gridautoflow): How a grid places items that have no placement of their own.
- [`GridPlacement`](project/layout.md#gridplacement): Where a grid item lies on one axis, as CSS writes it: 2, "1 / 3", "span 2", "2 / span 3", "auto".
- [`TrackList`](project/layout.md#tracklist): A grid track list as CSS writes it: "1fr 2fr 120px", "repeat(3, minmax(100px, 1fr))", "repeat(auto-fill, 160px)", "auto min-content max-content", "fit-content(200px)".
- [`Overflow`](project/layout.md#overflow): Whether content past a box's padding box is drawn.
- [`LayoutBorder`](project/layout.md#layoutborder): A border inside the border box, as wide on every side.
- [`LayoutInset`](project/layout.md#layoutinset): Where an absolute box lies in its parent's padding box.
- [`LayoutFontSizeFit`](project/layout.md#layoutfontsizefit): The font sizes a layout text is fitted between, as a text style's `FontSizeFit`, in layout sizes.
- [`LayoutLength`](project/layout.md#layoutlength): A length: a number is a fraction of the layout picture's shorter side, "<n>px" pixels of the project canvas, "<n>%" a percent of the parent's content box along the field's axis.
- [`LayoutSize`](project/layout.md#layoutsize): A length that may not be a percent: a number is a fraction of the layout picture's shorter side, "<n>px" pixels of the project canvas.
- [`LayoutOffset`](project/layout.md#layoutoffset): An offset, x right and y down: one or two lengths as CSS translate writes them (y 0 when missing), or {x, y}.
- [`Insets`](project/layout.md#insets): A length on each side of a box: one length for every side, the CSS shorthand of one to four lengths ("8px 16px": top first, clockwise), or the sides object, missing sides 0.

### [Audio](project/audio.md)

Clip, track and master audio, buses and sends, and the audio effects.

- [`AudioProperties`](project/audio.md#audioproperties): Per-clip audio presentation controls.
- [`TrackAudio`](project/audio.md#trackaudio): Per-track audio bus controls.
- [`MasterAudio`](project/audio.md#masteraudio): Project-wide master bus settings.
- [`AudioBus`](project/audio.md#audiobus): A named bus: it sums what tracks and other buses route into it, runs its effects, and outputs through its fader to another bus or the master.
- [`BusId`](project/audio.md#busid): A stable audio-bus identifier.
- [`AudioSend`](project/audio.md#audiosend): A copy of a track's or bus's signal added into a bus.
- [`AudioNodeRef`](project/audio.md#audionoderef): A track or a bus, named by its id.
- [`SendTap`](project/audio.md#sendtap): Where a send takes its copy of the signal.
- [`ChannelMap`](project/audio.md#channelmap): What the left and right channels play of a stream's channels: each a sum of weighted channels, where terms naming one channel add.
- [`ChannelTerm`](project/audio.md#channelterm): One channel of a stream and its weight in a row of a `ChannelMap`.
- [`AudioEffect`](project/audio.md#audioeffect): A serializable audio effect applied to a clip, a track, a bus or the master.
- [`EqBand`](project/audio.md#eqband): A single equalizer section stored independently from its DSP implementation.
- [`EqBandKind`](project/audio.md#eqbandkind): The filter shape of one equalizer band, by the Audio EQ Cookbook's second-order forms.
- [`Limiter`](project/audio.md#limiter): Final peak limiter placed at the end of the master bus.
- [`Detector`](project/audio.md#detector): How a compressor measures the level it compresses by.
- [`DetectorFilter`](project/audio.md#detectorfilter): One static filter before a compressor's or expander's level detector, so that only a band of the detected signal drives the gain.
- [`FadeShape`](project/audio.md#fadeshape): Curve applied by a clip's fade in and fade out.

### [Captions](project/captions.md)

Caption cues and captions made from word times.

- [`Captions`](project/captions.md#captions): What a caption track shows: its cues, in its style.
- [`CaptionCue`](project/captions.md#captioncue): Text shown over one timeline interval.
- [`CaptionsFromWords`](project/captions.md#captionsfromwords): Caption cues built from a `words` data set.

### [Data sets](project/data.md)

Data sets that values follow, how they are anchored, and who made them.

- [`DataSet`](project/data.md#dataset): Values derived from media, anchored to a source's clock or the timeline's.
- [`DataSetId`](project/data.md#datasetid): A stable data-set identifier.
- [`DataAnchor`](project/data.md#dataanchor)
- [`DataVia`](project/data.md#datavia): The reader whose clock maps time onto a source-anchored data set.
- [`DataSpace`](project/data.md#dataspace): Where a bound point is read.
- [`DataRemap`](project/data.md#dataremap): A linear map from `input` to `output`, clamped to `output`.
- [`DataInterpolation`](project/data.md#datainterpolation): How a sampled data set reads between its samples.
- [`DataInterval`](project/data.md#datainterval): One timed range; `start == end` is an instant.
- [`DataWord`](project/data.md#dataword): One timed word.
- [`CorrectionRef`](project/data.md#correctionref): A `similarity` data set applied to a clip's own picture before its transform.
- [`MadeBy`](project/data.md#madeby): Which extractor made a data set.
- [`MadeByPlugin`](project/data.md#madebyplugin): The plugin build that made a data set.
- [`SuppliedFile`](project/data.md#suppliedfile): A file of a resource slot that a plugin run read, by name and content, never by path.

### [Color](project/color.md)

Color metadata of sources, the working color pipeline and the blend space.

- [`ColorPipeline`](project/color.md#colorpipeline): How sources' colors come into the working space.
- [`ColorMetadata`](project/color.md#colormetadata): Host-independent video color description.
- [`ColorPrimaries`](project/color.md#colorprimaries): RGB primary chromaticities a source or export declares.
- [`TransferFunction`](project/color.md#transferfunction): Encoded transfer curve.
- [`ColorMatrix`](project/color.md#colormatrix): Coefficients used to decode source components.
- [`ColorRange`](project/color.md#colorrange): Nominal encoded component range.
- [`DynamicRange`](project/color.md#dynamicrange): Standard or high dynamic range; must agree with the transfer.
- [`LinearPrimaries`](project/color.md#linearprimaries): Named RGB primaries linear-light media may be in, each with its own white point.
- [`BlendSpace`](project/color.md#blendspace): The color space in which blend modes are evaluated.

## compose

### [The spec and its settings](compose/spec.md)

The spec's root, its canvas, loudness and theme, and the list of node types.

- [`VideoSpec`](compose/spec.md#videospec): A whole video: a body, what is drawn over it, and what plays under it.
- [`Node`](compose/spec.md#node): One part of a video.
- [`Canvas`](compose/spec.md#canvas): The canvas: a preset name, or its parts.
- [`CustomCanvas`](compose/spec.md#customcanvas): A canvas by its parts.
- [`FrameRateChoice`](compose/spec.md#frameratechoice): A frame rate, as a number or exactly.
- [`Loudness`](compose/spec.md#loudness): The loudness an export normalizes to: a target, or a target and a ceiling.
- [`LoudnessTarget`](compose/spec.md#loudnesstarget): The loudness an export normalizes to.
- [`ThemeChoice`](compose/spec.md#themechoice): A theme by name, or one built on a named theme.
- [`Theme`](compose/spec.md#theme): How text, panels and timings look.
- [`ThemeColor`](compose/spec.md#themecolor): A theme color, so a design follows whatever theme it is drawn with.
- [`ThemeToken`](compose/spec.md#themetoken): A theme's named colors.
- [`ThemeLength`](compose/spec.md#themelength): One of the theme's lengths times `scale`, as a fraction of the picture's shorter side.
- [`LengthToken`](compose/spec.md#lengthtoken): A theme's named lengths.
- [`Size`](compose/spec.md#size): A size in pixels, or one of the theme's lengths.

### [Containers](compose/containers.md)

Nodes that arrange other nodes: in turn, over each other, in a grid, as one layer or in boxes.

- [`sequence`](compose/containers.md#sequence): Children one after another, with transitions between them.
- [`stack`](compose/containers.md#stack): Children over each other, each over the ones before.
- [`grid`](compose/containers.md#grid): Children in the cells of a grid, row by row.
- [`group`](compose/containers.md#group): Children drawn together into one picture, which then takes an opacity, a blend mode, effects and a transform as one layer.
- [`adjustment`](compose/containers.md#adjustment): No picture of its own: its effects apply to everything under it.
- [`box`](compose/containers.md#box) (also `BoxNode`): Boxes laid out by CSS flexbox or grid around text, shapes and any other node.
- [`TransitionChoice`](compose/containers.md#transitionchoice): A sequence's transitions: none, the theme's, or one given.
- [`Transition`](compose/containers.md#transition): The transition between two neighbours of a sequence.
- [`GridLength`](compose/containers.md#gridlength): How long a grid of clips of different lengths lasts.
- [`GroupTransform`](compose/containers.md#grouptransform): A group's movement, about `anchor`.
- [`BoxChild`](compose/containers.md#boxchild): A box's child: a node, or `{"box": item fields, "node": node}` when it has item fields (size, flex or grid placement, `aspect_ratio`, `border_radius`, `margin`).
- [`PlacedChild`](compose/containers.md#placedchild): A box child with item fields.
- [`BoxBorder`](compose/containers.md#boxborder): A box border.
- [`LayoutSize2`](compose/containers.md#layoutsize2): A layout size: a number is a fraction of the picture's shorter side, `"<n>px"` canvas pixels.

### [Media and sound](compose/media.md)

Video, still and sound files, slideshows and music beds, and how a picture fills its area.

- [`media`](compose/media.md#media): A video or still file.
- [`audio`](compose/media.md#audio): A sound file.
- [`music_bed`](compose/media.md#music_bed): Music under the video, faded in and out and ducked under speech.
- [`slideshow`](compose/media.md#slideshow): Stills or clips in turn, with transitions and slow zooms.
- [`captioned_video`](compose/media.md#captioned_video): A video under its captions.
- [`MediaItem`](compose/media.md#mediaitem): A file given by its path alone, or a media node.
- [`FileKind`](compose/media.md#filekind): What a media file holds, when its extension does not say.
- [`Fit`](compose/media.md#fit): How a picture fills its area.
- [`Align`](compose/media.md#align): A point of an area: its center, an edge's middle or a corner.
- [`SpeedPoint`](compose/media.md#speedpoint): The speed of a video at one time of its node.
- [`WhenLong`](compose/media.md#whenlong): What a video longer than its node does.
- [`WhenShort`](compose/media.md#whenshort): What a video shorter than its node does once it ends.

### [Text and captions](compose/text.md)

Text, counters and captions, and how they look and appear.

- [`text`](compose/text.md#text): Text.
- [`counter`](compose/text.md#counter): A number counting from one value to another, as text.
- [`captions`](compose/text.md#captions): Timed text from cues, a SubRip or WebVTT file, or word timestamps.
- [`CaptionsNode`](compose/text.md#captionsnode): Timed text.
- [`Cue`](compose/text.md#cue): Text over an interval.
- [`CaptionStyle`](compose/text.md#captionstyle): How captions look.
- [`SpeakerLook`](compose/text.md#speakerlook): How one speaker's captions look.
- [`TextRole`](compose/text.md#textrole): A theme text style.
- [`TextFit`](compose/text.md#textfit): The font sizes a text is fitted between, in pixels.
- [`Ellipsis`](compose/text.md#ellipsis): What ends a cut line: an ellipsis or nothing (`true`, `false`), or a text.
- [`NumberFormat`](compose/text.md#numberformat): How a counter writes its number.
- [`Reveal`](compose/text.md#reveal): A text revealed a unit at a time.
- [`RevealKind`](compose/text.md#revealkind): How a revealed unit appears.
- [`RevealUnit`](compose/text.md#revealunit): The unit a text is revealed by.

### [Shapes, mattes and masks](compose/shapes.md)

Colors, generators and shapes, the paints that fill them, and mattes and masks.

- [`color`](compose/shapes.md#color): An area painted one color.
- [`generator`](compose/shapes.md#generator): An area drawn by a generator: noise, a pattern, or a generator the host registers.
- [`shape`](compose/shapes.md#shape): Shapes drawn with one fill and one stroke: bars, frames, dividers, badges, icons.
- [`matte`](compose/shapes.md#matte): A node shown only where another node's picture is.
- [`mask`](compose/shapes.md#mask): A node shown only inside outlines.
- [`Geometry`](compose/shapes.md#geometry): One outline, in its area's unit square.
- [`Stroke`](compose/shapes.md#stroke): A line along outlines.
- [`Trim`](compose/shapes.md#trim): The part of outlines' length that is kept, from `start` to `end`, shifted by `offset` turns.
- [`MaskShape`](compose/shapes.md#maskshape): One mask outline and how it combines with those before it.
- [`MatteUse`](compose/shapes.md#matteuse): What of a matte's picture is coverage.
- [`PaintChoice`](compose/shapes.md#paintchoice): A color, a theme color, or a gradient.
- [`SolidColor`](compose/shapes.md#solidcolor): One color: a theme color, CSS hex, or the project's color object.
- [`LinearPaint`](compose/shapes.md#linearpaint): `{"linear": gradient}`.
- [`RadialPaint`](compose/shapes.md#radialpaint): `{"radial": gradient}`.
- [`ConicPaint`](compose/shapes.md#conicpaint): `{"conic": gradient}`.
- [`Gradient`](compose/shapes.md#gradient): Colors spread over a gradient.
- [`Stop`](compose/shapes.md#stop): One gradient color.
- [`OffsetStop`](compose/shapes.md#offsetstop): A gradient color at a set position.

### [Components and templates](compose/templates.md)

The built-in template nodes, by their bare names and their `alpha2/` ids, and any other template.

- [`title`](compose/templates.md#title) (also `alpha2/title`): A title and an optional subtitle over what is under it, fading in and out.
- [`title_card`](compose/templates.md#title_card) (also `alpha2/title-card`): A title and an optional subtitle on a background of their own, fading in and out as one picture.
- [`lower_third`](compose/templates.md#lower_third) (also `alpha2/lower-third`): A name and an optional role in the lower left, on panels beside an accent bar.
- [`end_card`](compose/templates.md#end_card) (also `alpha2/end-card`): A closing title, an optional subtitle and an optional logo on a background, fading in and out as one picture.
- [`logo`](compose/templates.md#logo) (also `alpha2/logo`): An image or video in a corner, inside a margin, at a size relative to the canvas.
- [`reframe`](compose/templates.md#reframe) (also `alpha2/reframe`): A video whole in the area, over a blurred copy of itself that covers it: a clip of another shape on this canvas.
- [`comparison_grid`](compose/templates.md#comparison_grid) (also `alpha2/comparison-grid`): Clips side by side in a grid, each with an optional label; one of them may be heard.
- [`alpha2/circle-reveal`](compose/templates.md#alpha2circle-reveal): Shows a node through a circle that grows from the middle of its area until it covers it.
- [`alpha2/wipe-reveal`](compose/templates.md#alpha2wipe-reveal): Shows a node as an edge sweeps across its area.
- [`owner/name`](compose/templates.md#ownername): A node template by its id, bound to `with`.

### [Motion and parameter forms](compose/motion.md)

Entrances and exits, values that change over a node's time, timing curves, and effect uses.

- [`Motion`](compose/motion.md#motion): An entrance or exit, timed from the node's own start or back from its own end.
- [`MotionKind`](compose/motion.md#motionkind): What an entrance or exit moves.
- [`Direction`](compose/motion.md#direction): A direction of travel on the canvas.
- [`Inset`](compose/motion.md#inset): Space kept clear inside an area.
- [`Anim`](compose/motion.md#anim): A value over a node's time: a constant, a ramp from one value to another, or keys.
- [`Ramp`](compose/motion.md#ramp): A change from one value to another; before it the value is `from`, after it `to`.
- [`Keys`](compose/motion.md#keys): Values at times; the value holds before the first and after the last.
- [`Key`](compose/motion.md#key): One keyed value.
- [`EasingChoice`](compose/motion.md#easingchoice): A timing curve: a name, a CSS easing function, a spring or a project easing object.
- [`SpringChoice`](compose/motion.md#springchoice): A mass on a damped spring, released toward its target.
- [`SpringKind`](compose/motion.md#springkind): The tag of a `SpringChoice`.
- [`EffectUse`](compose/motion.md#effectuse): One effect: a built-in by its short name, or any effect by its full id, with its parameters by name.
- [`GeneratorUse`](compose/motion.md#generatoruse): One generator: a built-in by its short name, or any generator by its full id, with its parameters by name.
- [`EffectRamp`](compose/motion.md#effectramp): A change from `from` to `to` over the node's time.
- [`EffectKeys`](compose/motion.md#effectkeys): Values at seconds from the node's start.

### [Engine-level nodes](compose/engine.md)

Nodes that take project types as they are; the core schema leaves them out.

- [`raw`](compose/engine.md#raw): Part of a project (sources, tracks, compositions) at its own times.
- [`layout`](compose/engine.md#layout): A layout generator: boxes, text and shapes laid out by CSS flexbox and grid.

## effects

### [Effects](effects/effects.md)

The built-in effects of the groups Color, Keying, Blur & Sharpen, Stylize, Distort, with their parameters.

- [`alpha2.effect.color-controls`](effects/effects.md#alpha2effectcolor-controls) (also `color-controls`): Color Controls (Color).
- [`alpha2.effect.lut-3d`](effects/effects.md#alpha2effectlut-3d) (also `lut-3d`): 3D LUT (Color).
- [`alpha2.effect.invert`](effects/effects.md#alpha2effectinvert) (also `invert`): Invert (Color).
- [`alpha2.effect.black-and-white`](effects/effects.md#alpha2effectblack-and-white) (also `black-and-white`): Black & White (Color).
- [`alpha2.effect.sepia`](effects/effects.md#alpha2effectsepia) (also `sepia`): Sepia (Color).
- [`alpha2.effect.duotone`](effects/effects.md#alpha2effectduotone) (also `duotone`): Duotone (Color).
- [`alpha2.effect.gradient-map`](effects/effects.md#alpha2effectgradient-map) (also `gradient-map`): Gradient Map (Color).
- [`alpha2.effect.posterize`](effects/effects.md#alpha2effectposterize) (also `posterize`): Posterize (Color).
- [`alpha2.effect.threshold`](effects/effects.md#alpha2effectthreshold) (also `threshold`): Threshold (Color).
- [`alpha2.effect.levels`](effects/effects.md#alpha2effectlevels) (also `levels`): Levels (Color).
- [`alpha2.effect.hue-saturation`](effects/effects.md#alpha2effecthue-saturation) (also `hue-saturation`): Hue/Saturation (Color).
- [`alpha2.effect.vibrance`](effects/effects.md#alpha2effectvibrance) (also `vibrance`): Vibrance (Color).
- [`alpha2.effect.channel-mixer`](effects/effects.md#alpha2effectchannel-mixer) (also `channel-mixer`): Channel Mixer (Color).
- [`alpha2.effect.lift-gamma-gain`](effects/effects.md#alpha2effectlift-gamma-gain) (also `lift-gamma-gain`): Lift Gamma Gain (Color).
- [`alpha2.effect.color-isolate`](effects/effects.md#alpha2effectcolor-isolate) (also `color-isolate`): Color Isolate (Color).
- [`alpha2.effect.solarize`](effects/effects.md#alpha2effectsolarize) (also `solarize`): Solarize (Color).
- [`alpha2.effect.fill`](effects/effects.md#alpha2effectfill) (also `fill`): Fill (Color).
- [`alpha2.effect.chroma-key`](effects/effects.md#alpha2effectchroma-key) (also `chroma-key`): Chroma Key (Keying).
- [`alpha2.effect.luma-key`](effects/effects.md#alpha2effectluma-key) (also `luma-key`): Luma Key (Keying).
- [`alpha2.effect.spill-suppress`](effects/effects.md#alpha2effectspill-suppress) (also `spill-suppress`): Spill Suppress (Keying).
- [`alpha2.effect.alpha-adjust`](effects/effects.md#alpha2effectalpha-adjust) (also `alpha-adjust`): Alpha Adjust (Keying).
- [`alpha2.effect.matte-choker`](effects/effects.md#alpha2effectmatte-choker) (also `matte-choker`): Matte Choker (Keying).
- [`alpha2.effect.set-matte`](effects/effects.md#alpha2effectset-matte) (also `set-matte`): Set Matte (Keying).
- [`alpha2.effect.gaussian-blur`](effects/effects.md#alpha2effectgaussian-blur) (also `gaussian-blur`): Gaussian Blur (Blur & Sharpen).
- [`alpha2.effect.sharpen`](effects/effects.md#alpha2effectsharpen) (also `sharpen`): Sharpen (Blur & Sharpen).
- [`alpha2.effect.directional-blur`](effects/effects.md#alpha2effectdirectional-blur) (also `directional-blur`): Directional Blur (Blur & Sharpen).
- [`alpha2.effect.radial-blur`](effects/effects.md#alpha2effectradial-blur) (also `radial-blur`): Radial Blur (Blur & Sharpen).
- [`alpha2.effect.unsharp-mask`](effects/effects.md#alpha2effectunsharp-mask) (also `unsharp-mask`): Unsharp Mask (Blur & Sharpen).
- [`alpha2.effect.tilt-shift`](effects/effects.md#alpha2effecttilt-shift) (also `tilt-shift`): Tilt Shift (Blur & Sharpen).
- [`alpha2.effect.lens-blur`](effects/effects.md#alpha2effectlens-blur) (also `lens-blur`): Lens Blur (Blur & Sharpen).
- [`alpha2.effect.surface-blur`](effects/effects.md#alpha2effectsurface-blur) (also `surface-blur`): Surface Blur (Blur & Sharpen).
- [`alpha2.effect.vignette`](effects/effects.md#alpha2effectvignette) (also `vignette`): Vignette (Stylize).
- [`alpha2.effect.glow`](effects/effects.md#alpha2effectglow) (also `glow`): Glow (Stylize).
- [`alpha2.effect.film-grain`](effects/effects.md#alpha2effectfilm-grain) (also `film-grain`): Film Grain (Stylize).
- [`alpha2.effect.rgb-split`](effects/effects.md#alpha2effectrgb-split) (also `rgb-split`): RGB Split (Stylize).
- [`alpha2.effect.glitch`](effects/effects.md#alpha2effectglitch) (also `glitch`): Glitch (Stylize).
- [`alpha2.effect.crt`](effects/effects.md#alpha2effectcrt) (also `crt`): CRT (Stylize).
- [`alpha2.effect.vhs`](effects/effects.md#alpha2effectvhs) (also `vhs`): VHS (Stylize).
- [`alpha2.effect.halftone`](effects/effects.md#alpha2effecthalftone) (also `halftone`): Halftone (Stylize).
- [`alpha2.effect.emboss`](effects/effects.md#alpha2effectemboss) (also `emboss`): Emboss (Stylize).
- [`alpha2.effect.edge-detect`](effects/effects.md#alpha2effectedge-detect) (also `edge-detect`): Edge Detect (Stylize).
- [`alpha2.effect.drop-shadow`](effects/effects.md#alpha2effectdrop-shadow) (also `drop-shadow`): Drop Shadow (Stylize).
- [`alpha2.effect.outline`](effects/effects.md#alpha2effectoutline) (also `outline`): Outline (Stylize).
- [`alpha2.effect.light-leak`](effects/effects.md#alpha2effectlight-leak) (also `light-leak`): Light Leak (Stylize).
- [`alpha2.effect.letterbox`](effects/effects.md#alpha2effectletterbox) (also `letterbox`): Letterbox (Stylize).
- [`alpha2.effect.oil-paint`](effects/effects.md#alpha2effectoil-paint) (also `oil-paint`): Oil Paint (Stylize).
- [`alpha2.effect.pixelate`](effects/effects.md#alpha2effectpixelate) (also `pixelate`): Pixelate (Distort).
- [`alpha2.effect.crop`](effects/effects.md#alpha2effectcrop) (also `crop`): Crop (Distort).
- [`alpha2.effect.mirror`](effects/effects.md#alpha2effectmirror) (also `mirror`): Mirror (Distort).
- [`alpha2.effect.swirl`](effects/effects.md#alpha2effectswirl) (also `swirl`): Swirl (Distort).
- [`alpha2.effect.bulge`](effects/effects.md#alpha2effectbulge) (also `bulge`): Bulge (Distort).
- [`alpha2.effect.wave-warp`](effects/effects.md#alpha2effectwave-warp) (also `wave-warp`): Wave Warp (Distort).
- [`alpha2.effect.ripple`](effects/effects.md#alpha2effectripple) (also `ripple`): Ripple (Distort).
- [`alpha2.effect.lens-distortion`](effects/effects.md#alpha2effectlens-distortion) (also `lens-distortion`): Lens Distortion (Distort).
- [`alpha2.effect.polar-coordinates`](effects/effects.md#alpha2effectpolar-coordinates) (also `polar-coordinates`): Polar Coordinates (Distort).
- [`alpha2.effect.offset`](effects/effects.md#alpha2effectoffset) (also `offset`): Offset (Distort).
- [`alpha2.effect.corner-pin`](effects/effects.md#alpha2effectcorner-pin) (also `corner-pin`): Corner Pin (Distort).
- [`alpha2.effect.shake`](effects/effects.md#alpha2effectshake) (also `shake`): Shake (Distort).
- [`alpha2.effect.turbulent-displace`](effects/effects.md#alpha2effectturbulent-displace) (also `turbulent-displace`): Turbulent Displace (Distort).
- [`alpha2.effect.displacement-map`](effects/effects.md#alpha2effectdisplacement-map) (also `displacement-map`): Displacement Map (Distort).
- [`alpha2.effect.kaleidoscope`](effects/effects.md#alpha2effectkaleidoscope) (also `kaleidoscope`): Kaleidoscope (Distort).
- [`alpha2.effect.tile`](effects/effects.md#alpha2effecttile) (also `tile`): Tile (Distort).

### [Transitions](effects/transitions.md)

The built-in transitions of the groups Classic, Wipes, Shapes, Zoom & Blur, with their parameters.

- [`alpha2.transition.fade`](effects/transitions.md#alpha2transitionfade) (also `fade`): Fade (Classic).
- [`alpha2.transition.directional`](effects/transitions.md#alpha2transitiondirectional) (also `directional`): Directional (Classic).
- [`alpha2.transition.circle-open`](effects/transitions.md#alpha2transitioncircle-open) (also `circle-open`): Circle Open (Classic).
- [`alpha2.transition.angular`](effects/transitions.md#alpha2transitionangular) (also `angular`): Angular (Classic).
- [`alpha2.transition.pixelize`](effects/transitions.md#alpha2transitionpixelize) (also `pixelize`): Pixelize (Classic).
- [`alpha2.transition.directional-wipe`](effects/transitions.md#alpha2transitiondirectional-wipe) (also `directional-wipe`): Directional Wipe (Classic).
- [`alpha2.transition.circle`](effects/transitions.md#alpha2transitioncircle) (also `circle`): Circle (Classic).
- [`alpha2.transition.cross-warp`](effects/transitions.md#alpha2transitioncross-warp) (also `cross-warp`): Cross Warp (Classic).
- [`alpha2.transition.dreamy`](effects/transitions.md#alpha2transitiondreamy) (also `dreamy`): Dreamy (Classic).
- [`alpha2.transition.radial`](effects/transitions.md#alpha2transitionradial) (also `radial`): Radial (Classic).
- [`alpha2.transition.bounce`](effects/transitions.md#alpha2transitionbounce) (also `bounce`): Bounce (Classic).
- [`alpha2.transition.directional-scaled`](effects/transitions.md#alpha2transitiondirectional-scaled) (also `directional-scaled`): Directional Scaled (Classic).
- [`alpha2.transition.slides`](effects/transitions.md#alpha2transitionslides) (also `slides`): Slides (Classic).
- [`alpha2.transition.fold`](effects/transitions.md#alpha2transitionfold) (also `fold`): Fold (Classic).
- [`alpha2.transition.directional-easing`](effects/transitions.md#alpha2transitiondirectional-easing) (also `directional-easing`): Directional Easing (Classic).
- [`alpha2.transition.hsv-fade`](effects/transitions.md#alpha2transitionhsv-fade) (also `hsv-fade`): HSV Fade (Classic).
- [`alpha2.transition.left-right`](effects/transitions.md#alpha2transitionleft-right) (also `left-right`): Left Right (Classic).
- [`alpha2.transition.top-bottom`](effects/transitions.md#alpha2transitiontop-bottom) (also `top-bottom`): Top Bottom (Classic).
- [`alpha2.transition.multiply-blend`](effects/transitions.md#alpha2transitionmultiply-blend) (also `multiply-blend`): Multiply Blend (Classic).
- [`alpha2.transition.rolls`](effects/transitions.md#alpha2transitionrolls) (also `rolls`): Rolls (Classic).
- [`alpha2.transition.split-slide-in-horizontal`](effects/transitions.md#alpha2transitionsplit-slide-in-horizontal) (also `split-slide-in-horizontal`): Split Slide In Horizontal (Classic).
- [`alpha2.transition.split-slide-in-vertical`](effects/transitions.md#alpha2transitionsplit-slide-in-vertical) (also `split-slide-in-vertical`): Split Slide In Vertical (Classic).
- [`alpha2.transition.split-slide-out-horizontal`](effects/transitions.md#alpha2transitionsplit-slide-out-horizontal) (also `split-slide-out-horizontal`): Split Slide Out Horizontal (Classic).
- [`alpha2.transition.split-slide-out-vertical`](effects/transitions.md#alpha2transitionsplit-slide-out-vertical) (also `split-slide-out-vertical`): Split Slide Out Vertical (Classic).
- [`alpha2.transition.split-slide-in-out-horizontal`](effects/transitions.md#alpha2transitionsplit-slide-in-out-horizontal) (also `split-slide-in-out-horizontal`): Split Slide In Out Horizontal (Classic).
- [`alpha2.transition.split-slide-in-out-vertical`](effects/transitions.md#alpha2transitionsplit-slide-in-out-vertical) (also `split-slide-in-out-vertical`): Split Slide In Out Vertical (Classic).
- [`alpha2.transition.rotate`](effects/transitions.md#alpha2transitionrotate) (also `rotate`): Rotate (Classic).
- [`alpha2.transition.x-axis-translation`](effects/transitions.md#alpha2transitionx-axis-translation) (also `x-axis-translation`): X Axis Translation (Classic).
- [`alpha2.transition.cover`](effects/transitions.md#alpha2transitioncover) (also `cover`): Cover (Classic).
- [`alpha2.transition.uncover`](effects/transitions.md#alpha2transitionuncover) (also `uncover`): Uncover (Classic).
- [`alpha2.transition.wipe-up`](effects/transitions.md#alpha2transitionwipe-up) (also `wipe-up`): Wipe Up (Wipes).
- [`alpha2.transition.wipe-down`](effects/transitions.md#alpha2transitionwipe-down) (also `wipe-down`): Wipe Down (Wipes).
- [`alpha2.transition.wipe-left`](effects/transitions.md#alpha2transitionwipe-left) (also `wipe-left`): Wipe Left (Wipes).
- [`alpha2.transition.wipe-right`](effects/transitions.md#alpha2transitionwipe-right) (also `wipe-right`): Wipe Right (Wipes).
- [`alpha2.transition.window-blinds`](effects/transitions.md#alpha2transitionwindow-blinds) (also `window-blinds`): Window Blinds (Wipes).
- [`alpha2.transition.window-slice`](effects/transitions.md#alpha2transitionwindow-slice) (also `window-slice`): Window Slice (Wipes).
- [`alpha2.transition.wind`](effects/transitions.md#alpha2transitionwind) (also `wind`): Wind (Wipes).
- [`alpha2.transition.pinwheel`](effects/transitions.md#alpha2transitionpinwheel) (also `pinwheel`): Pinwheel (Wipes).
- [`alpha2.transition.heart`](effects/transitions.md#alpha2transitionheart) (also `heart`): Heart (Wipes).
- [`alpha2.transition.horizontal-open`](effects/transitions.md#alpha2transitionhorizontal-open) (also `horizontal-open`): Horizontal Open (Wipes).
- [`alpha2.transition.horizontal-close`](effects/transitions.md#alpha2transitionhorizontal-close) (also `horizontal-close`): Horizontal Close (Wipes).
- [`alpha2.transition.vertical-open`](effects/transitions.md#alpha2transitionvertical-open) (also `vertical-open`): Vertical Open (Wipes).
- [`alpha2.transition.vertical-close`](effects/transitions.md#alpha2transitionvertical-close) (also `vertical-close`): Vertical Close (Wipes).
- [`alpha2.transition.screen-melt`](effects/transitions.md#alpha2transitionscreen-melt) (also `screen-melt`): Screen Melt (Wipes).
- [`alpha2.transition.squares-wire`](effects/transitions.md#alpha2transitionsquares-wire) (also `squares-wire`): Squares Wire (Wipes).
- [`alpha2.transition.static-wipe`](effects/transitions.md#alpha2transitionstatic-wipe) (also `static-wipe`): Static Wipe (Wipes).
- [`alpha2.transition.zoom-left-wipe`](effects/transitions.md#alpha2transitionzoom-left-wipe) (also `zoom-left-wipe`): Zoom Left Wipe (Wipes).
- [`alpha2.transition.zoom-right-wipe`](effects/transitions.md#alpha2transitionzoom-right-wipe) (also `zoom-right-wipe`): Zoom Right Wipe (Wipes).
- [`alpha2.transition.gradient-wipe`](effects/transitions.md#alpha2transitiongradient-wipe) (also `gradient-wipe`): Gradient Wipe (Wipes).
- [`alpha2.transition.box`](effects/transitions.md#alpha2transitionbox) (also `box`): Box (Shapes).
- [`alpha2.transition.chessboard`](effects/transitions.md#alpha2transitionchessboard) (also `chessboard`): Chessboard (Shapes).
- [`alpha2.transition.bow-tie`](effects/transitions.md#alpha2transitionbow-tie) (also `bow-tie`): Bow Tie (Shapes).
- [`alpha2.transition.bow-tie-horizontal`](effects/transitions.md#alpha2transitionbow-tie-horizontal) (also `bow-tie-horizontal`): Bow Tie Horizontal (Shapes).
- [`alpha2.transition.bow-tie-vertical`](effects/transitions.md#alpha2transitionbow-tie-vertical) (also `bow-tie-vertical`): Bow Tie Vertical (Shapes).
- [`alpha2.transition.fragment`](effects/transitions.md#alpha2transitionfragment) (also `fragment`): Fragment (Shapes).
- [`alpha2.transition.polar-function`](effects/transitions.md#alpha2transitionpolar-function) (also `polar-function`): Polar Function (Shapes).
- [`alpha2.transition.rectangle`](effects/transitions.md#alpha2transitionrectangle) (also `rectangle`): Rectangle (Shapes).
- [`alpha2.transition.rectangle-crop`](effects/transitions.md#alpha2transitionrectangle-crop) (also `rectangle-crop`): Rectangle Crop (Shapes).
- [`alpha2.transition.star-wipe`](effects/transitions.md#alpha2transitionstar-wipe) (also `star-wipe`): Star Wipe (Shapes).
- [`alpha2.transition.shape-wipe`](effects/transitions.md#alpha2transitionshape-wipe) (also `shape-wipe`): Shape Wipe (Shapes).
- [`alpha2.transition.defocus-blur`](effects/transitions.md#alpha2transitiondefocus-blur) (also `defocus-blur`): Defocus Blur (Zoom & Blur).
- [`alpha2.transition.dreamy-zoom`](effects/transitions.md#alpha2transitiondreamy-zoom) (also `dreamy-zoom`): Dreamy Zoom (Zoom & Blur).
- [`alpha2.transition.revolve`](effects/transitions.md#alpha2transitionrevolve) (also `revolve`): Revolve (Zoom & Blur).
- [`alpha2.transition.linear-blur`](effects/transitions.md#alpha2transitionlinear-blur) (also `linear-blur`): Linear Blur (Zoom & Blur).
- [`alpha2.transition.mosaic-tiles`](effects/transitions.md#alpha2transitionmosaic-tiles) (also `mosaic-tiles`): Mosaic Tiles (Zoom & Blur).
- [`alpha2.transition.rotate-scale-fade`](effects/transitions.md#alpha2transitionrotate-scale-fade) (also `rotate-scale-fade`): Rotate Scale Fade (Zoom & Blur).
- [`alpha2.transition.rotate-scale-vanish`](effects/transitions.md#alpha2transitionrotate-scale-vanish) (also `rotate-scale-vanish`): Rotate Scale Vanish (Zoom & Blur).
- [`alpha2.transition.scale-in`](effects/transitions.md#alpha2transitionscale-in) (also `scale-in`): Scale In (Zoom & Blur).
- [`alpha2.transition.simple-zoom-out`](effects/transitions.md#alpha2transitionsimple-zoom-out) (also `simple-zoom-out`): Simple Zoom Out (Zoom & Blur).
- [`alpha2.transition.zoom-in-circles`](effects/transitions.md#alpha2transitionzoom-in-circles) (also `zoom-in-circles`): Zoom In Circles (Zoom & Blur).
- [`alpha2.transition.zoom-in-out`](effects/transitions.md#alpha2transitionzoom-in-out) (also `zoom-in-out`): Zoom In Out (Zoom & Blur).
- [`alpha2.transition.zoom-blur`](effects/transitions.md#alpha2transitionzoom-blur) (also `zoom-blur`): Zoom Blur (Zoom & Blur).
- [`alpha2.transition.whip-pan`](effects/transitions.md#alpha2transitionwhip-pan) (also `whip-pan`): Whip Pan (Zoom & Blur).

### [Stylized transitions](effects/transitions-stylized.md)

The built-in transitions of the groups Stylized, 3D, Glitch, with their parameters.

- [`alpha2.transition.color-phase`](effects/transitions-stylized.md#alpha2transitioncolor-phase) (also `color-phase`): Color Phase (Stylized).
- [`alpha2.transition.fade-color`](effects/transitions-stylized.md#alpha2transitionfade-color) (also `fade-color`): Fade Color (Stylized).
- [`alpha2.transition.fade-grayscale`](effects/transitions-stylized.md#alpha2transitionfade-grayscale) (also `fade-grayscale`): Fade Grayscale (Stylized).
- [`alpha2.transition.morph`](effects/transitions-stylized.md#alpha2transitionmorph) (also `morph`): Morph (Stylized).
- [`alpha2.transition.ripple`](effects/transitions-stylized.md#alpha2transitionripple) (also `ripple`): Ripple (Stylized).
- [`alpha2.transition.squeeze`](effects/transitions-stylized.md#alpha2transitionsqueeze) (also `squeeze`): Squeeze (Stylized).
- [`alpha2.transition.simple-zoom`](effects/transitions-stylized.md#alpha2transitionsimple-zoom) (also `simple-zoom`): Simple Zoom (Stylized).
- [`alpha2.transition.circle-crop`](effects/transitions-stylized.md#alpha2transitioncircle-crop) (also `circle-crop`): Circle Crop (Stylized).
- [`alpha2.transition.colour-distance`](effects/transitions-stylized.md#alpha2transitioncolour-distance) (also `colour-distance`): Colour Distance (Stylized).
- [`alpha2.transition.polka-dots-curtain`](effects/transitions-stylized.md#alpha2transitionpolka-dots-curtain) (also `polka-dots-curtain`): Polka Dots Curtain (Stylized).
- [`alpha2.transition.directional-warp`](effects/transitions-stylized.md#alpha2transitiondirectional-warp) (also `directional-warp`): Directional Warp (Stylized).
- [`alpha2.transition.block-dissolve`](effects/transitions-stylized.md#alpha2transitionblock-dissolve) (also `block-dissolve`): Block Dissolve (Stylized).
- [`alpha2.transition.random-squares`](effects/transitions-stylized.md#alpha2transitionrandom-squares) (also `random-squares`): Random Squares (Stylized).
- [`alpha2.transition.burn-noise`](effects/transitions-stylized.md#alpha2transitionburn-noise) (also `burn-noise`): Burn Noise (Stylized).
- [`alpha2.transition.perlin`](effects/transitions-stylized.md#alpha2transitionperlin) (also `perlin`): Perlin (Stylized).
- [`alpha2.transition.film-burn`](effects/transitions-stylized.md#alpha2transitionfilm-burn) (also `film-burn`): Film Burn (Stylized).
- [`alpha2.transition.overexposure`](effects/transitions-stylized.md#alpha2transitionoverexposure) (also `overexposure`): Overexposure (Stylized).
- [`alpha2.transition.advanced-mosaic`](effects/transitions-stylized.md#alpha2transitionadvanced-mosaic) (also `advanced-mosaic`): Advanced Mosaic (Stylized).
- [`alpha2.transition.burn`](effects/transitions-stylized.md#alpha2transitionburn) (also `burn`): Burn (Stylized).
- [`alpha2.transition.crosshatch`](effects/transitions-stylized.md#alpha2transitioncrosshatch) (also `crosshatch`): Crosshatch (Stylized).
- [`alpha2.transition.butterfly-wave-scrawler`](effects/transitions-stylized.md#alpha2transitionbutterfly-wave-scrawler) (also `butterfly-wave-scrawler`): Butterfly Wave Scrawler (Stylized).
- [`alpha2.transition.crazy-parametric-fun`](effects/transitions-stylized.md#alpha2transitioncrazy-parametric-fun) (also `crazy-parametric-fun`): Crazy Parametric Fun (Stylized).
- [`alpha2.transition.edge`](effects/transitions-stylized.md#alpha2transitionedge) (also `edge`): Edge (Stylized).
- [`alpha2.transition.fly-eye`](effects/transitions-stylized.md#alpha2transitionfly-eye) (also `fly-eye`): Fly Eye (Stylized).
- [`alpha2.transition.hexagonalize`](effects/transitions-stylized.md#alpha2transitionhexagonalize) (also `hexagonalize`): Hexagonalize (Stylized).
- [`alpha2.transition.kaleidoscope`](effects/transitions-stylized.md#alpha2transitionkaleidoscope) (also `kaleidoscope`): Kaleidoscope (Stylized).
- [`alpha2.transition.luma-burn`](effects/transitions-stylized.md#alpha2transitionluma-burn) (also `luma-burn`): Luma Burn (Stylized).
- [`alpha2.transition.luminance-melt`](effects/transitions-stylized.md#alpha2transitionluminance-melt) (also `luminance-melt`): Luminance Melt (Stylized).
- [`alpha2.transition.power-kaleido`](effects/transitions-stylized.md#alpha2transitionpower-kaleido) (also `power-kaleido`): Power Kaleido (Stylized).
- [`alpha2.transition.random-noise`](effects/transitions-stylized.md#alpha2transitionrandom-noise) (also `random-noise`): Random Noise (Stylized).
- [`alpha2.transition.swirl`](effects/transitions-stylized.md#alpha2transitionswirl) (also `swirl`): Swirl (Stylized).
- [`alpha2.transition.undulating-burn-out`](effects/transitions-stylized.md#alpha2transitionundulating-burn-out) (also `undulating-burn-out`): Undulating Burn Out (Stylized).
- [`alpha2.transition.water-drop`](effects/transitions-stylized.md#alpha2transitionwater-drop) (also `water-drop`): Water Drop (Stylized).
- [`alpha2.transition.cube`](effects/transitions-stylized.md#alpha2transitioncube) (also `cube`): Cube (3D).
- [`alpha2.transition.doorway`](effects/transitions-stylized.md#alpha2transitiondoorway) (also `doorway`): Doorway (3D).
- [`alpha2.transition.swap`](effects/transitions-stylized.md#alpha2transitionswap) (also `swap`): Swap (3D).
- [`alpha2.transition.grid-flip`](effects/transitions-stylized.md#alpha2transitiongrid-flip) (also `grid-flip`): Grid Flip (3D).
- [`alpha2.transition.tiles-wave`](effects/transitions-stylized.md#alpha2transitiontiles-wave) (also `tiles-wave`): Tiles Wave (3D).
- [`alpha2.transition.book-flip`](effects/transitions-stylized.md#alpha2transitionbook-flip) (also `book-flip`): Book Flip (3D).
- [`alpha2.transition.simple-flip`](effects/transitions-stylized.md#alpha2transitionsimple-flip) (also `simple-flip`): Simple Flip (3D).
- [`alpha2.transition.page-peel`](effects/transitions-stylized.md#alpha2transitionpage-peel) (also `page-peel`): Page Peel (3D).
- [`alpha2.transition.strip-datamosh-glitch`](effects/transitions-stylized.md#alpha2transitionstrip-datamosh-glitch) (also `strip-datamosh-glitch`): Strip Datamosh Glitch (Glitch).
- [`alpha2.transition.drop-zone-flicker`](effects/transitions-stylized.md#alpha2transitiondrop-zone-flicker) (also `drop-zone-flicker`): Drop Zone Flicker (Glitch).
- [`alpha2.transition.glitch-displace`](effects/transitions-stylized.md#alpha2transitionglitch-displace) (also `glitch-displace`): Glitch Displace (Glitch).
- [`alpha2.transition.old-tv-lost-signal`](effects/transitions-stylized.md#alpha2transitionold-tv-lost-signal) (also `old-tv-lost-signal`): Old TV Lost Signal (Glitch).
- [`alpha2.transition.static-fade`](effects/transitions-stylized.md#alpha2transitionstatic-fade) (also `static-fade`): Static Fade (Glitch).
- [`alpha2.transition.tv-static`](effects/transitions-stylized.md#alpha2transitiontv-static) (also `tv-static`): TV Static (Glitch).
- [`alpha2.transition.parametric-glitch`](effects/transitions-stylized.md#alpha2transitionparametric-glitch) (also `parametric-glitch`): Parametric Glitch (Glitch).
- [`alpha2.transition.glitch`](effects/transitions-stylized.md#alpha2transitionglitch) (also `glitch`): Glitch (Glitch).

### [Generators](effects/generators.md)

The built-in generators of the groups Noise, Patterns, with their parameters.

- [`alpha2.generator.fractal-noise`](effects/generators.md#alpha2generatorfractal-noise) (also `fractal-noise`): Fractal Noise (Noise).
- [`alpha2.generator.cellular-noise`](effects/generators.md#alpha2generatorcellular-noise) (also `cellular-noise`): Cellular Noise (Noise).
- [`alpha2.generator.checkerboard`](effects/generators.md#alpha2generatorcheckerboard) (also `checkerboard`): Checkerboard (Patterns).
- [`alpha2.generator.grid`](effects/generators.md#alpha2generatorgrid) (also `grid`): Grid (Patterns).
