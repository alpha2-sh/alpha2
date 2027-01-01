# alpha2-extensions

Extension frame providers for alpha2: SVG, animated images, Lottie, OpenEXR, image sequences, LaTeX, and PDF.

Part of [alpha2](https://github.com/alpha2-sh/alpha2), a media engine that renders timeline projects on the GPU. `alpha2-host` reads these formats directly, and the browser runs the same code through `alpha2-extensions-web` and `alpha2-extensions-pdf-web`.

- [Documentation](https://docs.rs/alpha2-extensions)
- [Repository](https://github.com/alpha2-sh/alpha2)

## Raster size

Hosts draw SVG, PDF and LaTeX sources once, at the size that fits the output. `alpha2-host`, the mobile engine and the browser editor draw each frame of a Lottie animation at the size its picture is stored at, so it is resampled only once. That is the size that fits the output divided by 1, 2, 4, 8 or 16, whichever is the largest divisor that leaves at least twice the pixels, per axis, of the largest scale a clip shows the source at. A Lottie source is drawn at the full size if a composition reads it, or if one of its clips has a composition, masks, a correction or mixed frames.

## SVG

An SVG is read as SVG 1.1 with the styles and selectors of CSS 2, `mix-blend-mode`, `isolation`, `transform-origin`, `context-fill` and CSS filter functions. Of newer CSS it reads:

- `rgb()`, `hsl()` and `hwb()` in every syntax of CSS Color 4, and `rebeccapurple`
- `var()` of a variable with one value, set by a rule for `:root`, `svg` or `*` or by the `style` of the root, and else its fallback; a value fills in to at most 4,096 bytes
- `transform` in two dimensions, with absolute lengths, angles and percentages of a scale
- `x`, `y`, `width`, `height`, `cx`, `cy`, `r`, `rx`, `ry` and `d` set in a style, where the element has such an attribute
- a plain color as the `background` of the root

Its images are PNG, JPEG, WebP, GIF (the first frame) or SVG, and stand as their Exif orientation says. One that cannot be read is reported as `UnreadableImage`.

What else would change the picture is left out and reported as `UnsupportedFeature`, with the path of the first element that uses it and the number of places:

| Left out | Examples |
| --- | --- |
| colors | `oklch()`, `lab()`, `color()`, `color-mix()`, system colors |
| values | `calc()`, `rem`, `vw`; `var()` of a variable with several values, or set on another element |
| properties | geometry set in CSS with `calc()` or without a unit; `transform` with percentages of a box, `em` or a third dimension; `rotate`, `scale`, `translate`; `vector-effect`; `animation`; CSS shapes in `clip-path`, pictures in `mask`; a `background` of the root that is more than a color |
| elements | `foreignObject` without a branch of a `switch` that is read, `animate` and its kin, `textArea`, meshes and hatches; a `use` of another document |
| style sheets | selectors past CSS 2 such as `:root`, `:nth-child()` and `:not()`; `@import`, `@media` other than for print or a dark screen, `@supports`, `@layer`; the styles after a value that CSS 2 cannot hold, such as `font: 12px/1.5 Arial` |

## Lottie

An animation is drawn at whole frames. A hidden layer or shape (`hd`) draws nothing. A layer, group or precomposition with an opacity below 100 fades as one finished picture, so what overlaps inside it does not show through. Its images are PNG, JPEG or WebP, embedded or beside the animation, and stand as their Exif orientation says; one that cannot be read is reported as `UnreadableImage`, one that is not there as `MissingImage`, and one larger than a canvas as either. What else is left out is reported as `UnsupportedFeature`, with a JSON pointer to the first place and the number of places:

| Left out | Examples |
| --- | --- |
| layers | text, audio, video, camera, light and adjustment layers, guides; 3D layers |
| on a layer | effects, layer styles, blend modes, luma mattes, time remapping, motion blur, curved position paths; masks with a mode other than add, inverted, expanded or fading, and a second mask |
| groups | the opacity of a group whose shapes a later fill or stroke paints too: each of its own fills and strokes fades alone |
| shapes | merge and offset paths, rounded corners, zig zag, twist, pucker and bloat, dashes, even-odd fills, the blend mode of a shape, the skew of a repeater |
| values | expressions |

An animation with 3D rotations, split rotations or a group with a split position is refused with `Unsupported`.

## Source limits

Every provider refuses a source past a limit with a typed error before it does the work: `Budget` (shown as `too large: ...`, naming the limit), `Malformed` or `Unsupported`. Native hosts and the browser module run the same code, so they refuse the same files. `alpha2-host` opens SVG, PDF, Lottie and LaTeX sources in a process of its own, which adds a limit of memory and one of time to each ([Security: Readers](https://github.com/alpha2-sh/alpha2/blob/main/docs/security.md#readers)); that refusal is `ExtensionError::Reader`. A caller of this crate applies such limits itself, through its own `SourceOpener`. The limits model the exact converter versions this crate requires.

| Applies to | Limit | Refusal |
| --- | --- | --- |
| Every source | canvas at most 16,384 a side and 7680x4320 in all | `Budget` |
| Every source | drawing one frame costs at most 256 canvases of blended fill (a canvas counts as at least 1920x1080), counting area, path edges, edges that share rows, dashes and their edges, and gradient stops (a fill or stroke with a gradient of `n` stops, `n` above 2, costs `1 + n / 12` fills) | `Budget`, naming the costliest part |
| Every source | images one source decodes: 4 canvases of pixels and 256 MiB of image bytes | `Budget` |
| SVG, PDF | one raster image: 16,384 a side and 2^26 pixels, at the size its decoder reads (a 600 dpi page is 33.7 million); decoding it at every draw counts towards the drawing cost | left out and reported as `MissingImage` |
| Every source | pixels held at once (filter results, offscreen layers): 2^28 | `Budget` |
| Animated images | 10,000 frames and 2^31 pixels in all | `Budget` |
| Animated images and image sequences | decoded frames kept: the share the host gives each source, 256 MiB by default, the file of an animated image counted | frames past it are decoded again when shown |
| Every file | 256 MiB, or the smaller limit its format has below; on native hosts, image sequence frames and files a document names included, a regular file | `Budget`; a path that is not a regular file is `MissingResource`, refused before it is opened |
| SVG | 32 MiB of text with its nested SVG images and expanded entities; entities 10 deep | `Budget`; an entity loop is `Malformed` |
| SVG | 4,000,000 parsed nodes, 1,000,000 converted elements, 256 levels deep (a paint server, mask, clip path or filter reference counts 4) | `Budget` |
| SVG | 2^27 reading steps (ancestry, `use` copies, markers, references, arcs, text layout with the text a `tref` copies, reading and matching styles, stroking curves wider than 2,097,152 units or with a stroke wider than 1,048,576, and the path points, gradient stops, and dash and font lists of every copy and every element that uses them; and the pairs of gradients, patterns, clip paths, masks or filters with their uses, of filter inputs with primitives, and of text spans with the characters beside them), a selector reaching at most 512 elements | `Budget` |
| SVG | 256 MiB of converted elements, path points, gradient stops, and dash and font lists, about 512 bytes a shape; every `use` copy counts, every element's copy of a gradient or list, and every pattern, mask, clip path or filter an element does not share because one of its units is the element's bounding box | `Budget` |
| SVG | 256 MiB of style rules, each selector of a list with its own copy of the declarations, and as much of elements with their attributes and the text of the styles on each, every `use` copy counted | `Budget` |
| SVG | a paint server, mask, clip path, filter or template that refers to itself, also from an element that paints nothing, or a `use` that copies itself through another element | `Malformed` |
| SVG | 4,000,000 drawn nodes; coordinates within 262,144 px of what they are drawn onto (2^25 along an axis, 2^30 for layers and filter regions) | `Budget` |
| SVG, PDF | each isolated layer, clip, mask, pattern tile and filter primitive costs 350 pixels of blended fill besides its area, an `feTurbulence` 10,000 | `Budget` |
| SVG | a blur deviation or morphology radius of 16,384 px at the size drawn; `feTurbulence` coordinates below 2^31 in the last octave; lighting, displacement and arithmetic composition of a layer more than two canvases wide past an edge | `Budget` |
| SVG | numbers that place or size something at most 10^15; a width, a height or a view box side, unless 0, at least 10^-30, and at least 10^-6 for a filter, mask, pattern or marker; an `feConvolveMatrix` of 65,535 cells a side; coordinates within 16,777,216 in a file with a filter, mask or pattern sized by the bounding box it is used on | `Budget` |
| Lottie | 16 MiB animation; a dotLottie package of 256 MiB, 1,024 files, 1,024 listed animations and a 1 MiB directory | `Budget` |
| Lottie | 100,000 draws, 512 offscreen layers of masks, mattes and fading repeater copies, 64 levels, a fading layer or group being one, 1,000 repeater copies and polystar points; nested layers holding at most 2^28 pixels at the size drawn; one frame counts the layers shown at it, a precomposition its own worst frame | `Budget` |
| Lottie | 2,000,000 layer transform evaluations per frame (each layer counts its parent chain again) | `Budget` |
| Lottie | 256 MiB of paths and color stops copied per frame: each path as it is evaluated, each trim's paths four times with those of the layer before it, each gradient's stops for every draw and repeater copy; a trimmed path 10^9 units large | `Budget` |
| Lottie | gradients whose import takes more than 2^24 steps (each color stop against each alpha stop, per value and keyframe) | `Budget` |
| Lottie | a shape whose type is not a name | `Malformed` |
| PDF | before the document is read: cross-reference and object streams decoding to 256 MiB together, 2,097,152 table entries, 4,194,304 objects, 262,144 kids of page trees; objects that overlap are read four times the file | `Budget`; so is an object stream whose filter or length is behind a reference that cannot be followed, or, in an encrypted document, one whose key cannot be made from a direct `/Encrypt` dictionary and `/ID` |
| PDF | what reading the document builds for its pages: 512 MiB of dictionaries, the resources a page names or inherits counted for every page (2,000 pages that share 3,000 names pass, 20,000 names do not), 256 MiB of text read, 262,144 pages when many nodes list the same ones | `Budget` |
| PDF | 262,144 paths, glyphs and images per page, every form, pattern, soft mask, annotation appearance and Type 3 glyph invocation counted; content streams inflating to 32 MiB together (a stream the page lists twice counts twice) and all streams to 256 MiB, counting what the filters before an image codec decode; streams 64 deep | `Budget`; a form that invokes itself is `Budget` |
| PDF | drawing a page: 256 MiB of streams and dictionaries read, each form, tiling pattern, soft mask, glyph procedure, shading, function and image counted every time it is used; 64 MiB of paths and dash arrays written, at least 128 bytes for each element; a tiling pattern costs its content again for each place it is painted at, each glyph being one | `Budget` |
| PDF | images decode to 132,710,400 pixels, counted for each object and for each draw, masks and JBIG2 regions included, at the size the codec's own header gives (JPEG, JPEG 2000, JBIG2, CCITT); their samples and the picture made from them count towards the 256 MiB of the streams, 4 bytes a pixel for a bilevel scan and 6 for 8-bit color, JPEG 2000 planes at 4 bytes and JBIG2 globals besides; 256 MiB of image data per page | `Budget`; a CCITT image without a row count is `Budget` |
| PDF | what is built for each font dictionary counts towards the 256 MiB of the streams, even when fonts share it: 4 bytes for each byte of its character maps, 32 for each glyph its `/W` and `/W2` cover | `Budget` |
| PDF | outlining the glyphs a page shows, each counted every time it is shown: 67,108,864 points, components, and 4-byte steps of the font's charstrings; 64 MiB of outlines, those of stroked and clipping glyphs counted with the page's paths; a glyph that runs its TrueType instructions counts 32,768, a Type 1 glyph whose charstring cannot be followed 250,000 | `Budget` |
| PDF | the symbols, patterns, and Huffman tables of a JBIG2 image and its globals: their bitmaps, each placed instance, and each halftone cell count towards the page's 132,710,400 pixels and 256 MiB | `Budget` |
| PDF | JBIG2 symbols that are refined or combined from others, or coded with Huffman tables of the file's own | `Budget` |
| PDF | an image codec followed by another filter | `Unsupported` |
| OpenEXR | the largest block of the shown part at most 256 MiB; all its blocks, every channel counted, at most 1 GiB | `Budget` |
| OpenEXR | a second channel list | `Malformed` |
| LaTeX | 4,096 bytes of formula | `Budget` |
| LaTeX | a font size not above 0 or past 1,024 | `Malformed` |

## License

MIT, copyright Alpha2 contributors.
