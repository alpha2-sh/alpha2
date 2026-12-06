# Color

Color metadata of sources, the working color pipeline and the blend space.

Generated from `schema/project.v1.schema.json`; see [the set's README](../README.md).

## ColorPipeline

How sources' colors come into the working space.

The working space is display-referred linear light with BT.709 primaries, `1.0` being SDR
white (100 nits); every export is SDR BT.709. SDR sources decode through the sRGB EOTF and
wide-gamut ones are converted to BT.709. An HDR (PQ or HLG) source is either refused or
linearized, converted to BT.709, and tone-mapped from `hdr_peak_nits` to SDR white
by the ITU-R BT.2390 EETF on each pixel's largest component, preserving hue.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `hdr` | [`HdrSources`](document.md#hdrsources) | default `"tone_map"` |  | What an HDR source does. |
| `hdr_peak_nits` | `integer` | default `1000` | format uint32 | The luminance, in nits, HDR sources are taken to peak at: PQ above it is clipped, HLG is displayed at it, and the tone map brings it to SDR white. Within `HDR_PEAK_NITS_RANGE`. |

## ColorMetadata

Host-independent video color description.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `dynamic_range` | [`DynamicRange`](#dynamicrange) | required |  | SDR or HDR; HDR exactly when `transfer` is PQ or HLG (`is_consistent`). |
| `matrix` | [`ColorMatrix`](#colormatrix) | required |  | YUV-to-RGB coefficient family, or RGB for already converted sources. |
| `primaries` | [`ColorPrimaries`](#colorprimaries) | required |  | RGB chromaticity standard. |
| `range` | [`ColorRange`](#colorrange) | required |  | Encoded component range. |
| `transfer` | [`TransferFunction`](#transferfunction) | required |  | Nonlinear transfer curve. |

## ColorPrimaries

RGB primary chromaticities a source or export declares.

| Value | Text |
|---|---|
| `"bt601"` | SD video primaries. |
| `"bt709"` | HD video and sRGB primaries. |
| `"bt2020"` | Wide-gamut BT.2020 primaries, normally indicating HDR input. |
| `"display_p3"` | Display P3 (SMPTE EG 432-1, D65 white), as phones record SDR video. |

## TransferFunction

Encoded transfer curve.

| Value | Text |
|---|---|
| `"bt709"` | BT.709, which every export is tagged with. Read with the sRGB curve like `srgb`, so SDR sources tagged either way are the same picture. |
| `"srgb"` | IEC sRGB transfer function. |
| `"pq"` | Perceptual quantizer HDR transfer function. |
| `"hlg"` | Hybrid log-gamma HDR transfer function. |

## ColorMatrix

Coefficients used to decode source components.

| Value | Text |
|---|---|
| `"bt601"` | SD BT.601 YUV coefficients. |
| `"bt709"` | HD BT.709 YUV coefficients. |
| `"bt2020_ncl"` | BT.2020 non-constant-luminance YUV coefficients. |
| `"rgb"` | Source components are already RGB. |

## ColorRange

Nominal encoded component range.

| Value | Text |
|---|---|
| `"limited"` | Studio/video range. |
| `"full"` | Full component range. |

## DynamicRange

Standard or high dynamic range; must agree with the transfer.

| Value | Text |
|---|---|
| `"sdr"` | Standard dynamic range: a BT.709 or sRGB transfer. |
| `"hdr"` | High dynamic range: a PQ or HLG transfer, tone-mapped or rejected per the color pipeline. |

## LinearPrimaries

Named RGB primaries linear-light media may be in, each with its own white point.

| Value | Text |
|---|---|
| `"bt709"` | ITU-R BT.709 and sRGB, D65 white. |
| `"bt2020"` | ITU-R BT.2020, D65 white. |
| `"p3_d65"` | DCI-P3 primaries with a D65 white, as Display P3. |
| `"aces_ap0"` | ACES AP0 (SMPTE ST 2065-1), the ACES white. |
| `"aces_ap1"` | ACES AP1 (ACEScg), the ACES white. |

## BlendSpace

The color space in which blend modes are evaluated.

Compositing is always premultiplied; this chooses what the blend formulas see. Contrast
modes such as overlay and soft-light match design tools only in
`BlendSpace::SrgbEncoded`.

| Value | Text |
|---|---|
| `"linear_light"` | Linear light, where blending is physically meaningful. |
| `"srgb_encoded"` | sRGB-encoded values, as design tools and CSS blend. |
