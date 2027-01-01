"""High-level compose specs compiled into project documents.

:class:`Video` holds a :class:`alpha2.compose_types.VideoSpec` (body, overlays, audio).
:meth:`Video.compile` probes named files via host ``conform`` and returns a :class:`Compiled`
project. Times are in seconds and lengths are in canvas pixels.
"""

from __future__ import annotations

import json
import os
import threading
from collections import abc
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any, Literal, cast

from . import _native
from . import client as _client
from ._text import UserTextError, read_user_text
from .diagnostics import Report, document_kind, document_text, options_json
from .errors import Alpha2ComposeError

if TYPE_CHECKING:
    from .compose_types import (
        Align,
        CaptionStyle,
        Cue,
        FileKind,
        Fit,
        GridLength,
        LoudnessTarget,
        Node,
        SpeakerLook,
        SpeedPoint,
        TextRole,
        VideoSpec,
    )
    from .types import Extrapolation, Rgba, TextShadow, TextStroke

PathLike = str | os.PathLike[str]

__all__ = [
    "COMPOSE_VERSION",
    "TEMPLATES",
    "THEMES",
    "Adjustment",
    "Audio",
    "Box",
    "CaptionedVideo",
    "Captions",
    "Color",
    "ComparisonGrid",
    "Compiled",
    "Counter",
    "Crossfade",
    "Effect",
    "EndCard",
    "Fade",
    "Generator",
    "Grid",
    "Group",
    "Item",
    "Keys",
    "Layout",
    "Logo",
    "LowerThird",
    "Mask",
    "Matte",
    "Media",
    "MusicBed",
    "Ramp",
    "Raw",
    "Reframe",
    "Reveal",
    "Rise",
    "Scale",
    "Sequence",
    "Shape",
    "Slide",
    "Slideshow",
    "Stack",
    "Text",
    "ThemeColor",
    "Title",
    "TitleCard",
    "Transition",
    "Video",
    "bind",
    "compile",
    "data_schema",
    "diagnose",
    "gather_facts",
    "lint",
    "requirements",
]

COMPOSE_VERSION: int = _native.COMPOSE_VERSION
"""The compose spec version this build reads."""

THEMES: tuple[str, ...] = tuple(_native.COMPOSE_THEMES)
"""The built-in theme names."""


def _plain(value: Any) -> Any:
    if isinstance(value, os.PathLike):
        return os.fspath(value)
    if isinstance(value, Mapping):
        return {key: _plain(item) for key, item in value.items() if item is not None}
    if isinstance(value, (list, tuple)):
        return [_plain(item) for item in value]
    return value


def _node(node_type: str, /, **fields: Any) -> Node:
    return cast("Node", _plain({"type": node_type, **fields}))


def _rename_loop(fields: dict[str, Any]) -> dict[str, Any]:
    # `loop` is a keyword argument here and a field in the spec.
    if "loop_" in fields:
        fields["loop"] = fields.pop("loop_")
    return fields


