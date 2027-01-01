fn generate(uv: vec2f) -> vec4f {
    let p = generator_point(uv, params.cos_sin) / params.size + params.origin;
    let footprint = generator_footprint(params.cos_sin) / params.size;
    let duty = clamp(params.line_width / params.size, 0.0, 1.0);
    let across = builtin_aa_pulse(p.x + duty * 0.5, duty, footprint);
    let down = builtin_aa_pulse(p.y + duty * 0.5, duty, footprint);
    let lines = builtin_premultiply(params.color) * (across + down - across * down);
    return lines + builtin_premultiply(params.background) * (1.0 - lines.a);
}
