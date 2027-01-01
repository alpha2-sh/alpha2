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
- [`SourceMadeBy`](project/document.md#sourcemadeby): Which processor made a derived media source.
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
- [`Styled`](project/animation.md#styled): A text style value: the bare value, or an object with `mode` that is constant or controlled by sorted keyframes.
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
- [`NodeTimeMap`](project/effects.md#nodetimemap): Source time keyed over composition time: a media node's time remap.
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
- [`AnimatedPath`](project/generators.md#animatedpath): A path that is constant, controlled by sorted keyframes, or (in a mask) following one `points` channel per vertex.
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
- [`FontSynthesis`](project/text.md#fontsynthesis): Whether text may draw a bold its faces lack, as CSS `font-synthesis-weight`.
- [`FontSizeFit`](project/text.md#fontsizefit): The font sizes a text is fitted between, as fractions of the canvas's shorter side.
- [`LineClamp`](project/text.md#lineclamp): Lines past a clamp point are discarded, as CSS Overflow 4 `line-clamp` discards them.
- [`BlockEllipsis`](project/text.md#blockellipsis): What ends a line that a clamp cuts, as CSS `block-ellipsis`.
- [`TextStroke`](project/text.md#textstroke): A band around the glyphs and the strokes listed before it, drawn behind them.
- [`TextDash`](project/text.md#textdash): Dashes along a box border, as SVG `stroke-dasharray` and `stroke-dashoffset`: they start at the end of the top-left corner and run clockwise.
- [`TextShadow`](project/text.md#textshadow): A shadow of a text's glyphs and strokes, behind them.
- [`TextBackground`](project/text.md#textbackground): A box behind each line of text, as CSS draws an inline box's background with `box-decoration-break: clone`: each line's box has its own padding, radius and border.
- [`TextBoxBleed`](project/text.md#textboxbleed): Which edges of a text box run on to the edge of the text's frame (`TextBackground::bleed`).
- [`TextBoxBorder`](project/text.md#textboxborder): The border of a text box, drawn inside the box's edge.
- [`TextBoxExtent`](project/text.md#textboxextent): Which part of each line a text's background box spans, where tracking and pushing place its characters.
- [`TextBoxFollow`](project/text.md#textboxfollow): What a text's boxes move with (`TextBackground::follow`).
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
- [`RangeOrder`](project/text.md#rangeorder): The order a Range selector counts units in: each unit takes a rank, and the range runs over ranks, so units of one rank are selected alike.
- [`TextWaveform`](project/text.md#textwaveform): The form of a Wave selector over one cycle, which starts at the trough.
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
- [`LayoutClipPath`](project/layout.md#layoutclippath): A box's clip path: a mask outline in the box's padding box, so x is a fraction of its width, y of its height, and a corner radius of its shorter side.
- [`LayoutImage`](project/layout.md#layoutimage): A box's picture: an input of the generator node the layout belongs to, sized and placed in the box's content box as CSS `object-fit` and `object-position` place a replaced element's content, and cut off at the content box.
- [`ObjectFit`](project/layout.md#objectfit): How a box's picture is sized in its content box, as CSS `object-fit`.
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
- [`SpeakerLabel`](project/captions.md#speakerlabel): Text the engine puts before a cue's text naming its speaker, as CSS `::before` content with `attr()`.
- [`LabelPlacement`](project/captions.md#labelplacement): Where a `SpeakerLabel` goes.
- [`LabelWhen`](project/captions.md#labelwhen): Which cues a `SpeakerLabel` labels; a cue without a speaker never is.

### [Data sets](project/data.md)

Data sets that values follow, how they are anchored, and who made them.

- [`DataSet`](project/data.md#dataset): Values derived from media, anchored to a source's clock or the timeline's.
- [`DataSetId`](project/data.md#datasetid): A stable data-set identifier.
- [`DataAnchor`](project/data.md#dataanchor)
- [`DataVia`](project/data.md#datavia): The reader whose clock maps time onto a source-anchored data set.
- [`DataSpace`](project/data.md#dataspace): Where a bound point is read.
- [`DataMeasure`](project/data.md#datameasure): What a bound point is read as.
- [`DataRemap`](project/data.md#dataremap): A linear map from `input` to `output`, clamped to `output`.
- [`DataInterpolation`](project/data.md#datainterpolation): How a sampled data set reads between its samples.
- [`DataInterval`](project/data.md#datainterval): One timed range; `start == end` is an instant.
- [`DataWord`](project/data.md#dataword): One timed word.
- [`CorrectionRef`](project/data.md#correctionref): A `similarity` data set applied to a clip's own picture before its transform.
- [`MadeBy`](project/data.md#madeby): Which extractor made a data set.
- [`MadeByPlugin`](project/data.md#madebyplugin): The plugin build that made a data set or derived media source.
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
- [`Transition`](compose/containers.md#transition): The transition between two neighbors of a sequence.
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

- [`alpha2.effect.color-controls`](effects/effects.md#alpha2effectcolor-controls) (also `color-controls`): Color Controls (Color): Grades the picture in linear light with exposure, white balance, contrast around middle gray and saturation, then encodes it back to sRGB.
- [`alpha2.effect.lut-3d`](effects/effects.md#alpha2effectlut-3d) (also `lut-3d`): 3D LUT (Color): Recolors the picture through a 3D lookup table, the .cube file given as its lut resource: each straight sRGB-encoded color is looked up with trilinear interpolation, colors outside the table's domain clamped to its edge.
- [`alpha2.effect.invert`](effects/effects.md#alpha2effectinvert) (also `invert`): Invert (Color): Turns the picture into its negative: each sRGB-encoded channel becomes one minus itself.
- [`alpha2.effect.black-and-white`](effects/effects.md#alpha2effectblack-and-white) (also `black-and-white`): Black & White (Color): Turns the picture gray from a weighted sum of its red, green and blue in linear light, clamped to 0..1 and encoded back to sRGB; the default weights are the BT.709 luminance.
- [`alpha2.effect.sepia`](effects/effects.md#alpha2effectsepia) (also `sepia`): Sepia (Color): Tones the picture warm brown with the common sepia matrix on sRGB-encoded values; white becomes a pale cream.
- [`alpha2.effect.duotone`](effects/effects.md#alpha2effectduotone) (also `duotone`): Duotone (Color): Recolors the picture with two colors: each pixel's gray (BT.709 luminance, sRGB-encoded) picks a color on a straight blend from `shadows` at black to `highlights` at white.
- [`alpha2.effect.gradient-map`](effects/effects.md#alpha2effectgradient-map) (also `gradient-map`): Gradient Map (Color): Recolors the picture through a three-color gradient: each pixel's gray (BT.709 luminance, sRGB-encoded) picks a color blended from `shadows` at black through `midtones` at `midpoint` to `highlights` at white.
- [`alpha2.effect.posterize`](effects/effects.md#alpha2effectposterize) (also `posterize`): Posterize (Color): Reduces the colors to flat bands by rounding each sRGB-encoded channel to the nearest of `levels` values.
- [`alpha2.effect.threshold`](effects/effects.md#alpha2effectthreshold) (also `threshold`): Threshold (Color): Turns the picture pure black and white: pixels whose gray (BT.709 luminance, sRGB-encoded) is above `level` become white, the others black.
- [`alpha2.effect.levels`](effects/effects.md#alpha2effectlevels) (also `levels`): Levels (Color): Remaps tones on sRGB-encoded values, for all channels or one: the input range is stretched to 0..1, bent by a gamma and placed in the output range.
- [`alpha2.effect.hue-saturation`](effects/effects.md#alpha2effecthue-saturation) (also `hue-saturation`): Hue/Saturation (Color): Rotates hue and scales saturation in HSV on sRGB-encoded values, then mixes the result toward white or black.
- [`alpha2.effect.vibrance`](effects/effects.md#alpha2effectvibrance) (also `vibrance`): Vibrance (Color): Raises or lowers saturation mostly in muted colors, protecting colors that are already strong; works on sRGB-encoded values around their BT.709 luminance.
- [`alpha2.effect.channel-mixer`](effects/effects.md#alpha2effectchannel-mixer) (also `channel-mixer`): Channel Mixer (Color): Rebuilds each output channel as a weighted sum of the input red, green and blue plus a constant, on sRGB-encoded values.
- [`alpha2.effect.lift-gamma-gain`](effects/effects.md#alpha2effectlift-gamma-gain) (also `lift-gamma-gain`): Lift Gamma Gain (Color): Grades shadows, midtones and highlights with three color wheels on sRGB-encoded values: lift raises the blacks, gamma bends the midtones, gain scales toward the whites.
- [`alpha2.effect.color-isolate`](effects/effects.md#alpha2effectcolor-isolate) (also `color-isolate`): Color Isolate (Color): Turns every color gray except hues near `hue`, for a color-pop look; nearly gray pixels are never kept.
- [`alpha2.effect.solarize`](effects/effects.md#alpha2effectsolarize) (also `solarize`): Solarize (Color): Inverts every sRGB-encoded channel above `threshold` and leaves the rest, like a print exposed to light while developing.
- [`alpha2.effect.fill`](effects/effects.md#alpha2effectfill) (also `fill`): Fill (Color): Paints the picture one flat color while keeping its alpha, so shapes and soft edges stay and only their color changes.
- [`alpha2.effect.shadows-highlights`](effects/effects.md#alpha2effectshadows-highlights) (also `shadows-highlights`): Shadows/Highlights (Color): Brightens or darkens the dark and bright tones separately, like the Shadows and Highlights controls of photo editors.
- [`alpha2.effect.chroma-key`](effects/effects.md#alpha2effectchroma-key) (also `chroma-key`): Chroma Key (Keying): Makes pixels close to `key_color` transparent, for green and blue screens, comparing straight sRGB-encoded colors; edge pixels fade over `softness` and lose the screen's tint.
- [`alpha2.effect.luma-key`](effects/effects.md#alpha2effectluma-key) (also `luma-key`): Luma Key (Keying): Makes the dark or the bright parts of the picture transparent by their gray (BT.709 luminance, sRGB-encoded); colors are kept and only alpha falls.
- [`alpha2.effect.spill-suppress`](effects/effects.md#alpha2effectspill-suppress) (also `spill-suppress`): Spill Suppress (Keying): Removes the green or blue cast a screen leaves on a keyed subject: the screen's channel is held at most at the average of the other two, on sRGB-encoded values.
- [`alpha2.effect.alpha-adjust`](effects/effects.md#alpha2effectalpha-adjust) (also `alpha-adjust`): Alpha Adjust (Keying): Applies levels to alpha alone: the alpha between `black` and `white` is stretched to fully transparent through fully opaque, curved by a gamma and optionally inverted.
- [`alpha2.effect.matte-choker`](effects/effects.md#alpha2effectmatte-choker) (also `matte-choker`): Matte Choker (Keying): Shrinks or spreads the edges of the picture's alpha by sampling a ring around each pixel; a spread edge takes the color of the pixels it grows from.
- [`alpha2.effect.set-matte`](effects/effects.md#alpha2effectset-matte) (also `set-matte`): Set Matte (Keying): Keeps the picture only where its matte input covers it, by the matte's alpha or luminance, like a track matte; color and alpha are scaled together.
- [`alpha2.effect.gaussian-blur`](effects/effects.md#alpha2effectgaussian-blur) (also `gaussian-blur`): Gaussian Blur (Blur & Sharpen): Blurs the picture with a Gaussian of the same width in every direction.
- [`alpha2.effect.sharpen`](effects/effects.md#alpha2effectsharpen) (also `sharpen`): Sharpen (Blur & Sharpen): Sharpens fine detail by pushing each pixel's straight sRGB-encoded color away from the average of its four neighbours one project pixel away.
- [`alpha2.effect.directional-blur`](effects/effects.md#alpha2effectdirectional-blur) (also `directional-blur`): Directional Blur (Blur & Sharpen): Blurs the picture along one straight line only, like motion blur, with a Gaussian spread in both directions along the line.
- [`alpha2.effect.radial-blur`](effects/effects.md#alpha2effectradial-blur) (also `radial-blur`): Radial Blur (Blur & Sharpen): Blurs the picture outward from a centre (`zoom`) or around it (`spin`); the blur grows with distance from the centre and pixels at the centre stay sharp.
- [`alpha2.effect.unsharp-mask`](effects/effects.md#alpha2effectunsharp-mask) (also `unsharp-mask`): Unsharp Mask (Blur & Sharpen): Sharpens the picture by pushing each pixel's straight sRGB-encoded color away from a Gaussian-blurred copy of the picture.
- [`alpha2.effect.tilt-shift`](effects/effects.md#alpha2effecttilt-shift) (also `tilt-shift`): Tilt Shift (Blur & Sharpen): Gives a miniature look: a straight band stays sharp and the picture blurs more and more with distance from it on both sides.
- [`alpha2.effect.lens-blur`](effects/effects.md#alpha2effectlens-blur) (also `lens-blur`): Lens Blur (Blur & Sharpen): Blurs the picture over a round disc, like an out-of-focus camera lens, and can let bright spots bloom into bokeh discs.
- [`alpha2.effect.surface-blur`](effects/effects.md#alpha2effectsurface-blur) (also `surface-blur`): Surface Blur (Blur & Sharpen): Smooths flat areas such as skin or sky while keeping edges sharp: each pixel is averaged only with nearby pixels of similar color and alpha.
- [`alpha2.effect.vignette`](effects/effects.md#alpha2effectvignette) (also `vignette`): Vignette (Stylize): Darkens the picture toward its edges and corners by scaling its sRGB-encoded color down, or fades it toward `color`.
- [`alpha2.effect.glow`](effects/effects.md#alpha2effectglow) (also `glow`): Glow (Stylize): Adds a soft glow around the bright parts: what each sRGB-encoded channel has above `threshold` is blurred, tinted by `color` and added back.
- [`alpha2.effect.film-grain`](effects/effects.md#alpha2effectfilm-grain) (also `film-grain`): Film Grain (Stylize): Adds random grain over the picture, monochrome unless `colored` is set, with a new pattern at every point in time.
- [`alpha2.effect.rgb-split`](effects/effects.md#alpha2effectrgb-split) (also `rgb-split`): RGB Split (Stylize): Separates the red and blue channels into offset copies, like chromatic aberration; green stays in place.
- [`alpha2.effect.glitch`](effects/effects.md#alpha2effectglitch) (also `glitch`): Glitch (Stylize): Makes random horizontal rows of the picture jump sideways with their red and blue channels split apart, changing pattern over time like a damaged digital signal.
- [`alpha2.effect.crt`](effects/effects.md#alpha2effectcrt) (also `crt`): CRT (Stylize): Makes the picture look like an old tube screen: curved glass, scanlines, an aperture mask and darkened corners.
- [`alpha2.effect.vhs`](effects/effects.md#alpha2effectvhs) (also `vhs`): VHS (Stylize): Makes the picture look like worn video tape: wobbling rows, a rolling tracking band that tears rows, color bleeding to the right and flickering grain, all moving over time.
- [`alpha2.effect.halftone`](effects/effects.md#alpha2effecthalftone) (also `halftone`): Halftone (Stylize): Redraws the picture as a printed grid of round dots, each sized by the color at its cell's centre; `mono` mode prints `ink` on `paper`.
- [`alpha2.effect.emboss`](effects/effects.md#alpha2effectemboss) (also `emboss`): Emboss (Stylize): Turns the picture into a gray relief by comparing the brightness on either side of each pixel along one direction; the edges of transparent areas stand out too.
- [`alpha2.effect.edge-detect`](effects/effects.md#alpha2effectedge-detect) (also `edge-detect`): Edge Detect (Stylize): Draws the picture's edges as bright lines on black, using a Sobel filter that also finds the edges of transparent areas.
- [`alpha2.effect.drop-shadow`](effects/effects.md#alpha2effectdrop-shadow) (also `drop-shadow`): Drop Shadow (Stylize): Draws a blurred, offset copy of the picture's alpha in a solid color under the picture.
- [`alpha2.effect.outline`](effects/effects.md#alpha2effectoutline) (also `outline`): Outline (Stylize): Draws a solid stroke around the outside of the picture's visible shapes, under the picture, so it shows only where the picture is transparent.
- [`alpha2.effect.light-leak`](effects/effects.md#alpha2effectlight-leak) (also `light-leak`): Light Leak (Stylize): Screens two soft blobs of colored light over the picture that drift slowly over time, like light leaking into a film camera.
- [`alpha2.effect.letterbox`](effects/effects.md#alpha2effectletterbox) (also `letterbox`): Letterbox (Stylize): Covers the picture outside a centred window of a given aspect ratio with solid bars, transparent areas included.
- [`alpha2.effect.oil-paint`](effects/effects.md#alpha2effectoil-paint) (also `oil-paint`): Oil Paint (Stylize): Repaints the picture in flat, painterly patches while keeping edges sharp, using a Kuwahara filter.
- [`alpha2.effect.glint`](effects/effects.md#alpha2effectglint) (also `glint`): Glint (Stylize): Adds star-shaped streaks of light across the bright parts, like a star filter on a lens: what each sRGB-encoded channel has above `threshold` is blurred along each arm's line, tinted by `color` and added back.
- [`alpha2.effect.lens-flare`](effects/effects.md#alpha2effectlens-flare) (also `lens-flare`): Lens Flare (Stylize): A camera lens flare: a bright core and halo, a faint ring, a horizontal streak and up to eight ghosts along the line from the source through the frame's centre, screened over the picture.
- [`alpha2.effect.light-sweep`](effects/effects.md#alpha2effectlight-sweep) (also `light-sweep`): Light Sweep (Stylize): A band of light through `center` at `angle`, added to the picture inside its alpha and brighter on the alpha's inner edges, like a glint passing over a logo.
- [`alpha2.effect.pixelate`](effects/effects.md#alpha2effectpixelate) (also `pixelate`): Pixelate (Distort): Breaks the picture into flat blocks, each filled with the color at its centre, as squares or hexagons.
- [`alpha2.effect.crop`](effects/effects.md#alpha2effectcrop) (also `crop`): Crop (Distort): Cuts the picture's sides away to transparent, with a soft edge along each cut; the picture does not move or scale.
- [`alpha2.effect.mirror`](effects/effects.md#alpha2effectmirror) (also `mirror`): Mirror (Distort): Reflects one half of the picture onto the other, making it symmetric about its vertical or horizontal centre line.
- [`alpha2.effect.swirl`](effects/effects.md#alpha2effectswirl) (also `swirl`): Swirl (Distort): Twists the picture around a centre: most at the centre, easing smoothly to nothing at `radius`.
- [`alpha2.effect.bulge`](effects/effects.md#alpha2effectbulge) (also `bulge`): Bulge (Distort): Magnifies or pinches the picture inside a circle around a centre, returning smoothly to normal at `radius`.
- [`alpha2.effect.wave-warp`](effects/effects.md#alpha2effectwave-warp) (also `wave-warp`): Wave Warp (Distort): Bends the picture with a wave travelling in one direction, shifting pixels across it; the wave is a sine unless `wave` names another shape.
- [`alpha2.effect.ripple`](effects/effects.md#alpha2effectripple) (also `ripple`): Ripple (Distort): Sends circular ripples out of a centre, pushing pixels toward and away from it, fading with distance.
- [`alpha2.effect.lens-distortion`](effects/effects.md#alpha2effectlens-distortion) (also `lens-distortion`): Lens Distortion (Distort): Bends the picture about its centre like a camera lens (the Brown-Conrady radial model), as barrel or pincushion distortion, then zooms it.
- [`alpha2.effect.polar-coordinates`](effects/effects.md#alpha2effectpolar-coordinates) (also `polar-coordinates`): Polar Coordinates (Distort): Wraps the picture around its centre into a disc, or unwraps a disc into a rectangle, by swapping rectangular and polar coordinates.
- [`alpha2.effect.offset`](effects/effects.md#alpha2effectoffset) (also `offset`): Offset (Distort): Shifts the picture across the frame; what moves out on one side comes back per `edge`, by default wrapping in from the opposite side.
- [`alpha2.effect.corner-pin`](effects/effects.md#alpha2effectcorner-pin) (also `corner-pin`): Corner Pin (Distort): Warps the picture in perspective so its four corners land on four chosen points; everything outside the resulting shape is transparent.
- [`alpha2.effect.shake`](effects/effects.md#alpha2effectshake) (also `shake`): Shake (Distort): Moves, turns and zooms the whole picture by smooth random noise, like a handheld camera; every pixel moves alike.
- [`alpha2.effect.turbulent-displace`](effects/effects.md#alpha2effectturbulent-displace) (also `turbulent-displace`): Turbulent Displace (Distort): Warps the picture with fractal noise, moving each pixel by its own random offset, like heat haze.
- [`alpha2.effect.displacement-map`](effects/effects.md#alpha2effectdisplacement-map) (also `displacement-map`): Displacement Map (Distort): Moves each pixel by two channels of the `map` input, read at the same place in the frame; a value of 0.5 moves nothing.
- [`alpha2.effect.kaleidoscope`](effects/effects.md#alpha2effectkaleidoscope) (also `kaleidoscope`): Kaleidoscope (Distort): Repeats one wedge of the picture around a centre, every other copy mirrored, like a kaleidoscope; neighbouring copies meet without seams.
- [`alpha2.effect.tile`](effects/effects.md#alpha2effecttile) (also `tile`): Tile (Distort): Repeats the picture in a grid of scaled-down copies, one centred on the frame's centre.
- [`alpha2.effect.fracture`](effects/effects.md#alpha2effectfracture) (also `fracture`): Fracture (Distort): Breaks the picture into irregular shards (Voronoi cells), each moved, shaded and outlined on its own, like a shattered pane.

### [Transitions](effects/transitions.md)

The built-in transitions of the groups Classic, Wipes, Shapes, Zoom & Blur, with their parameters.

- [`alpha2.transition.fade`](effects/transitions.md#alpha2transitionfade) (also `fade`): Fade (Classic): Cross-fades from the outgoing picture to the incoming one, mixing their sRGB-encoded values and alpha linearly.
- [`alpha2.transition.directional`](effects/transitions.md#alpha2transitiondirectional) (also `directional`): Directional (Classic): Pushes the outgoing picture off the frame at constant speed while the incoming picture slides in right behind it from the opposite side.
- [`alpha2.transition.circle-open`](effects/transitions.md#alpha2transitioncircle-open) (also `circle-open`): Circle Open (Classic): Reveals the incoming picture through a circle that opens from the centre until it reaches the corners, or closes the outgoing picture onto the centre.
- [`alpha2.transition.angular`](effects/transitions.md#alpha2transitionangular) (also `angular`): Angular (Classic): Sweeps a clock-hand wipe counter-clockwise around the centre, revealing the incoming picture in the growing wedge behind the hand.
- [`alpha2.transition.pixelize`](effects/transitions.md#alpha2transitionpixelize) (also `pixelize`): Pixelize (Classic): Cross-fades from the outgoing picture to the incoming one while the image breaks into blocks that grow up to the midpoint and shrink back to full detail at the end.
- [`alpha2.transition.directional-wipe`](effects/transitions.md#alpha2transitiondirectional-wipe) (also `directional-wipe`): Directional Wipe (Classic): Wipes the incoming picture across the outgoing one behind a straight, soft edge that travels along `direction`; by default from the top-left corner toward the bottom-right.
- [`alpha2.transition.circle`](effects/transitions.md#alpha2transitioncircle) (also `circle`): Circle (Classic): Closes the outgoing picture into a circle shrinking onto `center`, with `back_color` around it, then opens the incoming picture from a circle growing out of the same point.
- [`alpha2.transition.cross-warp`](effects/transitions.md#alpha2transitioncross-warp) (also `cross-warp`): Cross Warp (Classic): Cross-fades while the outgoing picture zooms into its centre and the incoming one zooms out from its centre to full size; the change sweeps across from the right edge to the left, warping the pictures as it passes.
- [`alpha2.transition.dreamy`](effects/transitions.md#alpha2transitiondreamy) (also `dreamy`): Dreamy (Classic): Cross-fades while both pictures ripple up and down in a wave running across the frame: the outgoing picture's ripple grows as it fades out and the incoming picture's settles as it fades in.
- [`alpha2.transition.radial`](effects/transitions.md#alpha2transitionradial) (also `radial`): Radial (Classic): Sweeps the incoming picture in like a radar beam: an edge from the centre turns counter-clockwise from the left (9 o'clock), past the bottom, right and top, until it has covered the frame.
- [`alpha2.transition.bounce`](effects/transitions.md#alpha2transitionbounce) (also `bounce`): Bounce (Classic): Drops the outgoing picture out through the bottom of the frame, bouncing back up a few times, each time lower, to reveal the incoming picture above it.
- [`alpha2.transition.directional-scaled`](effects/transitions.md#alpha2transitiondirectional-scaled) (also `directional-scaled`): Directional Scaled (Classic): Pushes like `directional`, starting and stopping gently, while both pictures shrink to `scale` at the midpoint and grow back to full size; the space around shrunken pictures is transparent.
- [`alpha2.transition.slides`](effects/transitions.md#alpha2transitionslides) (also `slides`): Slides (Classic): Shrinks the outgoing picture into `origin`, an edge, corner or the centre, uncovering the incoming picture behind it; with `slide_in`, the incoming picture grows out of `origin` instead.
- [`alpha2.transition.fold`](effects/transitions.md#alpha2transitionfold) (also `fold`): Fold (Classic): Squeezes the outgoing picture toward the right edge while the incoming picture stretches in from the left edge, each scaled horizontally to fill its part of the frame.
- [`alpha2.transition.directional-easing`](effects/transitions.md#alpha2transitiondirectional-easing) (also `directional-easing`): Directional Easing (Classic): Pushes like `directional`, but starting fast and easing to a stop.
- [`alpha2.transition.hsv-fade`](effects/transitions.md#alpha2transitionhsv-fade) (also `hsv-fade`): HSV Fade (Classic): Cross-fades in HSV: brightness and alpha mix linearly, while hue and saturation blend across the color wheel, so hues turn the shorter way round and saturation dips between far-apart hues.
- [`alpha2.transition.left-right`](effects/transitions.md#alpha2transitionleft-right) (also `left-right`): Left Right (Classic): Slides the incoming picture in from the right edge over the outgoing picture, which shrinks toward the centre to about 70% and fades to `back_color`.
- [`alpha2.transition.top-bottom`](effects/transitions.md#alpha2transitiontop-bottom) (also `top-bottom`): Top Bottom (Classic): Slides the incoming picture up from the bottom edge over the outgoing picture, which shrinks toward the centre to about 70% and fades to `back_color`.
- [`alpha2.transition.multiply-blend`](effects/transitions.md#alpha2transitionmultiply-blend) (also `multiply-blend`): Multiply Blend (Classic): Fades the outgoing picture into a multiply blend of both pictures (dark where either is dark) at the midpoint, then from that blend into the incoming picture.
- [`alpha2.transition.rolls`](effects/transitions.md#alpha2transitionrolls) (also `rolls`): Rolls (Classic): Rolls the outgoing picture off the frame by turning it 90 degrees about one of its corners, uncovering the incoming picture behind it.
- [`alpha2.transition.split-slide-in-horizontal`](effects/transitions.md#alpha2transitionsplit-slide-in-horizontal) (also `split-slide-in-horizontal`): Split Slide In Horizontal (Classic): Slides the incoming picture in over the still outgoing picture in two halves: the top half enters from the left and the bottom half from the right.
- [`alpha2.transition.split-slide-in-vertical`](effects/transitions.md#alpha2transitionsplit-slide-in-vertical) (also `split-slide-in-vertical`): Split Slide In Vertical (Classic): Slides the incoming picture in over the still outgoing picture in two halves: the left half enters from the top and the right half from the bottom.
- [`alpha2.transition.split-slide-out-horizontal`](effects/transitions.md#alpha2transitionsplit-slide-out-horizontal) (also `split-slide-out-horizontal`): Split Slide Out Horizontal (Classic): Slides the outgoing picture away in two halves, uncovering the still incoming picture: the top half leaves to the left and the bottom half to the right.
- [`alpha2.transition.split-slide-out-vertical`](effects/transitions.md#alpha2transitionsplit-slide-out-vertical) (also `split-slide-out-vertical`): Split Slide Out Vertical (Classic): Slides the outgoing picture away in two halves, uncovering the still incoming picture: the left half leaves through the top and the right half through the bottom.
- [`alpha2.transition.split-slide-in-out-horizontal`](effects/transitions.md#alpha2transitionsplit-slide-in-out-horizontal) (also `split-slide-in-out-horizontal`): Split Slide In Out Horizontal (Classic): Pushes in two halves: in the top half both pictures move left, the incoming one entering from the right; in the bottom half both move right, the incoming one entering from the left.
- [`alpha2.transition.split-slide-in-out-vertical`](effects/transitions.md#alpha2transitionsplit-slide-in-out-vertical) (also `split-slide-in-out-vertical`): Split Slide In Out Vertical (Classic): Pushes in two halves: in the left half both pictures move up, the incoming one entering from the bottom; in the right half both move down, the incoming one entering from the top.
- [`alpha2.transition.rotate`](effects/transitions.md#alpha2transitionrotate) (also `rotate`): Rotate (Classic): Spins both pictures one full turn clockwise about the centre while cross-fading from the outgoing to the incoming one; the corners show wrapped copies of the pictures.
- [`alpha2.transition.x-axis-translation`](effects/transitions.md#alpha2transitionx-axis-translation) (also `x-axis-translation`): X Axis Translation (Classic): Slides the outgoing picture off to the right; the area it uncovers on the left cross-fades from the outgoing picture to the incoming one.
- [`alpha2.transition.cover`](effects/transitions.md#alpha2transitioncover) (also `cover`): Cover (Classic): Slides the incoming picture in over the outgoing picture, which stays still, until it sits in place.
- [`alpha2.transition.uncover`](effects/transitions.md#alpha2transitionuncover) (also `uncover`): Uncover (Classic): Slides the outgoing picture off the frame, revealing the incoming picture, which stays still behind it.
- [`alpha2.transition.wipe-up`](effects/transitions.md#alpha2transitionwipe-up) (also `wipe-up`): Wipe Up (Wipes): Wipes a hard horizontal edge from the bottom of the frame to the top, uncovering the incoming picture below it.
- [`alpha2.transition.wipe-down`](effects/transitions.md#alpha2transitionwipe-down) (also `wipe-down`): Wipe Down (Wipes): Wipes a hard horizontal edge from the top of the frame to the bottom, uncovering the incoming picture above it.
- [`alpha2.transition.wipe-left`](effects/transitions.md#alpha2transitionwipe-left) (also `wipe-left`): Wipe Left (Wipes): Wipes a hard vertical edge from the right side of the frame to the left, uncovering the incoming picture to its right.
- [`alpha2.transition.wipe-right`](effects/transitions.md#alpha2transitionwipe-right) (also `wipe-right`): Wipe Right (Wipes): Wipes a hard vertical edge from the left side of the frame to the right, uncovering the incoming picture to its left.
- [`alpha2.transition.window-blinds`](effects/transitions.md#alpha2transitionwindow-blinds) (also `window-blinds`): Window Blinds (Wipes): Crossfades through horizontal blinds: alternate horizontal bands run ahead of the rest, briefly overshooting the incoming picture's colors, and grow more numerous and thinner as the transition runs until they even out over the last fifth.
- [`alpha2.transition.window-slice`](effects/transitions.md#alpha2transitionwindow-slice) (also `window-slice`): Window Slice (Wipes): Opens the frame like vertical blinds from left to right: as a soft front sweeps right, each slice reveals the incoming picture from its right side toward its left.
- [`alpha2.transition.wind`](effects/transitions.md#alpha2transitionwind) (also `wind`): Wind (Wipes): Blows the incoming picture in from the left edge toward the right as a ragged front of horizontal streaks, each pixel row offset at random.
- [`alpha2.transition.pinwheel`](effects/transitions.md#alpha2transitionpinwheel) (also `pinwheel`): Pinwheel (Wipes): Reveals the incoming picture in eight pinwheel blades around the centre of the frame that widen while the pinwheel turns; the blades meet and fill the frame at about 79% of the way through.
- [`alpha2.transition.heart`](effects/transitions.md#alpha2transitionheart) (also `heart`): Heart (Wipes): Grows the incoming picture inside an upright heart shape from a point just below the centre of the frame until it covers the whole frame.
- [`alpha2.transition.horizontal-open`](effects/transitions.md#alpha2transitionhorizontal-open) (also `horizontal-open`): Horizontal Open (Wipes): Opens a horizontal slit across the middle of the frame that widens up and down with soft edges, showing the incoming picture inside it.
- [`alpha2.transition.horizontal-close`](effects/transitions.md#alpha2transitionhorizontal-close) (also `horizontal-close`): Horizontal Close (Wipes): Closes in from the top and bottom edges toward the horizontal centre line with soft edges, the incoming picture covering the outgoing one from both sides.
- [`alpha2.transition.vertical-open`](effects/transitions.md#alpha2transitionvertical-open) (also `vertical-open`): Vertical Open (Wipes): Opens a vertical slit down the middle of the frame that widens left and right with soft edges, showing the incoming picture inside it.
- [`alpha2.transition.vertical-close`](effects/transitions.md#alpha2transitionvertical-close) (also `vertical-close`): Vertical Close (Wipes): Closes in from the left and right edges toward the vertical centre line with soft edges, the incoming picture covering the outgoing one from both sides.
- [`alpha2.transition.screen-melt`](effects/transitions.md#alpha2transitionscreen-melt) (also `screen-melt`): Screen Melt (Wipes): Melts the outgoing picture down the screen in vertical columns that slide down at different speeds, uncovering the still incoming picture from the top; every column has left the frame by the end.
- [`alpha2.transition.squares-wire`](effects/transitions.md#alpha2transitionsquares-wire) (also `squares-wire`): Squares Wire (Wipes): Reveals the incoming picture through a grid of squares, one centred in each cell, that grow until they fill their cells as a front sweeps across the frame.
- [`alpha2.transition.static-wipe`](effects/transitions.md#alpha2transitionstatic-wipe) (also `static-wipe`): Static Wipe (Wipes): Wipes a horizontal edge across the frame with a band of opaque gray TV static around it that is widest at the midpoint.
- [`alpha2.transition.zoom-left-wipe`](effects/transitions.md#alpha2transitionzoom-left-wipe) (also `zoom-left-wipe`): Zoom Left Wipe (Wipes): Zooms the outgoing picture in to 2x on its centre and back out during the first half, then wipes a hard vertical edge from the right side of the frame to the left, uncovering the incoming picture.
- [`alpha2.transition.zoom-right-wipe`](effects/transitions.md#alpha2transitionzoom-right-wipe) (also `zoom-right-wipe`): Zoom Right Wipe (Wipes): Zooms the outgoing picture in to 2x on its centre and back out during the first half, then wipes a hard vertical edge from the left side of the frame to the right, uncovering the incoming picture.
- [`alpha2.transition.gradient-wipe`](effects/transitions.md#alpha2transitiongradient-wipe) (also `gradient-wipe`): Gradient Wipe (Wipes): Switches each pixel from the outgoing to the incoming picture when progress passes its value in a gradient, so the edge takes the chosen shape; shapes keep their proportions on any frame, and both pictures stay still.
- [`alpha2.transition.box`](effects/transitions.md#alpha2transitionbox) (also `box`): Box (Shapes): Shrinks the outgoing picture inside a box closing onto `location`, uncovering the incoming picture around it, or with `rect_in` off reveals the incoming picture in a box growing out of `location`.
- [`alpha2.transition.chessboard`](effects/transitions.md#alpha2transitionchessboard) (also `chessboard`): Chessboard (Shapes): Switches to the incoming picture square by square on a checkerboard: in the first half every other square wipes over from left to right, starting with the bottom-left square, and in the second half the remaining squares do.
- [`alpha2.transition.bow-tie`](effects/transitions.md#alpha2transitionbow-tie) (also `bow-tie`): Bow Tie (Shapes): Closes the incoming picture in from the top and bottom edges as two triangles pointing at each other until their tips meet on the horizontal centre line, then shrinks the two remaining wedges of the outgoing picture into the left and right edges.
- [`alpha2.transition.bow-tie-horizontal`](effects/transitions.md#alpha2transitionbow-tie-horizontal) (also `bow-tie-horizontal`): Bow Tie Horizontal (Shapes): Reveals the incoming picture through two triangles that grow from the middles of the left and right edges, pointing inward, until they meet in the centre and cover the frame.
- [`alpha2.transition.bow-tie-vertical`](effects/transitions.md#alpha2transitionbow-tie-vertical) (also `bow-tie-vertical`): Bow Tie Vertical (Shapes): Reveals the incoming picture through two triangles that grow from the middles of the top and bottom edges, pointing inward, until they meet in the centre and cover the frame.
- [`alpha2.transition.fragment`](effects/transitions.md#alpha2transitionfragment) (also `fragment`): Fragment (Shapes): Breaks the outgoing picture into ten shards of a fixed irregular pattern that fly off up and to the right at different speeds, revealing the incoming picture behind them.
- [`alpha2.transition.polar-function`](effects/transitions.md#alpha2transitionpolar-function) (also `polar-function`): Polar Function (Shapes): Reveals the incoming picture through a flower-shaped iris growing from the centre: a circle with `segments` gentle lobes.
- [`alpha2.transition.rectangle`](effects/transitions.md#alpha2transitionrectangle) (also `rectangle`): Rectangle (Shapes): Grows a box of `bg_color` from the centre over the outgoing picture until it fills the frame, then shrinks it back onto the centre to uncover the incoming picture.
- [`alpha2.transition.rectangle-crop`](effects/transitions.md#alpha2transitionrectangle-crop) (also `rectangle-crop`): Rectangle Crop (Shapes): Crops the outgoing picture with a window shrinking onto the centre, with `bg_color` outside it, then uncovers the incoming picture through a window growing from the centre.
- [`alpha2.transition.star-wipe`](effects/transitions.md#alpha2transitionstar-wipe) (also `star-wipe`): Star Wipe (Shapes): Reveals the incoming picture through a five-pointed star growing from `star_center`, edged with a band of `border_color`.
- [`alpha2.transition.shape-wipe`](effects/transitions.md#alpha2transitionshape-wipe) (also `shape-wipe`): Shape Wipe (Shapes): Opens an iris in the chosen `shape` from `center`, showing the incoming picture inside it, until it covers the frame; with `closing`, the outgoing picture shrinks inside the shape onto `center` instead.
- [`alpha2.transition.defocus-blur`](effects/transitions.md#alpha2transitiondefocus-blur) (also `defocus-blur`): Defocus Blur (Zoom & Blur): Crossfades from the outgoing to the incoming picture while blurring both with a round, lens-like blur that grows to its largest at the midpoint and sharpens again by the end.
- [`alpha2.transition.dreamy-zoom`](effects/transitions.md#alpha2transitiondreamy-zoom) (also `dreamy-zoom`): Dreamy Zoom (Zoom & Blur): Turns and zooms the outgoing picture into the centre of the frame while it brightens to a white flash at the midpoint, then turns and zooms the incoming picture back out of the flash to rest.
- [`alpha2.transition.revolve`](effects/transitions.md#alpha2transitionrevolve) (also `revolve`): Revolve (Zoom & Blur): Spins and zooms the frame around `center` with a swirl, barrel distortion, motion blur and a darkened border, switching from the outgoing to the incoming picture mid-motion.
- [`alpha2.transition.linear-blur`](effects/transitions.md#alpha2transitionlinear-blur) (also `linear-blur`): Linear Blur (Zoom & Blur): Crossfades from the outgoing to the incoming picture while blurring both with a square box blur, equal in every direction, that is strongest at the midpoint.
- [`alpha2.transition.mosaic-tiles`](effects/transitions.md#alpha2transitionmosaic-tiles) (also `mosaic-tiles`): Mosaic Tiles (Zoom & Blur): Zooms out from the upright outgoing picture onto a wall of tiles, each a copy of the outgoing or incoming picture chosen at random and turned by a random quarter turn, pans across it (three tiles wide at the midpoint) and zooms in on the end tile, which shows the incoming picture upright.
- [`alpha2.transition.rotate-scale-fade`](effects/transitions.md#alpha2transitionrotate-scale-fade) (also `rotate-scale-fade`): Rotate Scale Fade (Zoom & Blur): Spins the picture around `center` while zooming in to `scale` at the midpoint and back out, crossfading from the outgoing to the incoming picture over the whole transition.
- [`alpha2.transition.rotate-scale-vanish`](effects/transitions.md#alpha2transitionrotate-scale-vanish) (also `rotate-scale-vanish`): Rotate Scale Vanish (Zoom & Blur): Shrinks the outgoing picture to nothing at the centre of the frame while it turns one full turn counter-clockwise, and fades the incoming picture in over the whole transition.
- [`alpha2.transition.scale-in`](effects/transitions.md#alpha2transitionscale-in) (also `scale-in`): Scale In (Zoom & Blur): Crossfades to the incoming picture while it zooms out from a close-up of its centre to its normal size; the outgoing picture stays still.
- [`alpha2.transition.simple-zoom-out`](effects/transitions.md#alpha2transitionsimple-zoom-out) (also `simple-zoom-out`): Simple Zoom Out (Zoom & Blur): Zooms the incoming picture out from its centre point to its normal size over the end of the transition, over the still outgoing picture.
- [`alpha2.transition.zoom-in-circles`](effects/transitions.md#alpha2transitionzoom-in-circles) (also `zoom-in-circles`): Zoom In Circles (Zoom & Blur): Splits the outgoing picture into a centre disc and concentric rings around the centre of the frame, each ring zoomed in a little more than the one inside it; over the last fifth the rings rush outward and the disc, crossfaded to the incoming picture, fills the frame.
- [`alpha2.transition.zoom-in-out`](effects/transitions.md#alpha2transitionzoom-in-out) (also `zoom-in-out`): Zoom In Out (Zoom & Blur): Zooms deep into the centre of the outgoing picture, crossfades around the midpoint to the incoming picture zoomed in just as far, and zooms back out to it.
- [`alpha2.transition.zoom-blur`](effects/transitions.md#alpha2transitionzoom-blur) (also `zoom-blur`): Zoom Blur (Zoom & Blur): Blurs both pictures in streaks toward `center`, most at the midpoint, and switches from the outgoing to the incoming picture with a soft crossfade around the middle of the transition.
- [`alpha2.transition.whip-pan`](effects/transitions.md#alpha2transitionwhip-pan) (also `whip-pan`): Whip Pan (Zoom & Blur): Pushes the outgoing picture off the frame with the incoming one following right behind it, both blurred along the motion, most at the midpoint, like a fast camera pan.

### [Stylized transitions](effects/transitions-stylized.md)

The built-in transitions of the groups Stylized, 3D, Glitch, with their parameters.

- [`alpha2.transition.color-phase`](effects/transitions-stylized.md#alpha2transitioncolor-phase) (also `color-phase`): Color Phase (Stylized): Cross-fades red, green, blue and alpha each on its own schedule, so the frame passes through color-shifted mixes of the outgoing and incoming pictures.
- [`alpha2.transition.fade-color`](effects/transitions-stylized.md#alpha2transitionfade-color) (also `fade-color`): Fade Color (Stylized): Fades the outgoing picture to a solid color, then fades from the color to the incoming picture.
- [`alpha2.transition.fade-grayscale`](effects/transitions-stylized.md#alpha2transitionfade-grayscale) (also `fade-grayscale`): Fade Grayscale (Stylized): Drains the color from the outgoing picture, cross-fades in grayscale to the incoming picture and brings its color back.
- [`alpha2.transition.morph`](effects/transitions-stylized.md#alpha2transitionmorph) (also `morph`): Morph (Stylized): Cross-fades while pushing each pixel along an offset taken from the colors of both pictures at that point, so the outgoing picture flows apart and the incoming one flows into place along its own color structure.
- [`alpha2.transition.ripple`](effects/transitions-stylized.md#alpha2transitionripple) (also `ripple`): Ripple (Stylized): Ripples the outgoing picture in rings around the frame centre, growing with progress, while the incoming picture fades in from progress 0.2.
- [`alpha2.transition.squeeze`](effects/transitions-stylized.md#alpha2transitionsqueeze) (also `squeeze`): Squeeze (Stylized): Squeezes the outgoing picture vertically into the horizontal centre line, with red and blue fringes, revealing the still incoming picture above and below it.
- [`alpha2.transition.simple-zoom`](effects/transitions-stylized.md#alpha2transitionsimple-zoom) (also `simple-zoom`): Simple Zoom (Stylized): Zooms the outgoing picture into the frame centre until it is lost, while cross-fading to the still incoming picture.
- [`alpha2.transition.circle-crop`](effects/transitions-stylized.md#alpha2transitioncircle-crop) (also `circle-crop`): Circle Crop (Stylized): Shrinks a circle of the outgoing picture to nothing at the frame centre over `back_color`, then grows a circle of the incoming picture from the centre until it fills the frame.
- [`alpha2.transition.colour-distance`](effects/transitions-stylized.md#alpha2transitioncolour-distance) (also `colour-distance`): Colour Distance (Stylized): Switches each pixel to the incoming picture once progress passes the color difference between the two pictures there, so similar areas change first, while an overall fade finishes the change.
- [`alpha2.transition.polka-dots-curtain`](effects/transitions-stylized.md#alpha2transitionpolka-dots-curtain) (also `polka-dots-curtain`): Polka Dots Curtain (Stylized): Reveals the incoming picture through a grid of growing dots over the outgoing picture; dots near `center` grow first and fastest.
- [`alpha2.transition.directional-warp`](effects/transitions-stylized.md#alpha2transitiondirectional-warp) (also `directional-warp`): Directional Warp (Stylized): Wipes the incoming picture over the outgoing one with a straight soft edge; both pictures are pulled toward the frame centre inside the edge band.
- [`alpha2.transition.block-dissolve`](effects/transitions-stylized.md#alpha2transitionblock-dissolve) (also `block-dissolve`): Block Dissolve (Stylized): Switches the frame from the outgoing to the incoming picture block by block, each block at its own random moment.
- [`alpha2.transition.random-squares`](effects/transitions-stylized.md#alpha2transitionrandom-squares) (also `random-squares`): Random Squares (Stylized): Switches the frame from the outgoing to the incoming picture cell by cell, each cell at its own random moment.
- [`alpha2.transition.burn-noise`](effects/transitions-stylized.md#alpha2transitionburn-noise) (also `burn-noise`): Burn Noise (Stylized): Burns the outgoing picture away in cloudy patches of fixed fractal noise, revealing the incoming picture, with a glowing edge along the burn front.
- [`alpha2.transition.perlin`](effects/transitions-stylized.md#alpha2transitionperlin) (also `perlin`): Perlin (Stylized): Dissolves the outgoing picture into the incoming one in smooth random patches of value noise.
- [`alpha2.transition.film-burn`](effects/transitions-stylized.md#alpha2transitionfilm-burn) (also `film-burn`): Film Burn (Stylized): Cuts through a film burn: warm, flickering light flares wander over the frame and peak at the midpoint while the pictures blur and zoom slightly, and the switch to the incoming picture happens quickly around the midpoint.
- [`alpha2.transition.overexposure`](effects/transitions-stylized.md#alpha2transitionoverexposure) (also `overexposure`): Overexposure (Stylized): Cross-fades through a bright flash: both pictures are brightened by an amount that peaks at the midpoint and clips to white.
- [`alpha2.transition.advanced-mosaic`](effects/transitions-stylized.md#alpha2transitionadvanced-mosaic) (also `advanced-mosaic`): Advanced Mosaic (Stylized): Pixelates the pictures into blocks, centred on the frame centre, that grow to `pixel_size` at the midpoint and shrink back, while cross-fading from the outgoing to the incoming picture.
- [`alpha2.transition.burn`](effects/transitions-stylized.md#alpha2transitionburn) (also `burn`): Burn (Stylized): Cross-fades while adding a colored light that builds up on the outgoing picture and fades off the incoming one, brightest at the midpoint.
- [`alpha2.transition.crosshatch`](effects/transitions-stylized.md#alpha2transitioncrosshatch) (also `crosshatch`): Crosshatch (Stylized): Reveals the incoming picture in random one-pixel horizontal and vertical lines that spread outward from `center`.
- [`alpha2.transition.butterfly-wave-scrawler`](effects/transitions-stylized.md#alpha2transitionbutterfly-wave-scrawler) (also `butterfly-wave-scrawler`): Butterfly Wave Scrawler (Stylized): Cross-fades while shifting both pictures diagonally (up-right or down-left) by vertical wave bands that vary across the frame: the outgoing picture scrawls apart with color fringes and the incoming one settles into place.
- [`alpha2.transition.crazy-parametric-fun`](effects/transitions-stylized.md#alpha2transitioncrazy-parametric-fun) (also `crazy-parametric-fun`): Crazy Parametric Fun (Stylized): Distorts the outgoing picture with a wild ripple out from the frame centre whose horizontal and vertical frequencies follow a hypocycloid curve, while the incoming picture fades in from progress 0.2.
- [`alpha2.transition.edge`](effects/transitions-stylized.md#alpha2transitionedge) (also `edge`): Edge (Stylized): Turns the outgoing picture into glowing outlines over black in the first half, then grows the incoming picture out of its own outlines in the second half.
- [`alpha2.transition.fly-eye`](effects/transitions-stylized.md#alpha2transitionfly-eye) (also `fly-eye`): Fly Eye (Stylized): Cross-fades through a grid of lens-like cells, like an insect's compound eye: the outgoing picture breaks up into the cells with color fringes while the incoming one settles out of them.
- [`alpha2.transition.hexagonalize`](effects/transitions-stylized.md#alpha2transitionhexagonalize) (also `hexagonalize`): Hexagonalize (Stylized): Breaks the pictures into flat-colored regular hexagons that grow to their largest at the midpoint and shrink back, while cross-fading from the outgoing to the incoming picture.
- [`alpha2.transition.kaleidoscope`](effects/transitions-stylized.md#alpha2transitionkaleidoscope) (also `kaleidoscope`): Kaleidoscope (Stylized): Folds the pictures into a turning kaleidoscope pattern that is strongest at the midpoint, while cross-fading from the outgoing to the incoming picture.
- [`alpha2.transition.luma-burn`](effects/transitions-stylized.md#alpha2transitionluma-burn) (also `luma-burn`): Luma Burn (Stylized): Burns the outgoing picture away from its darkest to its brightest parts: each pixel switches to the incoming picture at a progress set by its brightness (black at the midpoint, white at the end), glowing through the burn colors just before.
- [`alpha2.transition.luminance-melt`](effects/transitions-stylized.md#alpha2transitionluminance-melt) (also `luminance-melt`): Luminance Melt (Stylized): Melts the outgoing picture away in ragged vertical streaks spreading from a right-hand corner: pixels on the chosen side of a luminance threshold switch to the incoming picture as the melt reaches them, the rest fade over late.
- [`alpha2.transition.power-kaleido`](effects/transitions-stylized.md#alpha2transitionpower-kaleido) (also `power-kaleido`): Power Kaleido (Stylized): Turns the pictures into a rotating three-mirror kaleidoscope that is strongest at the midpoint, while cross-fading from the outgoing to the incoming picture with an eased curve.
- [`alpha2.transition.random-noise`](effects/transitions-stylized.md#alpha2transitionrandom-noise) (also `random-noise`): Random Noise (Stylized): Switches each pixel from the outgoing to the incoming picture at its own random moment, like a dissolve through static.
- [`alpha2.transition.swirl`](effects/transitions-stylized.md#alpha2transitionswirl) (also `swirl`): Swirl (Stylized): Twists the pictures clockwise around the frame centre, most strongly near the centre (up to four turns at the midpoint), then unwinds them, while cross-fading from the outgoing to the incoming picture.
- [`alpha2.transition.undulating-burn-out`](effects/transitions-stylized.md#alpha2transitionundulating-burn-out) (also `undulating-burn-out`): Undulating Burn Out (Stylized): Burns a hole with a wavy rim outward from `center`: the incoming picture shows inside, edged by a thin contrasting fringe and a band of `color`, with the outgoing picture outside.
- [`alpha2.transition.water-drop`](effects/transitions-stylized.md#alpha2transitionwater-drop) (also `water-drop`): Water Drop (Stylized): Drops water on the outgoing picture: a circle growing from the frame centre ripples the outgoing picture inside it, while the whole frame cross-fades to the incoming picture.
- [`alpha2.transition.cube`](effects/transitions-stylized.md#alpha2transitioncube) (also `cube`): Cube (3D): Turns the pictures as two faces of a cube: the outgoing face swings away to the right while the incoming one comes round from the left, the cube pulling back mid-way over a floor that reflects it.
- [`alpha2.transition.doorway`](effects/transitions-stylized.md#alpha2transitiondoorway) (also `doorway`): Doorway (3D): Opens the outgoing picture like a pair of doors: its left half swings out to the left and its right half to the right, while the incoming picture comes forward from the distance through the opening, above a reflecting floor.
- [`alpha2.transition.swap`](effects/transitions-stylized.md#alpha2transitionswap) (also `swap`): Swap (3D): Swaps the pictures like two cards: the outgoing card recedes against the left edge with its right side turned away, while the incoming card comes forward against the right edge.
- [`alpha2.transition.grid-flip`](effects/transitions-stylized.md#alpha2transitiongrid-flip) (also `grid-flip`): Grid Flip (3D): Splits the outgoing picture into a grid of tiles that each turn over about their vertical centre line, at random moments, to show the incoming picture.
- [`alpha2.transition.tiles-wave`](effects/transitions-stylized.md#alpha2transitiontiles-wave) (also `tiles-wave`): Tiles Wave (3D): Turns the picture over one tile at a time, column by column from the left and from the bottom to the top within each column; each tile changes from the outgoing to the incoming picture as it turns.
- [`alpha2.transition.book-flip`](effects/transitions-stylized.md#alpha2transitionbook-flip) (also `book-flip`): Book Flip (3D): Turns the right half of the outgoing picture over like a book page, hinged on the vertical centre line: it folds over to the left, uncovering the right half of the incoming picture, and lands as the incoming picture's left half.
- [`alpha2.transition.simple-flip`](effects/transitions-stylized.md#alpha2transitionsimple-flip) (also `simple-flip`): Simple Flip (3D): Turns the picture like a card about its vertical centre line: the outgoing picture narrows to a line at the midpoint and the incoming one widens from it, without perspective.
- [`alpha2.transition.page-peel`](effects/transitions-stylized.md#alpha2transitionpage-peel) (also `page-peel`): Page Peel (3D): Peels the outgoing picture back like a sheet of paper: it curls over a cylinder that sweeps across the frame and lies face down over the part still flat, uncovering the incoming picture behind the fold.
- [`alpha2.transition.strip-datamosh-glitch`](effects/transitions-stylized.md#alpha2transitionstrip-datamosh-glitch) (also `strip-datamosh-glitch`): Strip Datamosh Glitch (Glitch): Cross-fades the pictures through datamosh damage that peaks mid-way: horizontal bands tear sideways and switch at their own moments, vertical slits drag, color channels split, with noise, scanlines and flashes.
- [`alpha2.transition.drop-zone-flicker`](effects/transitions-stylized.md#alpha2transitiondrop-zone-flicker) (also `drop-zone-flicker`): Drop Zone Flicker (Glitch): Switches between the pictures in a scripted 24-step flicker: the incoming picture breaks in by blocks, drops back to the outgoing one and returns, with shake, channel split, red and cyan washes and scanlines on the glitch steps.
- [`alpha2.transition.glitch-displace`](effects/transitions-stylized.md#alpha2transitionglitch-displace) (also `glitch-displace`): Glitch Displace (Glitch): Displaces each picture by the colors of the other: the outgoing picture washes toward a bright gray of the displaced pictures, then near the midpoint the incoming picture takes over, first warped by the outgoing picture's red and green values, and settles into place.
- [`alpha2.transition.old-tv-lost-signal`](effects/transitions-stylized.md#alpha2transitionold-tv-lost-signal) (also `old-tv-lost-signal`): Old TV Lost Signal (Glitch): Cross-fades the pictures like a failing analog signal: a random few of 120 thin horizontal bands per frame height shift sideways and flicker every frame, over faint scanlines, strongest mid-way.
- [`alpha2.transition.static-fade`](effects/transitions-stylized.md#alpha2transitionstatic-fade) (also `static-fade`): Static Fade (Glitch): Covers the outgoing picture with spreading cells of colored static until the frame is all static around the midpoint, then cuts to the incoming picture and lets the static clear.
- [`alpha2.transition.tv-static`](effects/transitions-stylized.md#alpha2transitiontv-static) (also `tv-static`): TV Static (Glitch): Cuts from the outgoing picture to full-frame gray TV static and then to the incoming picture.
- [`alpha2.transition.parametric-glitch`](effects/transitions-stylized.md#alpha2transitionparametric-glitch) (also `parametric-glitch`): Parametric Glitch (Glitch): Cross-fades to the incoming picture while the outgoing one breaks apart: each of its pixels is displaced by an amount that depends on its own color and position and grows over the transition.
- [`alpha2.transition.glitch`](effects/transitions-stylized.md#alpha2transitionglitch) (also `glitch`): Glitch (Glitch): Switches the pictures row by row, each row at its own random moment, while rows jump sideways with their red and blue channels split, strongest mid-way.

### [Generators](effects/generators.md)

The built-in generators of the groups Noise, Patterns, with their parameters.

- [`alpha2.generator.fractal-noise`](effects/generators.md#alpha2generatorfractal-noise) (also `fractal-noise`): Fractal Noise (Noise): Draws opaque grey fractal noise as sRGB-encoded values, summing up to `complexity` layers of smooth value noise, each finer and weaker than the one before.
- [`alpha2.generator.cellular-noise`](effects/generators.md#alpha2generatorcellular-noise) (also `cellular-noise`): Cellular Noise (Noise): Draws opaque grey cellular (Worley) noise as sRGB-encoded values: one random point per cell, shaded by the distance to the nearest points or flat per cell.
- [`alpha2.generator.checkerboard`](effects/generators.md#alpha2generatorcheckerboard) (also `checkerboard`): Checkerboard (Patterns): Draws an antialiased checkerboard of `color_a` and `color_b` squares, a square corner at the pattern's origin.
- [`alpha2.generator.grid`](effects/generators.md#alpha2generatorgrid) (also `grid`): Grid (Patterns): Draws an antialiased grid of `color` lines over `background`, one line crossing at the pattern's origin.
- [`alpha2.generator.radial-lines`](effects/generators.md#alpha2generatorradial-lines) (also `radial-lines`): Radial Lines (Patterns): Speed lines: thin wedges converging on `center`, one per sector of the turn, each tapering to a point at its inner end.

## diagnostics

### [Diagnostic codes](diagnostics/codes.md)

Every code a diagnosis answers, with its severity, its level and what it means.

- [`syntax.byte_order_mark`](diagnostics/codes.md#syntaxbyte_order_mark): The text starts with a byte-order mark.
- [`syntax.code_fence`](diagnostics/codes.md#syntaxcode_fence): The document is wrapped in a Markdown code fence.
- [`syntax.comment`](diagnostics/codes.md#syntaxcomment): The document holds a comment, which JSON does not allow.
- [`syntax.control_character`](diagnostics/codes.md#syntaxcontrol_character): A string holds a raw control character, such as a line break, that JSON writes escaped.
- [`syntax.cut`](diagnostics/codes.md#syntaxcut): The text ends inside the document; what was open was closed to check the rest.
- [`syntax.foreign_literal`](diagnostics/codes.md#syntaxforeign_literal): A literal from another language: True, False, None, undefined.
- [`syntax.invalid_escape`](diagnostics/codes.md#syntaxinvalid_escape): A string holds an escape JSON does not define.
- [`syntax.lone_surrogate`](diagnostics/codes.md#syntaxlone_surrogate): A string escapes half of a UTF-16 surrogate pair.
- [`syntax.missing_comma`](diagnostics/codes.md#syntaxmissing_comma): Two entries or items follow each other without a comma.
- [`syntax.not_finite`](diagnostics/codes.md#syntaxnot_finite): NaN or an infinity, which JSON cannot write.
- [`syntax.number_spelling`](diagnostics/codes.md#syntaxnumber_spelling): A number spelt in a way JSON does not allow: a leading plus or zero, or a bare decimal point.
- [`syntax.single_quotes`](diagnostics/codes.md#syntaxsingle_quotes): A string or key is written in single quotes.
- [`syntax.surrounding_text`](diagnostics/codes.md#syntaxsurrounding_text): Text that is not part of the document comes before or after it.
- [`syntax.too_deep`](diagnostics/codes.md#syntaxtoo_deep): Arrays and objects nest deeper than the reader accepts.
- [`syntax.trailing_comma`](diagnostics/codes.md#syntaxtrailing_comma): A comma follows the last entry or item of an object or array.
- [`syntax.unquoted_key`](diagnostics/codes.md#syntaxunquoted_key): An object key is written without quotes.
- [`syntax.unreadable`](diagnostics/codes.md#syntaxunreadable): The text cannot be read as a document from this place on.
- [`shape.missing_field`](diagnostics/codes.md#shapemissing_field): An object lacks a field its type requires.
- [`shape.missing_tag`](diagnostics/codes.md#shapemissing_tag): A tagged object lacks the field that names its kind.
- [`shape.no_form`](diagnostics/codes.md#shapeno_form): A value fits none of the forms its place takes.
- [`shape.not_integer`](diagnostics/codes.md#shapenot_integer): An integer field holds a number with a fraction or an exponent.
- [`shape.not_one_of`](diagnostics/codes.md#shapenot_one_of): A value is not one of the values its place takes.
- [`shape.out_of_range`](diagnostics/codes.md#shapeout_of_range): A number lies outside the range its place takes.
- [`shape.repeated_field`](diagnostics/codes.md#shaperepeated_field): An object gives one of its fields more than once.
- [`shape.too_deep`](diagnostics/codes.md#shapetoo_deep): Arrays and objects nest deeper than the checker follows.
- [`shape.too_few`](diagnostics/codes.md#shapetoo_few): An array holds fewer items than its place takes.
- [`shape.too_long`](diagnostics/codes.md#shapetoo_long): A string is longer than its place takes.
- [`shape.too_many`](diagnostics/codes.md#shapetoo_many): An array or object holds more items or fields than its place takes.
- [`shape.too_short`](diagnostics/codes.md#shapetoo_short): A string is shorter than its place takes.
- [`shape.unknown_field`](diagnostics/codes.md#shapeunknown_field): An object has a field its type does not define.
- [`shape.unknown_tag`](diagnostics/codes.md#shapeunknown_tag): A tagged object names a kind its place does not take.
- [`shape.wrong_type`](diagnostics/codes.md#shapewrong_type): A value is of a JSON type its place does not take.
- [`load.refused`](diagnostics/codes.md#loadrefused): The engine's parser refuses the document at this place.
- [`load.too_large`](diagnostics/codes.md#loadtoo_large): The document is larger than the engine reads.
- [`load.unsupported_version`](diagnostics/codes.md#loadunsupported_version): The document is of a schema version this build does not read.
- [`model.audio_on_image`](diagnostics/codes.md#modelaudio_on_image): A still image source says it has audio, which no image holds.
- [`model.audio_routing_cycle`](diagnostics/codes.md#modelaudio_routing_cycle): Outputs, sends and effect keys lead from a track or bus back to itself.
- [`model.canvas_dimension_too_large`](diagnostics/codes.md#modelcanvas_dimension_too_large): A canvas edge exceeds the portable GPU-independent limit.
- [`model.canvas_pixel_budget_exceeded`](diagnostics/codes.md#modelcanvas_pixel_budget_exceeded): The canvas area exceeds the bounded pixel budget.
- [`model.composition_cycle`](diagnostics/codes.md#modelcomposition_cycle): A node depends on its own output.
- [`model.composition_nested_too_deep`](diagnostics/codes.md#modelcomposition_nested_too_deep): Compositions nest, through group nodes, composition sources or time offset nodes, more than `MAX_COMPOSITION_DEPTH` deep.
- [`model.composition_uses_itself`](diagnostics/codes.md#modelcomposition_uses_itself): A composition uses itself through group nodes or composition sources.
- [`model.contradictory_color`](diagnostics/codes.md#modelcontradictory_color): A source declares a color whose dynamic range contradicts its transfer (HDR is exactly a PQ or HLG transfer).
- [`model.duplicate_audio_bus`](diagnostics/codes.md#modelduplicate_audio_bus): Two buses share an id.
- [`model.duplicate_clip_id`](diagnostics/codes.md#modelduplicate_clip_id): Two clips share one ID.
- [`model.duplicate_composition_id`](diagnostics/codes.md#modelduplicate_composition_id): Two compositions share one ID.
- [`model.duplicate_data_set_id`](diagnostics/codes.md#modelduplicate_data_set_id): Two data sets share one ID.
- [`model.duplicate_effect_resource_id`](diagnostics/codes.md#modelduplicate_effect_resource_id): Two effect resources share one ID.
- [`model.duplicate_node_id`](diagnostics/codes.md#modelduplicate_node_id): Two nodes of one composition share an ID.
- [`model.duplicate_source_id`](diagnostics/codes.md#modelduplicate_source_id): Two sources share one ID.
- [`model.duplicate_track_id`](diagnostics/codes.md#modelduplicate_track_id): Two tracks share one ID.
- [`model.duplicate_transition`](diagnostics/codes.md#modelduplicate_transition): Two clips have more than one transition between them, in either direction.
- [`model.empty_clip_range`](diagnostics/codes.md#modelempty_clip_range): A clip has an empty source or timeline range.
- [`model.empty_effect_resource_locator`](diagnostics/codes.md#modelempty_effect_resource_locator): An effect resource locator was empty.
- [`model.empty_identifier`](diagnostics/codes.md#modelempty_identifier): At least one ID was empty.
- [`model.empty_locator`](diagnostics/codes.md#modelempty_locator): A source locator was empty.
- [`model.frame_draws_too_many_nodes`](diagnostics/codes.md#modelframe_draws_too_many_nodes): The clips at one instant draw more than `MAX_FRAME_INLINED_NODES` composition nodes together.
- [`model.identifier_too_long`](diagnostics/codes.md#modelidentifier_too_long): An ID is longer than an ID may be.
- [`model.incompatible_clip_source`](diagnostics/codes.md#modelincompatible_clip_source): A source cannot be placed on the selected track kind.
- [`model.invalid_adjustment_source`](diagnostics/codes.md#modelinvalid_adjustment_source): An adjustment source has more than an ID and its kind: a locator, generator, composition, color, fingerprint, provider, `made_by` or audio.
- [`model.invalid_adjustment_transition`](diagnostics/codes.md#modelinvalid_adjustment_transition): A transition from or to an adjustment clip is not `alpha2.transition.fade`.
- [`model.invalid_audio_bus`](diagnostics/codes.md#modelinvalid_audio_bus): A bus has an invalid gain, pan or effect parameter, or too many sends.
- [`model.invalid_audio_properties`](diagnostics/codes.md#modelinvalid_audio_properties): A clip has an invalid gain, pan, fade, or audio effect parameter.
- [`model.invalid_audio_send`](diagnostics/codes.md#modelinvalid_audio_send): A send has an invalid gain.
- [`model.invalid_background`](diagnostics/codes.md#modelinvalid_background): A background component is non-finite or outside `0..=1`.
- [`model.invalid_caption_cue_style`](diagnostics/codes.md#modelinvalid_caption_cue_style): A caption cue's style (its track's with the cue's patch applied), or the style of one of its runs over it, is out of range, or its runs and its speaker label draw in more than `MAX_TEXT_FONT_SELECTIONS` font selections or set more than `MAX_TEXT_RUN_SHADOW_LISTS` shadow lists.
- [`model.invalid_captions`](diagnostics/codes.md#modelinvalid_captions): A caption track has no captions, has clips or transitions, or has invalid cues or style; or another track has captions.
- [`model.invalid_clip_composition`](diagnostics/codes.md#modelinvalid_clip_composition): A clip's composition has a non-positive scale, reaches a composition time past `MAX_SERIALIZED_TICKS` before the clip ends, or is on an audio clip.
- [`model.invalid_clip_mask`](diagnostics/codes.md#modelinvalid_clip_mask): A clip has more than `MAX_CLIP_MASKS` masks, a mask with a negative or non-finite value, or masks on an audio track.
- [`model.invalid_clip_transition`](diagnostics/codes.md#modelinvalid_clip_transition): A transition is not contained in two distinct visual clips on its track.
- [`model.invalid_color_pipeline`](diagnostics/codes.md#modelinvalid_color_pipeline): The color pipeline's HDR peak is outside `HDR_PEAK_NITS_RANGE`.
- [`model.invalid_composition_ports`](diagnostics/codes.md#modelinvalid_composition_ports): A composition's group inputs are unnamed, repeated or too many, or a control names no effect setting of its nodes or repeats one.
- [`model.invalid_composition_source`](diagnostics/codes.md#modelinvalid_composition_source): A composition source names an absent composition, or has what only a host-supplied source has.
- [`model.invalid_data_binding`](diagnostics/codes.md#modelinvalid_data_binding): A data binding, correction or caption words reference is unusable where it sits.
- [`model.invalid_data_set`](diagnostics/codes.md#modelinvalid_data_set): A data set breaks a rule of its kind.
- [`model.invalid_effect`](diagnostics/codes.md#modelinvalid_effect): An effect, transition or generator under `BUILTIN_EFFECT_PREFIX` that does not match its built-in definition.
- [`model.invalid_fingerprint`](diagnostics/codes.md#modelinvalid_fingerprint): A source's fingerprint is malformed, or a generated source has one.
- [`model.invalid_frame_interpolation`](diagnostics/codes.md#modelinvalid_frame_interpolation): A clip outside a video track sets a frame interpolation.
- [`model.invalid_generator`](diagnostics/codes.md#modelinvalid_generator): A generated source has no valid generator, or has a locator, color metadata or audio; or another source has a generator.
- [`model.invalid_layout`](diagnostics/codes.md#modelinvalid_layout): A layout tree breaks a limit or structure rule, has a value out of range, or has keyframes that cannot interpolate.
- [`model.invalid_master_audio`](diagnostics/codes.md#modelinvalid_master_audio): The project master bus has an invalid gain, effect, or limiter parameter.
- [`model.invalid_matte`](diagnostics/codes.md#modelinvalid_matte): A clip's matte names no visual clip, itself, a clip with its own matte, an adjustment clip, or a clip in a transition; or an audio or adjustment clip has a matte.
- [`model.invalid_node`](diagnostics/codes.md#modelinvalid_node): A node has an invalid setting: effect identity, version, parameter or value; transform, progress, opacity or mask out of range; too many merge layers or masks; or a bypass on a node without inputs.
- [`model.invalid_node_id`](diagnostics/codes.md#modelinvalid_node_id): A node ID contains `/`, which is reserved for joining the IDs of inlined group and media nodes.
- [`model.invalid_node_source`](diagnostics/codes.md#modelinvalid_node_source): A media node names an absent source or one that is not visual.
- [`model.invalid_node_time_map`](diagnostics/codes.md#modelinvalid_node_time_map): A media node's time map cannot be played: a `start` beside it, or unusable keyframes.
- [`model.invalid_provider`](diagnostics/codes.md#modelinvalid_provider): A source's provider does not fit it (wrong source kind, audio, or incoherent settings), or a generated source has one.
- [`model.invalid_shape`](diagnostics/codes.md#modelinvalid_shape): A shapes content tree or mask outline breaks a limit, has a value out of range, or has keyframes that cannot interpolate.
- [`model.invalid_shutter`](diagnostics/codes.md#modelinvalid_shutter): A field of the project's shutter is out of range.
- [`model.invalid_source_made_by`](diagnostics/codes.md#modelinvalid_source_made_by): A source's `made_by` is malformed, or a non-host-supplied source has one.
- [`model.invalid_text_run_style`](diagnostics/codes.md#modelinvalid_text_run_style): A text generator's run has a style out of range once applied, or the runs draw in more than `MAX_TEXT_FONT_SELECTIONS` font selections or set more than `MAX_TEXT_RUN_SHADOW_LISTS` shadow lists from this run on.
- [`model.invalid_time_map`](diagnostics/codes.md#modelinvalid_time_map): A clip's time map cannot be played: a freeze outside the source range, or a curve with unusable keyframes.
- [`model.invalid_time_offset`](diagnostics/codes.md#modelinvalid_time_offset): A time offset node reads what has no other time.
- [`model.invalid_track_audio`](diagnostics/codes.md#modelinvalid_track_audio): A track bus has an invalid gain, pan or effect parameter, or too many sends.
- [`model.invalid_visual_properties`](diagnostics/codes.md#modelinvalid_visual_properties): A visual clip has non-finite values, invalid opacity, or unordered keyframes.
- [`model.negative_clip_range`](diagnostics/codes.md#modelnegative_clip_range): A clip starts before the project or source timeline origin.
- [`model.overlapping_clips`](diagnostics/codes.md#modeloverlapping_clips): Two clips overlap without one transition covering their intersection.
- [`model.too_many_audio_buses`](diagnostics/codes.md#modeltoo_many_audio_buses): The project holds more buses than `MAX_AUDIO_BUSES`.
- [`model.too_many_audio_effects`](diagnostics/codes.md#modeltoo_many_audio_effects): More audio effects hold state at once than `MAX_AUDIO_EFFECTS`.
- [`model.too_many_caption_cues`](diagnostics/codes.md#modeltoo_many_caption_cues): A caption track holds more than `MAX_CAPTION_FILE_CUES` cues.
- [`model.too_many_clips`](diagnostics/codes.md#modeltoo_many_clips): The timeline contains too many clips in total.
- [`model.too_many_clips_on_track`](diagnostics/codes.md#modeltoo_many_clips_on_track): One track contains too many clips.
- [`model.too_many_composition_nodes`](diagnostics/codes.md#modeltoo_many_composition_nodes): A composition has more nodes than the renderer will schedule.
- [`model.too_many_compositions`](diagnostics/codes.md#modeltoo_many_compositions): The project contains too many compositions.
- [`model.too_many_cues_at_once`](diagnostics/codes.md#modeltoo_many_cues_at_once): A caption track shows more than `MAX_CUES_AT_ONCE` cues at once.
- [`model.too_many_data_sets`](diagnostics/codes.md#modeltoo_many_data_sets): The project has more than `MAX_DATA_SETS` data sets.
- [`model.too_many_derived_cues`](diagnostics/codes.md#modeltoo_many_derived_cues): A caption track derives more than `MAX_DERIVED_CUES` cues from its words, maps more than `MAX_DATA_WORDS` words through its clips, or brings the project's caption tracks past `MAX_PROJECT_DERIVED_WORDS` mapped words.
- [`model.too_many_effect_resources`](diagnostics/codes.md#modeltoo_many_effect_resources): The project has more than `MAX_EFFECT_RESOURCES` effect resources.
- [`model.too_many_inlined_nodes`](diagnostics/codes.md#modeltoo_many_inlined_nodes): The compositions draw more than `MAX_INLINED_NODES` nodes, counting each group node and composition-source media node as the nodes it draws and each time offset node as the nodes it draws again.
- [`model.too_many_loop_passes`](diagnostics/codes.md#modeltoo_many_loop_passes): A looping clip makes more than `MAX_LOOP_PASSES` passes.
- [`model.too_many_sources`](diagnostics/codes.md#modeltoo_many_sources): The source table exceeds the bounded project resource budget.
- [`model.too_many_tracks`](diagnostics/codes.md#modeltoo_many_tracks): The timeline contains too many tracks.
- [`model.too_many_transitions`](diagnostics/codes.md#modeltoo_many_transitions): One track contains too many transitions.
- [`model.too_much_audio_delay`](diagnostics/codes.md#modeltoo_much_audio_delay): The audio effects hold more than `MAX_AUDIO_DELAY_MS` of delay at once.
- [`model.transition_cycle`](diagnostics/codes.md#modeltransition_cycle): Transitions active at one instant lead from clip to clip in a circle, leaving no clip to show.
- [`model.unknown_audio_bus`](diagnostics/codes.md#modelunknown_audio_bus): An output or send names a bus the project does not have.
- [`model.unknown_audio_sidechain`](diagnostics/codes.md#modelunknown_audio_sidechain): An effect's `sidechain` names a track or bus the project does not have.
- [`model.unknown_caption_style`](diagnostics/codes.md#modelunknown_caption_style): A caption cue names a style its track does not have.
- [`model.unknown_clip_source`](diagnostics/codes.md#modelunknown_clip_source): A clip refers to an absent source.
- [`model.unknown_composition`](diagnostics/codes.md#modelunknown_composition): A clip names an absent composition.
- [`model.unknown_composition_output`](diagnostics/codes.md#modelunknown_composition_output): A composition's output names a node it does not have.
- [`model.unknown_effect_resource`](diagnostics/codes.md#modelunknown_effect_resource): A clip effect references an absent effect resource.
- [`model.unknown_group_composition`](diagnostics/codes.md#modelunknown_group_composition): A group node names an absent composition.
- [`model.unknown_node_input`](diagnostics/codes.md#modelunknown_node_input): A node input names a node its composition does not have.
- [`model.unknown_node_resource`](diagnostics/codes.md#modelunknown_node_resource): A node's effect references an absent effect resource.
- [`model.unknown_source_resource`](diagnostics/codes.md#modelunknown_source_resource): A generated source's effect generator references an absent effect resource.
- [`model.unsupported_sample_rate`](diagnostics/codes.md#modelunsupported_sample_rate): The project sample rate is outside the supported DSP interval.
- [`model.unsupported_schema_version`](diagnostics/codes.md#modelunsupported_schema_version): This build cannot interpret the document version.
- [`model.unwritable_time`](diagnostics/codes.md#modelunwritable_time): A time lies past `MAX_SERIALIZED_TICKS` either way, which no document holds.
- [`model.zero_canvas_dimension`](diagnostics/codes.md#modelzero_canvas_dimension): Width or height was zero.
- [`lint.captions_without_word_times`](diagnostics/codes.md#lintcaptions_without_word_times): A caption style that highlights words was given captions without word times, so they draw as bold.
- [`lint.empty_area`](diagnostics/codes.md#lintempty_area): A node's area is less than a pixel wide or high, so nothing of it is shown.
- [`lint.empty_subpath`](diagnostics/codes.md#lintempty_subpath): A path's subpath without vertices, which draws nothing.
- [`lint.empty_text_animator`](diagnostics/codes.md#lintempty_text_animator): A text animator that sets no property, which changes nothing.
- [`lint.field_without_effect`](diagnostics/codes.md#lintfield_without_effect): A field of a video on a node that shows a still, where it changes nothing.
- [`lint.hdr_source`](diagnostics/codes.md#linthdr_source): A high-dynamic-range source in a project whose color pipeline refuses HDR, so rendering it fails.
- [`lint.hidden_clip`](diagnostics/codes.md#linthidden_clip): A clip wholly covered for its whole time by an opaque full-frame clip on a later track.
- [`lint.highlight_without_timed_runs`](diagnostics/codes.md#linthighlight_without_timed_runs): A highlight over a text with no timed run, which draws nothing.
- [`lint.lasts_past_end`](diagnostics/codes.md#lintlasts_past_end): A raw fragment lasts past the video's end, so the video is longer than its length.
- [`lint.many_shifted_reads`](diagnostics/codes.md#lintmany_shifted_reads): A clip whose composition reads one host-supplied video at more than four other times.
- [`lint.motion_blur_without_motion`](diagnostics/codes.md#lintmotion_blur_without_motion): A clip or transform node marked for motion blur that does not move.
- [`lint.off_frame_boundary`](diagnostics/codes.md#lintoff_frame_boundary): A boundary of a picture, a caption or a transition that is not where a project frame starts, so the change shows at the next frame.
- [`lint.overlapping_motions`](diagnostics/codes.md#lintoverlapping_motions): A node is shorter than its entrance and exit, so they overlap or are cut short.
- [`lint.paint_without_geometry`](diagnostics/codes.md#lintpaint_without_geometry): A fill or stroke with no geometry before it in its group, which paints nothing.
- [`lint.short_transition`](diagnostics/codes.md#lintshort_transition): A transition no project frame shows as a mix.
- [`lint.skipped_caption_blocks`](diagnostics/codes.md#lintskipped_caption_blocks): Blocks of a caption file that are not cues were skipped.
- [`lint.stale_data`](diagnostics/codes.md#lintstale_data): A source-anchored data set made from other media than its source holds now.
- [`lint.starts_after_end`](diagnostics/codes.md#lintstarts_after_end): A node starts after its parent or the video ends, so it is not shown.
- [`lint.sub_frame_clip`](diagnostics/codes.md#lintsub_frame_clip): A clip of a video track on the timeline for less than one project frame.
- [`lint.trim_past_end`](diagnostics/codes.md#linttrim_past_end): A trim ends after the file does, so it ends with the file.
- [`lint.unreached_keyframe`](diagnostics/codes.md#lintunreached_keyframe): A keyframe that no shown time depends on.
- [`lint.unused_caption_style`](diagnostics/codes.md#lintunused_caption_style): A caption style no cue names and no cue's speaker matches.
- [`lint.unused_source`](diagnostics/codes.md#lintunused_source): A source no render reads.
- [`compose.not_compiled`](diagnostics/codes.md#composenot_compiled): The spec names files and no facts about them were given, so it was parsed and not compiled.
- [`compose.refused`](diagnostics/codes.md#composerefused): The compose compiler refuses the spec at this place.
- [`template.bind`](diagnostics/codes.md#templatebind): The template does not bind to the data given, or to sample data.
- [`template.header`](diagnostics/codes.md#templateheader): The template's `template` header is missing or malformed.
- [`template.literal_color`](diagnostics/codes.md#templateliteral_color): The template holds a literal color, which it takes from its theme or data.
- [`template.literal_media`](diagnostics/codes.md#templateliteral_media): The template holds a literal file, which it takes from its data.
- [`template.literal_text`](diagnostics/codes.md#templateliteral_text): The template holds literal words, which it takes from its data.
- [`template.param_type`](diagnostics/codes.md#templateparam_type): A directive names a parameter of a type it does not take.
- [`template.params`](diagnostics/codes.md#templateparams): A parameter declaration is malformed or repeated.
- [`template.spec`](diagnostics/codes.md#templatespec): The template binds to a spec or node that does not parse.
- [`template.unknown_param`](diagnostics/codes.md#templateunknown_param): The template names a parameter it does not declare.
- [`template.unused_param`](diagnostics/codes.md#templateunused_param): A declared parameter is never used.
- [`manifest.refused`](diagnostics/codes.md#manifestrefused): The plugin manifest parser refuses the manifest at this place.
- [`manifest.too_large`](diagnostics/codes.md#manifesttoo_large): The manifest is longer than a manifest may be; nothing else was checked.
- [`manifest.unsupported_abi`](diagnostics/codes.md#manifestunsupported_abi): The manifest names another version of the plugin ABI than this build implements; nothing else was checked.
