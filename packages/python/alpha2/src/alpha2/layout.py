"""Layout generators: boxes laid out by CSS flexbox or grid around their text and shapes::

    from alpha2.layout import box, layout, text

    card = layout(
        box(
            text("Hello", font_size="40px", line_height=1.4),
            padding="12px 20px",
            background="#1e2230",
            border_radius="16px",
            justify_content="center",
            align_items="center",
        )
    )

Props are the document's field names. Plain values become constants, a ``(top, right, bottom,
left)`` tuple the sides object, an ``(x, y)`` tuple a vector, and one number ``scale`` both axes.
A length number is a fraction of the picture's shorter side, ``"12px"`` is project canvas pixels,
and ``"50%"`` is a percent of the parent's content box. Strings are not parsed here;
:func:`alpha2.validate_project` reports invalid ones with the engine's message.

Text style (``font_family``, ``font_size``, ``font_weight``, ``font_synthesis_weight``, ``fill``,
``line_height``, ``letter_spacing``, ``text_align``, ``strokes``, ``shadows``) may be set on any
box and is inherited. Keyframes in a layout are keyed in picture time (see :func:`alpha2.key`).
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from typing import TYPE_CHECKING, Any, TypedDict, Unpack, cast

from .values import is_animated, map_values

if TYPE_CHECKING:
    from .types import (
        AlignContent,
        AlignItems,
        ClipBlendMode,
        Display,
        FlexDirection,
        FlexWrap,
        FontSynthesis,
        GeneratorLayout,
        GridAutoFlow,
        JustifyContent,
        Keyframed,
        LayoutClipPath,
        LayoutNode,
        ObjectFit,
        Overflow,
        Paint,
        Position,
        ShapeItem,
        TextAlign,
        TextShadow,
        TextStroke,
        Vec2,
    )

__all__ = ["BoxProps", "ImageProps", "ItemProps", "box", "image", "layout", "shape", "text"]

Size = float | str
"""A fraction of the picture's shorter side, or ``"12px"``."""

Length = float | str
"""A :data:`Size`, or ``"50%"`` of the parent's content box."""

Sides = float | str | tuple[Size, Size, Size, Size] | Mapping[str, Size]
"""One size for every side, the CSS shorthand (``"8px 16px"``), ``(top, right, bottom, left)``,
or the sides object (missing sides 0)."""

Offset = str | tuple[Size, Size] | Mapping[str, Size]
"""The CSS ``translate`` string (``"10px 20px"``), ``(x, y)``, or ``{"x", "y"}``."""


class Border(TypedDict):
    width: Size | Keyframed[Size]
    paint: Paint | Keyframed[Paint]


class Inset(TypedDict, total=False):
    left: Length | Keyframed[Length]
    top: Length | Keyframed[Length]
    right: Length | Keyframed[Length]
    bottom: Length | Keyframed[Length]


class ItemProps(TypedDict, total=False):
    """The fields of any box: its text style, its box and its place in its parent."""

    font_family: str
    font_size: Size | Keyframed[Size]
    font_weight: int
    font_synthesis_weight: FontSynthesis
    fill: Paint | Keyframed[Paint]
    line_height: float
    letter_spacing: float
    text_align: TextAlign
    strokes: list[TextStroke]
    shadows: list[TextShadow]
    padding: Sides | Keyframed[Any]
    background: Paint | Keyframed[Paint]
    border: Border
    border_radius: Size | Keyframed[Size]
    overflow: Overflow
    width: Length | Keyframed[Length]
    height: Length | Keyframed[Length]
    min_width: Length | Keyframed[Length]
    min_height: Length | Keyframed[Length]
    max_width: Length | Keyframed[Length]
    max_height: Length | Keyframed[Length]
    aspect_ratio: float
    margin: Sides | Keyframed[Any]
    flex_grow: float | Keyframed[float]
    flex_shrink: float | Keyframed[float]
    flex_basis: Length | Keyframed[Length]
    align_self: AlignItems
    justify_self: AlignItems
    grid_column: int | str
    grid_row: int | str
    position: Position
    inset: Inset
    opacity: float | Keyframed[float]
    translate: Offset | Keyframed[Any]
    scale: float | tuple[float, float] | Vec2 | Keyframed[Any]
    rotation_degrees: float | Keyframed[float]
    blend_mode: ClipBlendMode
    clip_path: LayoutClipPath


class BoxProps(ItemProps, total=False):
    """A container's fields besides :class:`ItemProps`: how it lays its children out."""

    display: Display
    flex_direction: FlexDirection
    flex_wrap: FlexWrap
    grid_template_columns: str
    grid_template_rows: str
    grid_auto_columns: str
    grid_auto_rows: str
    grid_auto_flow: GridAutoFlow
    gap: Size | Keyframed[Size]
    row_gap: Size | Keyframed[Size]
    column_gap: Size | Keyframed[Size]
    justify_content: JustifyContent
    align_items: AlignItems
    align_content: AlignContent
    justify_items: AlignItems