def Sequence(
    children: Iterable[Node],
    *,
    transition: str | Mapping[str, Any] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """Children one after another. ``transition`` (:func:`Crossfade`, :func:`Transition`, a name,
    ``"theme"`` or ``"none"``) overlaps neighbours by its duration. Any two nodes join; one with
    an adjustment or a blend mode at the join takes only a crossfade."""
    return _node(
        "sequence",
        children=list(children),
        transition=transition,
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
    )


def Stack(
    children: Iterable[Node],
    *,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    stagger: float | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
) -> Node:
    """Children over each other, each over the ones before, each from its own ``at``. With
    ``stagger`` seconds, ``enter`` and ``exit`` move each child, child ``i`` entering
    ``i * stagger`` after its start."""
    return _node(
        "stack",
        children=list(children),
        enter=enter,
        exit=exit,
        stagger=stagger,
        id=id,
        at=at,
        duration=duration,
        inset=inset,
    )


def Group(
    children: Iterable[Node],
    *,
    opacity: float | Mapping[str, Any] | None = None,
    blend: str | None = None,
    effects: abc.Sequence[Mapping[str, Any]] | None = None,
    transform: Mapping[str, Any] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
) -> Node:
    """Children drawn together into one picture that then takes ``opacity``, ``blend``,
    ``effects`` (:func:`Effect`) and ``transform`` (``position``, ``scale``, ``rotation``,
    ``anchor``) as one layer. A video in it plays over the group's whole time."""
    return _node(
        "group",
        children=list(children),
        opacity=opacity,
        blend=blend,
        effects=None if effects is None else [dict(effect) for effect in effects],
        transform=None if transform is None else dict(transform),
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
        inset=inset,
    )


def Adjustment(
    effects: abc.Sequence[Mapping[str, Any]] | None = None,
    *,
    opacity: float | Mapping[str, Any] | None = None,
    blend: str | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """An adjustment layer: ``effects`` (:func:`Effect`) apply to the picture of everything
    under it, mixed in by ``opacity`` and met with it by ``blend``. In a :func:`Group` it reaches
    only the children before it. Wrapped in a :func:`Mask` it applies inside the outlines; it
    takes no :func:`Matte`."""
    return _node(
        "adjustment",
        effects=None if effects is None else [dict(effect) for effect in effects],
        opacity=opacity,
        blend=blend,
        id=id,
        at=at,
        duration=duration,
    )


def Shape(
    shapes: Iterable[Mapping[str, Any]],
    *,
    fill: str | Mapping[str, Any] | None = None,
    stroke: Mapping[str, Any] | None = None,
    trim: Mapping[str, Any] | None = None,
    opacity: float | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
) -> Node:
    """Outlines (``{"shape": "rect" | "ellipse" | "circle" | "polygon" | "star" | "path",
    ...}``) in the node's unit square, filled and stroked as one path. Paints are colors,
    theme colors (:func:`ThemeColor`) or gradients; without fill or stroke it fills with the
    theme's accent."""
    return _node(
        "shape",
        shapes=[dict(shape) for shape in shapes],
        fill=fill if fill is None or isinstance(fill, str) else dict(fill),
        stroke=None if stroke is None else dict(stroke),
        trim=None if trim is None else dict(trim),
        opacity=opacity,
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
        inset=inset,
    )


def Matte(
    content: Node,
    by: Node,
    *,
    use: str | None = None,
    invert: bool | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
) -> Node:
    """``content`` shown where ``by``'s picture is, by its ``alpha`` (default) or ``luma``;
    ``invert`` shows it where ``by`` is not. ``by`` is never drawn itself."""
    return _node(
        "matte",
        content=content,
        by=by,
        use=use,
        invert=invert or None,
        id=id,
        at=at,
        duration=duration,
        inset=inset,
    )


def Mask(
    content: Node,
    shapes: Iterable[Mapping[str, Any]],
    *,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
) -> Node:
    """``content`` shown only inside ``shapes`` (outlines as :func:`Shape` takes, each with an
    optional ``mode``, ``feather`` and ``invert``), which stay put while the content moves."""
    return _node(
        "mask",
        content=content,
        shapes=[dict(shape) for shape in shapes],
        id=id,
        at=at,
        duration=duration,
        inset=inset,
    )


def Box(
    children: Iterable[Node],
    *,
    background: str | Mapping[str, Any] | None = None,
    border: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
    **css: Any,
) -> Node:
    """A CSS flexbox (or ``display="grid"``) box filling the node's area. ``css`` are the engine
    layout's container fields (``flex_direction="column"``, ``gap="8px"``,
    ``padding="12px 16px"``). Text, shapes, colors and boxes are laid out by it; any other child
    (a video, a group) is drawn in its place, clipped to its ``border_radius``. A child's item
    fields go with it through :func:`Item`."""
    return _node(
        "box",
        children=list(children),
        background=background
        if background is None or isinstance(background, str)
        else dict(background),
        border=None if border is None else dict(border),
        id=id,
        at=at,
        duration=duration,
        inset=inset,
        **css,
    )


def Item(node: Node, /, **item: Any) -> Node:
    """``node`` with box item fields (``flex_grow=1``, ``width="200px"``, ``aspect_ratio=1``,
    ``border_radius="12px"``) for the box it is in."""
    return cast("Node", {"box": _plain(item), "node": node})


def ThemeColor(token: str, alpha: float | None = None) -> dict[str, Any]:
    """The theme's ``text``, ``background``, ``surface``, ``panel`` or ``accent`` color, its
    opacity times ``alpha``."""
    return cast("dict[str, Any]", _plain({"$theme": token, "alpha": alpha}))


def Effect(effect: str, /, **params: Any) -> dict[str, Any]:
    """An effect for :func:`Group`: a built-in's short name (``"gaussian-blur"``) or a full id,
    with its parameters (and named image inputs, as nodes) by name."""
    return cast("dict[str, Any]", _plain({"effect": effect, **params}))


def Grid(
    children: Iterable[Node],
    *,
    columns: int | None = None,
    gap: float | None = None,
    length: GridLength | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    stagger: float | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
) -> Node:
    """Children in grid cells, row by row. ``length`` is ``shortest`` (default),
    ``longest_freeze`` or ``longest_loop``; ``stagger`` works as on :func:`Stack`."""
    return _node(
        "grid",
        children=list(children),
        columns=columns,
        gap=gap,
        length=length,
        enter=enter,
        exit=exit,
        stagger=stagger,
        id=id,
        at=at,
        duration=duration,
        inset=inset,
    )


def Media(
    path: PathLike,
    *,
    kind: FileKind | None = None,
    trim_start: float | None = None,
    trim_end: float | None = None,
    speed: float | None = None,
    speed_points: abc.Sequence[SpeedPoint] | None = None,
    preserve_pitch: bool | None = None,
    pitch_cents: float | None = None,
    loop: bool | None = None,
    reverse: bool | None = None,
    volume: float | None = None,
    muted: bool | None = None,
    opacity: float | None = None,
    fade_in: float | None = None,
    fade_out: float | None = None,
    zoom: float | Mapping[str, Any] | None = None,
    when_short: str | None = None,
    when_long: str | None = None,
    blur: float | None = None,
    fit: Fit | None = None,
    align: Align | None = None,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    motion_blur: bool | None = None,
    frame_interpolation: str | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """Video or still media node.

    - ``fit``: ``contain`` (default), ``cover``, ``fill``, or ``none``; ``zoom`` takes a scale or
      :func:`Ramp`/:func:`Keys`.
    - ``when_short`` (``freeze``, ``loop``, ``stretch``, ``blank``, ``error``) and ``when_long``
      (``trim``, ``stretch``, ``error``) control duration mismatch.
    - ``speed``, ``preserve_pitch``, ``pitch_cents`` (-2400..2400), ``speed_points`` (``{"at",
      "speed"}``), and ``reverse`` control timing/pitch. Loops require ``speed=1`` and no pitch
      shift, ``reverse``, or ``speed_points``; ``speed_points`` cannot combine with ``reverse``,
      non-1 ``speed``, or ``stretch``.
    - ``motion_blur`` averages movement over ``shutter``; ``frame_interpolation`` is ``hold``
      (default) or ``mix``.
    """
    return _node(
        "media",
        **_rename_loop(
            {
                "path": path,
                "kind": kind,
                "trim_start": trim_start,
                "trim_end": trim_end,
                "speed": speed,
                "speed_points": speed_points,
                "preserve_pitch": preserve_pitch,
                "pitch_cents": pitch_cents,
                "loop_": loop,
                "reverse": reverse,
                "volume": volume,
                "muted": muted,
                "opacity": opacity,
                "fade_in": fade_in,
                "fade_out": fade_out,
                "zoom": zoom,
                "when_short": when_short,
                "when_long": when_long,
                "blur": blur,
                "fit": fit,
                "align": align,
                "inset": inset,
                "enter": enter,
                "exit": exit,
                "motion_blur": motion_blur,
                "frame_interpolation": frame_interpolation,
                "id": id,
                "at": at,
                "duration": duration,
            }
        ),
    )


def Text(
    text: str,
    *,
    style: TextRole | None = None,
    font_size: float | None = None,
    font_family: str | None = None,
    color: str | Rgba | None = None,
    background: str | Rgba | None = None,
    strokes: abc.Sequence[TextStroke] | None = None,
    shadows: abc.Sequence[TextShadow] | None = None,
    max_lines: int | None = None,
    fit: Mapping[str, float] | None = None,
    ellipsis: bool | str | None = None,
    opacity: float | None = None,
    fade: float | None = None,
    align: Align | None = None,
    inset: float | abc.Sequence[float] | None = None,
    reveal: Mapping[str, Any] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    motion_blur: bool | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """Text in a theme style (``title``, ``subtitle``, ``body``, ``label``). It shrinks within
    ``fit`` (``{"min": px, "max": px}``) to fit its area and ``max_lines``, then lines past
    ``max_lines`` are cut and end with ``ellipsis``. ``reveal`` (:func:`Reveal`) shows it a word
    or line at a time. ``motion_blur`` draws its movement (``enter``, ``exit``) averaged over
    the video's ``shutter``."""
    return _node(
        "text",
        text=text,
        style=style,
        font_size=font_size,
        font_family=font_family,
        color=color,
        background=background,
        strokes=None if strokes is None else list(strokes),
        shadows=None if shadows is None else list(shadows),
        max_lines=max_lines,
        fit=None if fit is None else dict(fit),
        ellipsis=ellipsis,
        opacity=opacity,
        fade=fade,
        align=align,
        inset=inset,
        reveal=reveal,
        enter=enter,
        exit=exit,
        motion_blur=motion_blur,
        id=id,
        at=at,
        duration=duration,
    )


def Color(
    color: str | Rgba | None = None,
    *,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """An area painted one color (default: the theme's surface)."""
    return _node(
        "color",
        color=color,
        inset=inset,
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
    )


def Generator(
    effect: str,
    /,
    *,
    version: int | None = None,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
    **params: Any,
) -> Node:
    """An area drawn by a generator: a built-in's short name (``"fractal-noise"``) or a full id,
    with its parameters by name. A parameter is a constant, a :func:`Ramp` or :func:`Keys` over
    the node's time."""
    return _node(
        "generator",
        generator={"effect": effect, "version": version, **params},
        inset=inset,
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
    )


def Captions(
    source: PathLike | Iterable[Cue] | None = None,
    *,
    words: Iterable[Cue] | None = None,
    srt: str | None = None,
    vtt: str | None = None,
    style: CaptionStyle | None = None,
    max_chars: int | None = None,
    font_size: float | None = None,
    color: str | Rgba | None = None,
    highlight: str | Rgba | None = None,
    speakers: Mapping[str, SpeakerLook] | None = None,
    position: float | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """Timed text from a SubRip or WebVTT path or text, a list of ``{"start", "end", "text"}`` cues
    (optional ``speaker``), or word timestamps (``words``). ``style`` is ``outline`` (default),
    ``boxed``, ``bar-bottom``, ``bold-center``, ``bold``, ``karaoke`` or ``pop``; the last two
    highlight words in ``highlight`` (default: the theme accent) and need word times.
    ``speakers`` gives each speaker's ``color`` and ``position``."""
    file: PathLike | None = None
    cues: list[Cue] | None = None
    if isinstance(source, (str, os.PathLike)):
        file = source
    elif source is not None:
        cues = list(source)
    return _node(
        "captions",
        file=file,
        cues=cues,
        words=list(words) if words is not None else None,
        srt=srt,
        vtt=vtt,
        style=style,
        max_chars=max_chars,
        font_size=font_size,
        color=color,
        highlight=highlight,
        speakers=dict(speakers) if speakers is not None else None,
        position=position,
        id=id,
        at=at,
        duration=duration,
    )


def Layout(
    root: Mapping[str, Any],
    *,
    inputs: Mapping[str, Node] | None = None,
    align: Align | None = None,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """A layout generator's root box, as the project writes it
    (:class:`alpha2.types.LayoutNode`). ``inputs`` names the nodes its ``image`` boxes show."""
    return _node(
        "layout",
        root=root,
        inputs=dict(inputs) if inputs else None,
        align=align,
        inset=inset,
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
    )


def Audio(
    path: PathLike,
    *,
    trim_start: float | None = None,
    trim_end: float | None = None,
    loop: bool | None = None,
    volume: float | None = None,
    fade_in: float | None = None,
    fade_out: float | None = None,
    duck_under: str | None = None,
    duck_depth_db: float | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """A sound file. ``duck_under`` names a node (or ``"body"``) whose sound it ducks under."""
    return _node(
        "audio",
        **_rename_loop(
            {
                "path": path,
                "trim_start": trim_start,
                "trim_end": trim_end,
                "loop_": loop,
                "volume": volume,
                "fade_in": fade_in,
                "fade_out": fade_out,
                "duck_under": duck_under,
                "duck_depth_db": duck_depth_db,
                "id": id,
                "at": at,
                "duration": duration,
            }
        ),
    )


def MusicBed(
    path: PathLike,
    *,
    volume: float | None = None,
    fade_in: float | None = None,
    fade_out: float | None = None,
    duck_under: str | None = None,
    duck_depth_db: float | None = None,
    loop: bool | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """Music under the video: as long as it (looping by default), faded in (1 s) and out (2 s)
    unless told otherwise, and ducked under ``duck_under``'s sound."""
    return _node(
        "music_bed",
        **_rename_loop(
            {
                "path": path,
                "volume": volume,
                "fade_in": fade_in,
                "fade_out": fade_out,
                "duck_under": duck_under,
                "duck_depth_db": duck_depth_db,
                "loop_": loop,
                "id": id,
                "at": at,
                "duration": duration,
            }
        ),
    )


def Raw(
    *,
    sources: Iterable[Mapping[str, Any]] = (),
    tracks: Iterable[Mapping[str, Any]] = (),
    compositions: Iterable[Mapping[str, Any]] = (),
    assets: Mapping[str, PathLike] | None = None,
) -> Node:
    """Part of a project as the project writes it, at its own timeline times: an overlay only.
    ``assets`` maps its media sources' ids to their files."""
    return _node(
        "raw",
        sources=list(sources),
        tracks=list(tracks),
        compositions=list(compositions),
        assets=assets,
    )


def Slideshow(
    items: Iterable[PathLike | Node],
    *,
    seconds: float | None = None,
    fit_to: PathLike | None = None,
    transition: str | Mapping[str, Any] | None = None,
    ken_burns: float | None = None,
    fit: Fit | None = None,
    id: str | None = None,
    at: float | None = None,
) -> Node:
    """Stills or clips in turn, ``seconds`` each (transitions included), or sharing out
    ``fit_to``'s length. ``ken_burns`` zooms each in to that multiple; ``transition`` defaults
    to the theme's."""
    return _node(
        "slideshow",
        items=list(items),
        seconds=seconds,
        fit_to=fit_to,
        transition=transition,
        ken_burns=ken_burns,
        fit=fit,
        id=id,
        at=at,
    )


def CaptionedVideo(
    video: PathLike | Node,
    captions: Node,
    *,
    fit: Fit | None = None,
    id: str | None = None,
    at: float | None = None,
) -> Node:
    """A video (``cover`` by default) under :func:`Captions`."""
    body = dict(captions)
    if body.pop("type", "captions") != "captions":
        raise ValueError("captions must be a Captions node")
    return _node("captioned_video", video=video, captions=body, fit=fit, id=id, at=at)


def _title(
    kind: str,
    text: str,
    subtitle: str | None,
    align: Align | None,
    fade: float | None,
    background: str | Rgba | None,
    placement: Mapping[str, Any],
) -> Node:
    return _node(
        kind,
        text=text,
        subtitle=subtitle,
        align=align,
        fade=fade,
        background=background,
        **placement,
    )


def Title(
    text: str,
    *,
    subtitle: str | None = None,
    align: Align | None = None,
    fade: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """A title, and a subtitle under it, over what is under them; ``inset`` keeps
    pixels clear around them."""
    return _title(
        "title",
        text,
        subtitle,
        align,
        fade,
        None,
        {
            "inset": inset,
            "enter": enter,
            "exit": exit,
            "id": id,
            "at": at,
            "duration": duration,
        },
    )


def TitleCard(
    text: str,
    *,
    subtitle: str | None = None,
    align: Align | None = None,
    fade: float | None = None,
    background: str | Rgba | None = None,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """A title on the theme's surface (or ``background``); ``inset`` keeps pixels clear
    around the card."""
    return _title(
        "title_card",
        text,
        subtitle,
        align,
        fade,
        background,
        {
            "inset": inset,
            "enter": enter,
            "exit": exit,
            "id": id,
            "at": at,
            "duration": duration,
        },
    )


def LowerThird(
    text: str,
    *,
    subtitle: str | None = None,
    fade: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """A name, and a role under it, in the lower left; ``inset`` keeps pixels clear around them."""
    return _node(
        "lower_third",
        text=text,
        subtitle=subtitle,
        fade=fade,
        inset=inset,
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
    )


def EndCard(
    text: str,
    *,
    subtitle: str | None = None,
    logo: PathLike | None = None,
    background: str | Rgba | None = None,
    fade: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """A closing card: a logo, a title and a subtitle on the theme's surface; ``inset``
    keeps pixels clear around the card."""
    return _node(
        "end_card",
        text=text,
        subtitle=subtitle,
        logo=logo,
        background=background,
        fade=fade,
        inset=inset,
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
    )


def ComparisonGrid(
    items: Iterable[PathLike | Mapping[str, Any]],
    *,
    columns: int | None = None,
    gap: float | None = None,
    length: GridLength | None = None,
    audio_from: int | None = None,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """Clips side by side: each a path, or ``{"path", "label", "audio"}`` to label its cell or
    hear it. ``audio_from`` hears the item at that index; ``inset`` keeps pixels clear around the
    grid."""
    cells: list[dict[str, Any]] = [
        dict(item) if isinstance(item, Mapping) else {"path": os.fspath(item)} for item in items
    ]
    if audio_from is not None:
        if not 0 <= audio_from < len(cells):
            raise ValueError(f"audio_from: there is no item {audio_from}")
        cells[audio_from]["audio"] = True
    return _node(
        "comparison_grid",
        items=cells,
        columns=columns,
        gap=gap,
        length=length,
        inset=inset,
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
    )


def Reframe(
    video: PathLike,
    *,
    blur: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """A video whole in its area over a blurred copy of itself that covers it. ``blur`` is the
    copy's blur radius as a fraction of its shorter side (default 0.05); ``inset`` keeps
    pixels clear around it."""
    return _node(
        "reframe",
        video=video,
        blur=blur,
        inset=inset,
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
    )


def Logo(
    path: PathLike,
    *,
    corner: Align | None = None,
    size: float | None = None,
    margin: float | None = None,
    opacity: float | None = None,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """A picture in a corner (default ``top-right``), in a square box ``size`` (default 0.15) of
    the canvas's shorter side, ``margin`` (default the theme's) from the edges
    of its area, which ``inset`` makes smaller."""
    return _node(
        "logo",
        path=path,
        corner=corner,
        size=size,
        margin=margin,
        opacity=opacity,
        inset=inset,
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
    )


def Counter(
    start: float,
    end: float,
    *,
    count_duration: float | None = None,
    easing: str | Mapping[str, Any] | None = None,
    decimals: int | None = None,
    thousands: str | None = None,
    point: str | None = None,
    prefix: str | None = None,
    suffix: str | None = None,
    style: TextRole | None = None,
    font_size: float | None = None,
    font_family: str | None = None,
    color: str | Rgba | None = None,
    strokes: abc.Sequence[TextStroke] | None = None,
    shadows: abc.Sequence[TextShadow] | None = None,
    opacity: float | None = None,
    align: Align | None = None,
    inset: float | abc.Sequence[float] | None = None,
    enter: Mapping[str, Any] | None = None,
    exit: Mapping[str, Any] | None = None,
    id: str | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> Node:
    """A number counting from ``start`` to ``end`` over ``count_duration`` seconds (default: the
    node's length), changing on the frame grid and written with ``decimals``, a ``thousands``
    separator, a decimal ``point``, a ``prefix`` and a ``suffix``. Text style defaults to
    ``title``."""
    number_format = _plain(
        {
            "decimals": decimals,
            "thousands": thousands,
            "point": point,
            "prefix": prefix,
            "suffix": suffix,
        }
    )
    return _node(
        "counter",
        start=start,
        end=end,
        count_duration=count_duration,
        easing=easing,
        format=number_format or None,
        style=style,
        font_size=font_size,
        font_family=font_family,
        color=color,
        strokes=None if strokes is None else list(strokes),
        shadows=None if shadows is None else list(shadows),
        opacity=opacity,
        align=align,
        inset=inset,
        enter=enter,
        exit=exit,
        id=id,
        at=at,
        duration=duration,
    )


def _motion(kind: str, /, **fields: Any) -> dict[str, Any]:
    return cast("dict[str, Any]", _plain({"type": kind, **fields}))


def Fade(
    duration: float | None = None, *, easing: str | Mapping[str, Any] | None = None
) -> dict[str, Any]:
    """A fade, for a node's ``enter`` or ``exit``: ``duration`` seconds (default: the theme's
    fade) along ``easing`` (a CSS name such as ``"ease-out"``, or an easing; default linear)."""
    return _motion("fade", duration=duration, easing=easing)


def Rise(
    duration: float | None = None,
    *,
    distance: float | None = None,
    fade: bool | None = None,
    easing: str | Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    """A slide up by ``distance`` pixels (default: the theme's margin) that also fades unless
    ``fade`` is false; an exit keeps rising out."""
    return _motion("rise", duration=duration, distance=distance, fade=fade, easing=easing)


def Slide(
    direction: str,
    duration: float | None = None,
    *,
    distance: float | None = None,
    fade: bool | None = None,
    easing: str | Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    """A slide toward ``direction`` (``up``, ``down``, ``left``, ``right``): an entrance arrives
    from the opposite side, an exit leaves that way."""
    return _motion(
        "slide",
        direction=direction,
        duration=duration,
        distance=distance,
        fade=fade,
        easing=easing,
    )


def Scale(
    duration: float | None = None,
    *,
    size: float | None = None,
    fade: bool | None = None,
    easing: str | Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    """A change of size about the node's own anchor: an entrance grows from ``size`` times its
    own (default 0), an exit shrinks to it."""
    return _motion("scale", duration=duration, size=size, fade=fade, easing=easing)


def Ramp(
    from_: Any,
    to: Any,
    *,
    ease: str | Mapping[str, Any] | None = None,
    at: float | None = None,
    duration: float | None = None,
) -> dict[str, Any]:
    """A value changing from ``from_`` to ``to``, starting ``at`` seconds into its node and lasting
    ``duration`` (default: to the node's end), along ``ease`` (default linear)."""
    return cast(
        "dict[str, Any]",
        _plain({"from": from_, "to": to, "ease": ease, "at": at, "duration": duration}),
    )


def Keys(
    *keys: tuple[float, Any] | tuple[float, Any, str | Mapping[str, Any]],
    before: Extrapolation | None = None,
    after: Extrapolation | None = None,
) -> dict[str, Any]:
    """A value through keys ``(seconds, value)`` or ``(seconds, value, ease)``, in increasing
    time; each ``ease`` curves the change to the next key. ``before`` and ``after`` say what it
    does before the first key and after the last: ``"hold"`` (the default), ``"linear"``,
    ``"repeat"``, ``"repeat_offset"`` or ``"ping_pong"``."""
    listed = [{"t": key[0], "v": key[1], "ease": key[2] if len(key) > 2 else None} for key in keys]
    return cast("dict[str, Any]", _plain({"keys": listed, "before": before, "after": after}))


def Reveal(
    by: str,
    *,
    kind: str | None = None,
    stagger: float | None = None,
    duration: float | None = None,
    distance: float | None = None,
    easing: str | Mapping[str, Any] | None = None,
    order: str | None = None,
    seed: int | None = None,
) -> dict[str, Any]:
    """A :func:`Text` ``reveal`` by ``character``, ``word`` or ``line``: each unit fades in
    (``kind="rise"`` also moves it up ``distance`` pixels) over ``duration`` seconds along
    ``easing``, ``stagger`` seconds after the one before. ``order`` is ``forward``, ``reverse``,
    ``from_center``, ``from_edges`` or ``random`` (drawn from ``seed``)."""
    return cast(
        "dict[str, Any]",
        _plain(
            {
                "by": by,
                "type": kind,
                "stagger": stagger,
                "duration": duration,
                "distance": distance,
                "easing": easing,
                "order": order,
                "seed": seed,
            }
        ),
    )


def Crossfade(duration: float) -> dict[str, Any]:
    """A crossfade of ``duration`` seconds."""
    return {"type": "crossfade", "duration": duration}


def Transition(
    kind: str,
    duration: float,
    *,
    easing: Mapping[str, Any] | None = None,
    params: Mapping[str, Any] | None = None,
    version: int | None = None,
) -> dict[str, Any]:
    """A built-in transition by its short name (``wipe-left``, ``circle-open``, ...) or a full
    effect id, over ``duration`` seconds."""
    return cast(
        "dict[str, Any]",
        _plain(
            {
                "type": kind,
                "duration": duration,
                "easing": easing,
                "params": params,
                "version": version,
            }
        ),
    )


@dataclass(frozen=True)
class Compiled:
    """A compiled spec. :func:`alpha2.export` accepts it as a project, with its ``assets``, and with
    ``fonts`` and ``loudness`` as defaults. ``project`` is a plain ``dict``."""

    project: dict[str, Any]
    """The project document."""
    assets: dict[str, str]
    """Each media source's file, by source id."""
    loudness: _client.LoudnessTarget | None = None
    """The loudness the spec asks an export to normalize to."""
    fonts: list[str] = field(default_factory=list)
    """The font files text was measured with, for the export to draw with."""
    warnings: list[str] = field(default_factory=list)
    """What the compiler did not do as asked, and why."""

    def export_options(self) -> dict[str, Any]:
        """The export options it carries: ``assets``, ``fonts`` and ``loudness``."""
        options: dict[str, Any] = {"assets": dict(self.assets), "fonts": list(self.fonts)}
        if self.loudness is not None:
            options["loudness"] = dict(self.loudness)
        return options


def _compose_error(error: ValueError) -> Alpha2ComposeError:
    if len(error.args) == 3:
        message, path, problem = error.args
        return Alpha2ComposeError(message, path, problem)
    return Alpha2ComposeError(str(error), "spec", str(error))


def requirements(spec: Mapping[str, Any] | Video) -> dict[str, Any]:
    try:
        return cast("dict[str, Any]", json.loads(_native.compose_requirements(_spec_json(spec))))
    except ValueError as error:
        raise _compose_error(error) from None


def _spec_json(spec: Mapping[str, Any] | Video) -> str:
    document = spec.spec if isinstance(spec, Video) else _plain(spec)
    return json.dumps(document, ensure_ascii=False, allow_nan=False)


def _media_facts(fingerprint: Mapping[str, Any]) -> dict[str, Any]:
    try:
        facts = _native.compose_media_facts(json.dumps(_plain(fingerprint)))
    except ValueError as error:
        raise _compose_error(error) from None
    return cast("dict[str, Any]", json.loads(facts))


def gather_facts(
    spec: Mapping[str, Any] | Video,
    *,
    known: Mapping[str, Any] | None = None,
    client: _client.HostClient | None = None,
    cancel: threading.Event | None = None,
) -> dict[str, Any]:
    """Facts about ``spec``'s files not already in ``known``: media via the host's ``conform`` (no
    GPU), caption files read as UTF-8, at most ``MAX_PROJECT_JSON_BYTES`` each.

    Raises :class:`~alpha2.Alpha2ComposeError` for a file the host cannot read or a caption file
    that is not text or is too long, and :class:`~alpha2.Alpha2AbortError` once ``cancel`` is set.
    """
    facts: dict[str, Any] = {
        "media": dict((known or {}).get("media", {})),
        "texts": dict((known or {}).get("texts", {})),
    }
    needed = requirements(spec)
    media = [entry for entry in needed["media"] if entry["path"] not in facts["media"]]
    if media:
        tracks: dict[str, list[dict[str, Any]]] = {"video": [], "audio": []}
        sources = []
        for index, entry in enumerate(media):
            source_id = f"m{index}"
            sources.append({"id": source_id, "kind": entry["kind"], "locator": entry["path"]})
            lane = tracks["audio" if entry["kind"] == "audio" else "video"]
            tick = len(lane)
            lane.append(
                {
                    "id": f"c{index}",
                    "source_id": source_id,
                    "timeline_range": {"start": tick, "end": tick + 1},
                    "source_range": {"start": 0, "end": 1},
                }
            )
        probe = {
            "schema_version": _native.SCHEMA_VERSION,
            "id": "compose-facts",
            "name": "compose facts",
            "settings": {
                "width": 16,
                "height": 16,
                "frame_rate": {"num": 30, "den": 1},
                "sample_rate": 48000,
            },
            "sources": sources,
            "timeline": {
                "tracks": [
                    {"id": kind, "name": kind, "kind": kind, "clips": clips}
                    for kind, clips in tracks.items()
                    if clips
                ]
            },
        }
        assets = {source["id"]: source["locator"] for source in sources}
        conform = client.conform if client is not None else _client.conform
        answer = conform(probe, assets=assets, cancel=cancel)
        found = {entry["source_id"]: entry["original"] for entry in answer["catalog"]["assets"]}
        for source in sources:
            path = source["locator"]
            original = found.get(source["id"], {"state": "offline"})
            if original.get("state") != "online":
                reason = original.get("reason") or "no such file"
                raise Alpha2ComposeError(
                    f'facts: cannot read "{path}": {reason}', "facts", f'cannot read "{path}"'
                )
            facts["media"][path] = _media_facts(original["fingerprint"])
    for path in needed["texts"]:
        if path not in facts["texts"]:
            try:
                # Normalize line ends so CRLF files compile the same.
                text = read_user_text(path, "text file", _native.MAX_PROJECT_JSON_BYTES)
                facts["texts"][path] = text.replace("\r\n", "\n").replace("\r", "\n")
            except UserTextError as error:
                raise Alpha2ComposeError(
                    f"facts.texts: {error}", "facts.texts", str(error)
                ) from None
            except OSError as error:
                raise Alpha2ComposeError(
                    f'facts.texts: cannot read "{path}": {error}',
                    "facts.texts",
                    f'cannot read "{path}"',
                ) from None
    return facts


TEMPLATES: tuple[dict[str, Any], ...] = tuple(json.loads(_native.COMPOSE_TEMPLATES))
"""The 1st-party ``alpha2/`` templates; any spec may name them as node types."""


def bind(
    template: Mapping[str, Any],
    data: Mapping[str, Any] | None = None,
    *,
    theme: str | Mapping[str, Any] | None = None,
    templates: abc.Sequence[Mapping[str, Any]] = (),
) -> dict[str, Any]:
    """Binds ``template`` to ``data``, replacing its parameters and expanding its ``owner/name``
    template nodes, those in the data too (from ``templates`` and :data:`TEMPLATES`), into a
    plain spec (or node). ``theme`` replaces a video template's theme. A spec without a ``template``
    header only has its template nodes expanded.

    Raises :class:`~alpha2.Alpha2ComposeError` naming where the template or data does not bind.
    """
    options = {"templates": [_plain(entry) for entry in templates]}
    if theme is not None:
        options["theme"] = _plain(theme)
    try:
        bound = _native.compose_bind(
            json.dumps(_plain(template), ensure_ascii=False, allow_nan=False),
            json.dumps(_plain(data or {}), ensure_ascii=False, allow_nan=False),
            json.dumps(options, ensure_ascii=False, allow_nan=False),
        )
    except ValueError as error:
        raise _compose_error(error) from None
    return cast("dict[str, Any]", json.loads(bound))


def data_schema(template: Mapping[str, Any]) -> dict[str, Any]:
    """The JSON Schema of the data a form, an API or a model fills in for ``template``.

    Raises :class:`~alpha2.Alpha2ComposeError` for a template that does not parse.
    """
    try:
        schema = _native.compose_data_schema(json.dumps(_plain(template), ensure_ascii=False))
    except ValueError as error:
        raise _compose_error(error) from None
    return cast("dict[str, Any]", json.loads(schema))


def lint(
    template: Mapping[str, Any],
    data: Mapping[str, Any] | None = None,
    *,
    templates: abc.Sequence[Mapping[str, Any]] = (),
) -> list[dict[str, Any]]:
    """``template``'s problems as diagnostics (``{code, severity, level, path, message, help,
    fixes, ...}``, codes ``template.*``). It flags unknown or unused parameters, and literal files,
    colors and words a template takes from its data and theme. It also checks that it binds (to
    ``data``, or to sample data) into a spec that parses."""
    issues = _native.compose_lint(
        json.dumps(_plain(template), ensure_ascii=False),
        "" if data is None else json.dumps(_plain(data), ensure_ascii=False),
        json.dumps({"templates": [_plain(entry) for entry in templates]}, ensure_ascii=False),
    )
    return cast("list[dict[str, Any]]", json.loads(issues))


def diagnose(
    document: Mapping[str, Any] | Video | str,
    *,
    kind: Literal["spec", "template"] | None = None,
    fix: bool = False,
    text: bool = False,
    excerpt: bool = False,
    limit: int | None = None,
    facts: Mapping[str, Any] | None = None,
    fonts: abc.Sequence[PathLike] | None = None,
    templates: abc.Sequence[Mapping[str, Any]] = (),
    theme: str | Mapping[str, Any] | None = None,
    data: Mapping[str, Any] | None = None,
) -> Report:
    """Diagnose syntax, schema, binding, and compile errors in a spec or template.

    - ``document``: mapping, :class:`Video`, or JSON string.
    - ``kind``: ``template`` if a ``template`` header is present, else ``spec``.
    - Spec options: ``facts`` (:func:`gather_facts`), ``fonts``, ``templates``, ``theme``.
    - Template options: ``data`` (defaults to sample data), ``templates``.
    - Raises ``ValueError`` for mismatched kind options and :class:`~alpha2.Alpha2ComposeError`
      on engine errors.
    """
    source = document_text(document.spec if isinstance(document, Video) else _plain(document))
    if kind is None:
        kind = "template" if document_kind(source) == "template" else "spec"
    plain_templates = [_plain(entry) for entry in templates]
    if kind == "spec":
        if data is not None:
            raise ValueError("data binds a template; a spec takes facts, fonts and theme")
        extra: dict[str, Any] = {
            "facts": None if facts is None else _plain(facts),
            "templates": plain_templates or None,
            "theme": None if theme is None else _plain(theme),
        }
    else:
        if facts is not None or fonts or theme is not None:
            raise ValueError("facts, fonts and theme are a spec's; a template takes data")
        extra = {
            "data": None if data is None else _plain(data),
            "templates": plain_templates or None,
        }
    options = options_json(fix=fix, text=text, excerpt=excerpt, limit=limit, **extra)
    font_bytes = [Path(os.fspath(font)).read_bytes() for font in fonts or ()]
    try:
        report = _native.compose_diagnose(kind, source, options, font_bytes)
    except ValueError as error:
        raise _compose_error(error) from None
    return cast("Report", json.loads(report))


def compile(  # noqa: A001 - the module's verb, as `re.compile`
    spec: Mapping[str, Any] | Video,
    *,
    facts: Mapping[str, Any] | None = None,
    fonts: abc.Sequence[PathLike] | None = None,
    client: _client.HostClient | None = None,
    templates: abc.Sequence[Mapping[str, Any]] = (),
    cancel: threading.Event | None = None,
) -> Compiled:
    """Compile ``spec`` into a :class:`Compiled` project.

    - ``facts``: pre-gathered media/text facts; missing entries are fetched via
      :func:`gather_facts`.
    - ``fonts``: font paths used for layout measurement and forwarded via :attr:`Compiled.fonts`.
    - ``templates``: extra ``owner/name`` templates alongside :data:`TEMPLATES` (bind first with
      :func:`bind`).
    - ``cancel``: stops the fetching of facts with :class:`~alpha2.Alpha2AbortError`.
    - Raises :class:`~alpha2.Alpha2ComposeError` if compilation fails.
    """
    if templates:
        spec = bind(json.loads(_spec_json(spec)), templates=templates)
    document = _spec_json(spec)
    gathered = gather_facts(json.loads(document), known=facts, client=client, cancel=cancel)
    font_paths = [os.fspath(font) for font in fonts or ()]
    font_bytes = [Path(font).read_bytes() for font in font_paths]
    try:
        result = json.loads(_native.compose(document, json.dumps(gathered), font_bytes))
    except ValueError as error:
        raise _compose_error(error) from None
    return Compiled(
        project=result["project"],
        assets=result["assets"],
        loudness=result.get("loudness"),
        fonts=font_paths,
        warnings=result["warnings"],
    )


class Video:
    """Compose spec holding ``body``, ``overlays``, and ``audio`` (plain dict in :attr:`spec`).

    - ``canvas``: preset (``1080p`` default, ``4k``, ``720p``, ``vertical``, ``square``,
      ``portrait``) or ``{"preset", "width", "height", "frame_rate", "background"}``.
    - ``theme``: built-in name (:data:`THEMES`) or theme dict.
    - ``loudness``: target LUFS (at -1 dBTP) or ``{"target_lufs", "true_peak_ceiling_dbtp"}``.
    - ``shutter``: ``{"angle_degrees", "phase_degrees", "samples"}`` for ``motion_blur`` nodes
      (default 180 degrees centered, 16 samples).
    """

    def __init__(
        self,
        body: Node,
        *,
        canvas: str | Mapping[str, Any] | None = None,
        theme: str | Mapping[str, Any] | None = None,
        overlays: Iterable[Node] = (),
        audio: Node | Iterable[Node] = (),
        duration: float | None = None,
        loudness: float | LoudnessTarget | None = None,
        shutter: Mapping[str, Any] | None = None,
        name: str | None = None,
    ) -> None:
        audio_nodes = [audio] if isinstance(audio, Mapping) else list(audio)
        self.spec: VideoSpec = cast(
            "VideoSpec",
            _plain(
                {
                    "compose_version": COMPOSE_VERSION,
                    "name": name,
                    "canvas": canvas,
                    "theme": theme,
                    "body": body,
                    "overlays": list(overlays) or None,
                    "audio": audio_nodes or None,
                    "duration": duration,
                    "loudness": loudness,
                    "shutter": None if shutter is None else dict(shutter),
                }
            ),
        )

    def requirements(self) -> dict[str, Any]:
        """The files the spec names (:func:`requirements`)."""
        return requirements(self)

    def compile(
        self,
        *,
        facts: Mapping[str, Any] | None = None,
        fonts: abc.Sequence[PathLike] | None = None,
        client: _client.HostClient | None = None,
        cancel: threading.Event | None = None,
    ) -> Compiled:
        """The spec compiled (:func:`compile`)."""
        return compile(self, facts=facts, fonts=fonts, client=client, cancel=cancel)

    def to_json(self) -> str:
        """The spec as JSON text, as every alpha2 binding reads it."""
        return _spec_json(self)
