# Diagnostic codes

Every code a diagnosis answers, with its severity, its level and what it means.

A diagnostic's `code` is `layer.name`; the layers are:

- `syntax`: The text is not JSON as written; the reader recovered.
- `shape`: A value does not have the shape its schema states.
- `load`: The engine refuses the project before checking its meaning.
- `model`: A project breaks a rule of the model.
- `lint`: A valid document is likely not what was meant.
- `compose`: The compose compiler refuses a spec, or was not run on it.
- `template`: A template breaks a rule of templates.
- `manifest`: A plugin manifest is refused by its parser or its limits.

Generated from `schema/diagnostic-codes.v1.json`; see [the set's README](../README.md).

## syntax.byte_order_mark

The text starts with a byte-order mark.

Severity `error`, level 1.

## syntax.code_fence

The document is wrapped in a Markdown code fence.

Severity `error`, level 1.

## syntax.comment

The document holds a comment, which JSON does not allow.

Severity `error`, level 1.

## syntax.control_character

A string holds a raw control character, such as a line break, that JSON writes escaped.

Severity `error`, level 1.

## syntax.cut

The text ends inside the document; what was open was closed to check the rest.

Severity `error`, level 1.

## syntax.foreign_literal

A literal from another language: True, False, None, undefined.

Severity `error`, level 1.

## syntax.invalid_escape

A string holds an escape JSON does not define.

Severity `error`, level 1.

## syntax.lone_surrogate

A string escapes half of a UTF-16 surrogate pair.

Severity `error`, level 1.

## syntax.missing_comma

Two entries or items follow each other without a comma.

Severity `error`, level 1.

## syntax.not_finite

NaN or an infinity, which JSON cannot write.

Severity `error`, level 1.

## syntax.number_spelling

A number spelt in a way JSON does not allow: a leading plus or zero, or a bare decimal point.

Severity `error`, level 1.

## syntax.single_quotes

A string or key is written in single quotes.

Severity `error`, level 1.

## syntax.surrounding_text

Text that is not part of the document comes before or after it.

Severity `error`, level 1.

## syntax.too_deep

Arrays and objects nest deeper than the reader accepts.

Severity `error`, level 1.

## syntax.trailing_comma

A comma follows the last entry or item of an object or array.

Severity `error`, level 1.

## syntax.unquoted_key

An object key is written without quotes.

Severity `error`, level 1.

## syntax.unreadable

The text cannot be read as a document from this place on.

Severity `error`, level 1.

## shape.missing_field

An object lacks a field its type requires.

Severity `error`, level 1.

## shape.missing_tag

A tagged object lacks the field that names its kind.

Severity `error`, level 1.

## shape.no_form

A value fits none of the forms its place takes.

Severity `error`, level 1.

## shape.not_integer

An integer field holds a number with a fraction or an exponent.

Severity `error`, level 1.

## shape.not_one_of

A value is not one of the values its place takes.

Severity `error`, level 1.

## shape.out_of_range

A number lies outside the range its place takes.

Severity `error`, level 1.

## shape.repeated_field

An object gives one of its fields more than once.

Severity `error`, level 1.

## shape.too_deep

Arrays and objects nest deeper than the checker follows.

Severity `error`, level 1.

## shape.too_few

An array holds fewer items than its place takes.

Severity `error`, level 1.

## shape.too_long

A string is longer than its place takes.

Severity `error`, level 1.

## shape.too_many

An array or object holds more items or fields than its place takes.

Severity `error`, level 1.

## shape.too_short

A string is shorter than its place takes.

Severity `error`, level 1.

## shape.unknown_field

An object has a field its type does not define.

Severity `error`, level 1.

## shape.unknown_tag

A tagged object names a kind its place does not take.

Severity `error`, level 1.

## shape.wrong_type

A value is of a JSON type its place does not take.

Severity `error`, level 1.

## load.refused

The engine's parser refuses the document at this place.

Severity `error`, level 1.

## load.too_large

The document is larger than the engine reads.

Severity `error`, level 1.

## load.unsupported_version

The document is of a schema version this build does not read.

Severity `error`, level 1.

## model.audio_on_image

A still image source says it has audio, which no image holds.

Severity `error`, level 1.

## model.audio_routing_cycle

Outputs, sends and effect keys lead from a track or bus back to itself.

Severity `error`, level 1.

## model.canvas_dimension_too_large

A canvas edge exceeds the portable GPU-independent limit.

Severity `error`, level 1.

## model.canvas_pixel_budget_exceeded

The canvas area exceeds the bounded pixel budget.

Severity `error`, level 1.

## model.composition_cycle

A node depends on its own output.

Severity `error`, level 1.

## model.composition_nested_too_deep

Compositions nest, through group nodes, composition sources or time offset nodes, more than `MAX_COMPOSITION_DEPTH` deep.

Severity `error`, level 1.

## model.composition_uses_itself

A composition uses itself through group nodes or composition sources.

Severity `error`, level 1.

## model.contradictory_color

A source declares a color whose dynamic range contradicts its transfer (HDR is exactly a PQ or HLG transfer).

Severity `error`, level 1.

## model.duplicate_audio_bus

Two buses share an id.

Severity `error`, level 1.

## model.duplicate_clip_id

Two clips share one ID.

Severity `error`, level 1.

## model.duplicate_composition_id

Two compositions share one ID.

Severity `error`, level 1.

## model.duplicate_data_set_id

Two data sets share one ID.

Severity `error`, level 1.

## model.duplicate_effect_resource_id

Two effect resources share one ID.

Severity `error`, level 1.

## model.duplicate_node_id

Two nodes of one composition share an ID.

Severity `error`, level 1.

## model.duplicate_source_id

Two sources share one ID.

Severity `error`, level 1.

## model.duplicate_track_id

Two tracks share one ID.

Severity `error`, level 1.

## model.duplicate_transition

Two clips have more than one transition between them, in either direction.

Severity `error`, level 1.

## model.empty_clip_range

A clip has an empty source or timeline range.

Severity `error`, level 1.

## model.empty_effect_resource_locator

An effect resource locator was empty.

Severity `error`, level 1.

## model.empty_identifier

At least one ID was empty.

Severity `error`, level 1.

## model.empty_locator

A source locator was empty.

Severity `error`, level 1.

## model.frame_draws_too_many_nodes

The clips at one instant draw more than `MAX_FRAME_INLINED_NODES` composition nodes together.

Severity `error`, level 1.

## model.identifier_too_long

An ID is longer than an ID may be.

Severity `error`, level 1.

## model.incompatible_clip_source

A source cannot be placed on the selected track kind.

Severity `error`, level 1.

## model.invalid_adjustment_source

An adjustment source has more than an ID and its kind: a locator, generator, composition, color, fingerprint, provider, `made_by` or audio.

Severity `error`, level 1.

## model.invalid_adjustment_transition

A transition from or to an adjustment clip is not `alpha2.transition.fade`.

Severity `error`, level 1.

## model.invalid_audio_bus

A bus has an invalid gain, pan or effect parameter, or too many sends.

Severity `error`, level 1.

## model.invalid_audio_properties

A clip has an invalid gain, pan, fade, or audio effect parameter.

Severity `error`, level 1.

## model.invalid_audio_send

A send has an invalid gain.

Severity `error`, level 1.

## model.invalid_background

A background component is non-finite or outside `0..=1`.

Severity `error`, level 1.

## model.invalid_caption_cue_style

A caption cue's style (its track's with the cue's patch applied), or the style of one of its runs over it, is out of range, or its runs and its speaker label draw in more than `MAX_TEXT_FONT_SELECTIONS` font selections or set more than `MAX_TEXT_RUN_SHADOW_LISTS` shadow lists.

Severity `error`, level 1.

## model.invalid_captions

A caption track has no captions, has clips or transitions, or has invalid cues or style; or another track has captions.

Severity `error`, level 1.

## model.invalid_clip_composition

A clip's composition has a non-positive scale, reaches a composition time past `MAX_SERIALIZED_TICKS` before the clip ends, or is on an audio clip.

Severity `error`, level 1.

## model.invalid_clip_mask

A clip has more than `MAX_CLIP_MASKS` masks, a mask with a negative or non-finite value, or masks on an audio track.

Severity `error`, level 1.

## model.invalid_clip_transition

A transition is not contained in two distinct visual clips on its track.

Severity `error`, level 1.

## model.invalid_color_pipeline

The color pipeline's HDR peak is outside `HDR_PEAK_NITS_RANGE`.

Severity `error`, level 1.

## model.invalid_composition_ports

A composition's group inputs are unnamed, repeated or too many, or a control names no effect setting of its nodes or repeats one.

Severity `error`, level 1.

## model.invalid_composition_source

A composition source names an absent composition, or has what only a host-supplied source has.

Severity `error`, level 1.

## model.invalid_data_binding

A data binding, correction or caption words reference is unusable where it sits.

Severity `error`, level 1.

## model.invalid_data_set

A data set breaks a rule of its kind.

Severity `error`, level 1.

## model.invalid_effect

An effect, transition or generator under `BUILTIN_EFFECT_PREFIX` that does not match its built-in definition.

Severity `error`, level 1.

## model.invalid_fingerprint

A source's fingerprint is malformed, or a generated source has one.

Severity `error`, level 1.

## model.invalid_frame_interpolation

A clip outside a video track sets a frame interpolation.

Severity `error`, level 1.

## model.invalid_generator

A generated source has no valid generator, or has a locator, color metadata or audio; or another source has a generator.

Severity `error`, level 1.

## model.invalid_layout

A layout tree breaks a limit or structure rule, has a value out of range, or has keyframes that cannot interpolate.

Severity `error`, level 1.

## model.invalid_master_audio

The project master bus has an invalid gain, effect, or limiter parameter.

Severity `error`, level 1.

## model.invalid_matte

A clip's matte names no visual clip, itself, a clip with its own matte, an adjustment clip, or a clip in a transition; or an audio or adjustment clip has a matte.

Severity `error`, level 1.

## model.invalid_node

A node has an invalid setting: effect identity, version, parameter or value; transform, progress, opacity or mask out of range; too many merge layers or masks; or a bypass on a node without inputs.

Severity `error`, level 1.

## model.invalid_node_id

A node ID contains `/`, which is reserved for joining the IDs of inlined group and media nodes.

Severity `error`, level 1.

## model.invalid_node_source

A media node names an absent source or one that is not visual.

Severity `error`, level 1.

## model.invalid_node_time_map

A media node's time map cannot be played: a `start` beside it, or unusable keyframes.

Severity `error`, level 1.

## model.invalid_provider

A source's provider does not fit it (wrong source kind, audio, or incoherent settings), or a generated source has one.

Severity `error`, level 1.

## model.invalid_shape

A shapes content tree or mask outline breaks a limit, has a value out of range, or has keyframes that cannot interpolate.

Severity `error`, level 1.

## model.invalid_shutter

A field of the project's shutter is out of range.

Severity `error`, level 1.

## model.invalid_source_made_by

A source's `made_by` is malformed, or a non-host-supplied source has one.

Severity `error`, level 1.

## model.invalid_text_run_style

A text generator's run has a style out of range once applied, or the runs draw in more than `MAX_TEXT_FONT_SELECTIONS` font selections or set more than `MAX_TEXT_RUN_SHADOW_LISTS` shadow lists from this run on.

Severity `error`, level 1.

## model.invalid_time_map

A clip's time map cannot be played: a freeze outside the source range, or a curve with unusable keyframes.

Severity `error`, level 1.

## model.invalid_time_offset

A time offset node reads what has no other time.

Severity `error`, level 1.

## model.invalid_track_audio

A track bus has an invalid gain, pan or effect parameter, or too many sends.

Severity `error`, level 1.

## model.invalid_visual_properties

A visual clip has non-finite values, invalid opacity, or unordered keyframes.

Severity `error`, level 1.

## model.negative_clip_range

A clip starts before the project or source timeline origin.

Severity `error`, level 1.

## model.overlapping_clips

Two clips overlap without one transition covering their intersection.

Severity `error`, level 1.

## model.too_many_audio_buses

The project holds more buses than `MAX_AUDIO_BUSES`.

Severity `error`, level 1.

## model.too_many_audio_effects

More audio effects hold state at once than `MAX_AUDIO_EFFECTS`.

Severity `error`, level 1.

## model.too_many_caption_cues

A caption track holds more than `MAX_CAPTION_FILE_CUES` cues.

Severity `error`, level 1.

## model.too_many_clips

The timeline contains too many clips in total.

Severity `error`, level 1.

## model.too_many_clips_on_track

One track contains too many clips.

Severity `error`, level 1.

## model.too_many_composition_nodes

A composition has more nodes than the renderer will schedule.

Severity `error`, level 1.

## model.too_many_compositions

The project contains too many compositions.

Severity `error`, level 1.

## model.too_many_cues_at_once

A caption track shows more than `MAX_CUES_AT_ONCE` cues at once.

Severity `error`, level 1.

## model.too_many_data_sets

The project has more than `MAX_DATA_SETS` data sets.

Severity `error`, level 1.

## model.too_many_derived_cues

A caption track derives more than `MAX_DERIVED_CUES` cues from its words, maps more than `MAX_DATA_WORDS` words through its clips, or brings the project's caption tracks past `MAX_PROJECT_DERIVED_WORDS` mapped words.

Severity `error`, level 1.

## model.too_many_effect_resources

The project has more than `MAX_EFFECT_RESOURCES` effect resources.

Severity `error`, level 1.

## model.too_many_inlined_nodes

The compositions draw more than `MAX_INLINED_NODES` nodes, counting each group node and composition-source media node as the nodes it draws and each time offset node as the nodes it draws again.

Severity `error`, level 1.

## model.too_many_loop_passes

A looping clip makes more than `MAX_LOOP_PASSES` passes.

Severity `error`, level 1.

## model.too_many_sources

The source table exceeds the bounded project resource budget.

Severity `error`, level 1.

## model.too_many_tracks

The timeline contains too many tracks.

Severity `error`, level 1.

## model.too_many_transitions

One track contains too many transitions.

Severity `error`, level 1.

## model.too_much_audio_delay

The audio effects hold more than `MAX_AUDIO_DELAY_MS` of delay at once.

Severity `error`, level 1.

## model.transition_cycle

Transitions active at one instant lead from clip to clip in a circle, leaving no clip to show.

Severity `error`, level 1.

## model.unknown_audio_bus

An output or send names a bus the project does not have.

Severity `error`, level 1.

## model.unknown_audio_sidechain

An effect's `sidechain` names a track or bus the project does not have.

Severity `error`, level 1.

## model.unknown_caption_style

A caption cue names a style its track does not have.

Severity `error`, level 1.

## model.unknown_clip_source

A clip refers to an absent source.

Severity `error`, level 1.

## model.unknown_composition

A clip names an absent composition.

Severity `error`, level 1.

## model.unknown_composition_output

A composition's output names a node it does not have.

Severity `error`, level 1.

## model.unknown_effect_resource

A clip effect references an absent effect resource.

Severity `error`, level 1.

## model.unknown_group_composition

A group node names an absent composition.

Severity `error`, level 1.

## model.unknown_node_input

A node input names a node its composition does not have.

Severity `error`, level 1.

## model.unknown_node_resource

A node's effect references an absent effect resource.

Severity `error`, level 1.

## model.unknown_source_resource

A generated source's effect generator references an absent effect resource.

Severity `error`, level 1.

## model.unsupported_sample_rate

The project sample rate is outside the supported DSP interval.

Severity `error`, level 1.

## model.unsupported_schema_version

This build cannot interpret the document version.

Severity `error`, level 1.

## model.unwritable_time

A time lies past `MAX_SERIALIZED_TICKS` either way, which no document holds.

Severity `error`, level 1.

## model.zero_canvas_dimension

Width or height was zero.

Severity `error`, level 1.

## lint.captions_without_word_times

A caption style that highlights words was given captions without word times, so they draw as bold.

Severity `warning`, level 2.

## lint.empty_area

A node's area is less than a pixel wide or high, so nothing of it is shown.

Severity `warning`, level 2.

## lint.empty_subpath

A path's subpath without vertices, which draws nothing.

Severity `warning`, level 2.

## lint.empty_text_animator

A text animator that sets no property, which changes nothing.

Severity `warning`, level 2.

## lint.field_without_effect

A field of a video on a node that shows a still, where it changes nothing.

Severity `warning`, level 2.

## lint.hdr_source

A high-dynamic-range source in a project whose color pipeline refuses HDR, so rendering it fails.

Severity `warning`, level 2.

## lint.hidden_clip

A clip wholly covered for its whole time by an opaque full-frame clip on a later track.

Severity `warning`, level 2.

## lint.highlight_without_timed_runs

A highlight over a text with no timed run, which draws nothing.

Severity `warning`, level 2.

## lint.lasts_past_end

A raw fragment lasts past the video's end, so the video is longer than its length.

Severity `warning`, level 2.

## lint.many_shifted_reads

A clip whose composition reads one host-supplied video at more than four other times.

Severity `warning`, level 2.

## lint.motion_blur_without_motion

A clip or transform node marked for motion blur that does not move.

Severity `warning`, level 2.

## lint.off_frame_boundary

A boundary of a picture, a caption or a transition that is not where a project frame starts, so the change shows at the next frame.

Severity `warning`, level 2.

## lint.overlapping_motions

A node is shorter than its entrance and exit, so they overlap or are cut short.

Severity `warning`, level 2.

## lint.paint_without_geometry

A fill or stroke with no geometry before it in its group, which paints nothing.

Severity `warning`, level 2.

## lint.short_transition

A transition no project frame shows as a mix.

Severity `warning`, level 2.

## lint.skipped_caption_blocks

Blocks of a caption file that are not cues were skipped.

Severity `warning`, level 2.

## lint.stale_data

A source-anchored data set made from other media than its source holds now.

Severity `warning`, level 2.

## lint.starts_after_end

A node starts after its parent or the video ends, so it is not shown.

Severity `warning`, level 2.

## lint.sub_frame_clip

A clip of a video track on the timeline for less than one project frame.

Severity `warning`, level 2.

## lint.trim_past_end

A trim ends after the file does, so it ends with the file.

Severity `warning`, level 2.

## lint.unreached_keyframe

A keyframe that no shown time depends on.

Severity `warning`, level 2.

## lint.unused_caption_style

A caption style no cue names and no cue's speaker matches.

Severity `warning`, level 2.

## lint.unused_source

A source no render reads.

Severity `warning`, level 2.

## compose.not_compiled

The spec names files and no facts about them were given, so it was parsed and not compiled.

Severity `hint`, level 1.

## compose.refused

The compose compiler refuses the spec at this place.

Severity `error`, level 1.

## template.bind

The template does not bind to the data given, or to sample data.

Severity `error`, level 1.

## template.header

The template's `template` header is missing or malformed.

Severity `error`, level 1.

## template.literal_color

The template holds a literal color, which it takes from its theme or data.

Severity `error`, level 2.

## template.literal_media

The template holds a literal file, which it takes from its data.

Severity `error`, level 2.

## template.literal_text

The template holds literal words, which it takes from its data.

Severity `error`, level 2.

## template.param_type

A directive names a parameter of a type it does not take.

Severity `error`, level 1.

## template.params

A parameter declaration is malformed or repeated.

Severity `error`, level 1.

## template.spec

The template binds to a spec or node that does not parse.

Severity `error`, level 1.

## template.unknown_param

The template names a parameter it does not declare.

Severity `error`, level 1.

## template.unused_param

A declared parameter is never used.

Severity `warning`, level 1.

## manifest.refused

The plugin manifest parser refuses the manifest at this place.

Severity `error`, level 1.

## manifest.too_large

The manifest is longer than a manifest may be; nothing else was checked.

Severity `error`, level 1.

## manifest.unsupported_abi

The manifest names another version of the plugin ABI than this build implements; nothing else was checked.

Severity `error`, level 1.
