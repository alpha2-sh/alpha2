// Port of gl-transitions/transitions/randomsquares.glsl
// Author: gre
// License: MIT
// alpha2: a PCG hash of the cell index replaces upstream's `fract(sin(...))`.
fn gl_transition(uv: vec2f) -> vec4f {
    // Upstream's size is an ivec2.
    let cell = builtin_grid_cell(uv, max(floor(params.size), vec2f(1.0)));
    let threshold = builtin_unit(builtin_hash3(builtin_cell(cell.x), builtin_cell(cell.y), 0u));
    let mask = 1.0 - builtin_smoothstep(
        -params.smoothness,
        0.0,
        threshold - progress() * (1.0 + params.smoothness),
    );
    return mix(gl_from_color(uv), gl_to_color(uv), mask);
}