class ImageProps(ItemProps, total=False):
    """An :func:`image` box's picture fields besides :class:`ItemProps`: CSS ``object-fit`` and
    ``object-position``, written as the image's ``fit`` and ``position``."""

    object_fit: ObjectFit
    object_position: tuple[float, float] | Vec2 | Keyframed[Vec2]


def layout(root: LayoutNode) -> GeneratorLayout:
    """A layout generator whose root is ``root``: the whole picture."""
    return {"type": "layout", "root": root}


def box(*children: LayoutNode, **props: Unpack[BoxProps]) -> LayoutNode:
    """A box: a container holding ``children``, or empty without them (a spacer, a decoration)."""
    fields = _fields(props)
    if children:
        fields["children"] = list(children)
    return cast("LayoutNode", fields)


def text(content: str | Keyframed[str], **props: Unpack[ItemProps]) -> LayoutNode:
    """A box holding one paragraph of text, wrapped at its content width and drawn in the style it
    sets or inherits; ``\\n`` starts a line.

    ``content`` may be keyframes of strings (:func:`alpha2.keyframes`). Text can only hold, so a
    ``linear`` key is written as ``hold`` and other interpolations raise ``ValueError``.
    """
    fields = _fields(props)
    fields["text"] = _held(content)
    return cast("LayoutNode", fields)


def shape(items: Sequence[ShapeItem], **props: Unpack[ItemProps]) -> LayoutNode:
    """A box holding shapes (:mod:`alpha2.shapes`) drawn on its content box. It has no intrinsic
    size: give it ``width`` and ``height``, an ``aspect_ratio``, or ``flex_grow``."""
    if isinstance(items, Mapping):
        items = cast("Sequence[ShapeItem]", items.get("items", []))
    fields = _fields(props)
    fields["shape"] = {"items": list(items)}
    return cast("LayoutNode", fields)


def image(input: str, **props: Unpack[ImageProps]) -> LayoutNode:
    """A box showing ``input``, a picture its layout's generator node names in ``inputs``, sized
    as CSS sizes a replaced element. ``position`` stays the box's CSS ``position``."""
    fit = props.pop("object_fit", None)
    where = props.pop("object_position", None)
    picture: dict[str, Any] = {"input": input}
    if fit is not None:
        picture["fit"] = fit
    if where is not None:
        picture["position"] = map_values(where, _offset)
    fields = _fields(props)
    fields["image"] = picture
    return cast("LayoutNode", fields)


def _held(content: Any) -> Any:
    if not is_animated(content) or content["mode"] == "constant":
        return map_values(content, lambda value: value)
    frames = []
    for frame in content["keyframes"]:
        kind = frame.get("interpolation", {}).get("type")
        if kind not in ("hold", "linear"):
            raise ValueError(f"text only holds between keyframes, not a {kind} interpolation")
        frames.append({**frame, "interpolation": {"type": "hold"}})
    return {**content, "keyframes": frames}


def _sides(value: Any) -> Any:
    if isinstance(value, (tuple, list)):
        if len(value) != 4:
            raise ValueError(f"sides are (top, right, bottom, left), not {value!r}")
        top, right, bottom, left = value
        return {"top": top, "right": right, "bottom": bottom, "left": left}
    return value


def _offset(value: Any) -> Any:
    if isinstance(value, (tuple, list)):
        if len(value) != 2:
            raise ValueError(f"an offset is (x, y), not {value!r}")
        x, y = value
        return {"x": x, "y": y}
    return value


def _scale(value: Any) -> Any:
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return {"x": value, "y": value}
    return _offset(value)


def _same(value: Any) -> Any:
    return value


_ANIMATED = frozenset(
    {
        "flex_grow",
        "flex_shrink",
        "opacity",
        "rotation_degrees",
        "gap",
        "row_gap",
        "column_gap",
        "border_radius",
        "font_size",
        "background",
        "width",
        "height",
        "min_width",
        "min_height",
        "max_width",
        "max_height",
        "flex_basis",
    }
)


def _fields(props: Mapping[str, Any]) -> dict[str, Any]:
    fields: dict[str, Any] = {}
    for name, value in props.items():
        if value is None:
            continue
        if name in _ANIMATED:
            fields[name] = map_values(value, _same)
        elif name in ("padding", "margin"):
            fields[name] = map_values(value, _sides)
        elif name == "border":
            fields[name] = {
                "width": map_values(value["width"], _same),
                "paint": map_values(value["paint"], _same),
            }
        elif name == "inset":
            fields[name] = {
                side: map_values(length, _same)
                for side, length in value.items()
                if length is not None
            }
        elif name == "translate":
            fields[name] = map_values(value, _offset)
        elif name == "scale":
            fields[name] = map_values(value, _scale)
        else:
            # Written as given; the model refuses unknown fields by name.
            fields[name] = value
    return fields
