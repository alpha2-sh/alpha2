fn generate(uv: vec2f) -> vec4f {
    let p = generator_point(uv, params.offset, params.rotation) / params.size;
    let footprint = generator_footprint(params.rotation) / params.size;
    let duty = clamp(params.line_width / params.size, 0.0, 1.0);
    let across = builtin_aa_pulse(p.x + duty * 0.5, duty, footprint);
    let down = builtin_aa_pulse(p.y + duty * 0.5, duty, footprint);
    let lines = builtin_premultiply(params.color) * (across + down - across * down);
    return lines + builtin_premultiply(params.background) * (1.0 - lines.a);
}
