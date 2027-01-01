//! WGSL bodies for the built-in generators. [`GENERATOR_HELPERS`] is prepended to each.

/// Pattern coordinate and antialiased pulse helpers shared by the built-in generator bodies.
pub const GENERATOR_HELPERS: &str = include_str!("../shaders/runtime/generators/helpers.wgsl");
/// Body of a generator the render graph draws as an internal one.
pub const PLACED_GENERATOR: &str = include_str!("../shaders/runtime/generators/placed.wgsl");
/// Built-in fractal noise body.
pub const FRACTAL_NOISE: &str = include_str!("../shaders/runtime/generators/fractal-noise.wgsl");
/// Built-in cellular noise body.
pub const CELLULAR_NOISE: &str = include_str!("../shaders/runtime/generators/cellular-noise.wgsl");
/// Built-in checkerboard body.
pub const CHECKERBOARD: &str = include_str!("../shaders/runtime/generators/checkerboard.wgsl");
/// Built-in grid body.
pub const GRID: &str = include_str!("../shaders/runtime/generators/grid.wgsl");
/// Built-in radial lines body: lines converging on a point.
pub const RADIAL_LINES: &str = include_str!("../shaders/runtime/generators/radial-lines.wgsl");
