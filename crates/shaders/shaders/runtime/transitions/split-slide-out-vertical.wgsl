// Port of gl-transitions/transitions/splitSlideOutVertical.glsl
// Author: OllyOllyOlly
// License: MIT
// alpha2: `reverse` is `reversed`, and the moving edge is antialiased.
fn gl_transition(uv: vec2f) -> vec4f {
    let side = select(-1.0, 1.0, uv.x > 0.5);
    let way = select(1.0, -1.0, params.reversed != 0u);
    let modifier = side * way;
    let p = vec2f(uv.x, uv.y + (progress() * modifier));
    let staying = builtin_interval_coverage(p.y, 1.0 / resolution().y);
    return mix(gl_to_color(uv), gl_from_color(p), staying);
}
