// Compile-time only; `npm run typecheck` fails when a `Canonical<T>` mapping changes.
import type {
  Canonical,
  CanonicalInsets,
  CanonicalOffset,
  CanonicalPaint,
  Insets,
  Keyframed,
  LayoutOffset,
  MergeLayer,
  Paint,
  Rgba,
  RgbaObject,
  Styled,
  TextBackground,
  TextBoxBorder,
  TextHighlight,
  TextShadow,
  TextStroke,
  TextStyle,
  VisualProperties,
} from "../src/project.js";

type Equal<A, B> =
  (<G>() => G extends A ? 1 : 2) extends <G>() => G extends B ? 1 : 2
    ? true
    : false;
type Expect<T extends true> = T;

export type Checks = [
  Expect<
    Equal<keyof Canonical<MergeLayer>, "blend_mode" | "input" | "opacity">
  >,
  Expect<Equal<Canonical<Rgba>, RgbaObject>>,
  Expect<Equal<Canonical<Rgba | null>, RgbaObject | null>>,
  Expect<Equal<Canonical<Paint>, CanonicalPaint>>,
  Expect<
    Equal<Canonical<Styled<Rgba>>, RgbaObject | Canonical<Keyframed<Rgba>>>
  >,
  Expect<
    Equal<
      Canonical<Styled<Paint>>,
      CanonicalPaint | Canonical<Keyframed<Paint>>
    >
  >,
  Expect<
    Equal<
      Canonical<TextStyle>["fill"],
      CanonicalPaint | Canonical<Keyframed<Paint>> | undefined
    >
  >,
  Expect<
    Equal<
      Canonical<TextStroke>["color"],
      RgbaObject | Canonical<Keyframed<Rgba>>
    >
  >,
  Expect<
    Equal<
      Canonical<TextShadow>["color"],
      RgbaObject | Canonical<Keyframed<Rgba>>
    >
  >,
  Expect<
    Equal<
      Canonical<TextBoxBorder>["color"],
      RgbaObject | Canonical<Keyframed<Rgba>>
    >
  >,
  Expect<Equal<Canonical<TextHighlight>["color"], RgbaObject | CanonicalPaint>>,
  Expect<
    Equal<
      Canonical<TextBackground>["color"],
      RgbaObject | CanonicalPaint | Canonical<Keyframed<Paint>>
    >
  >,
  Expect<Equal<Canonical<Insets>, CanonicalInsets>>,
  Expect<Equal<Canonical<LayoutOffset>, CanonicalOffset>>,
  Expect<
    Equal<keyof Canonical<VisualProperties>, keyof Required<VisualProperties>>
  >,
];
