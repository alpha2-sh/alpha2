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
