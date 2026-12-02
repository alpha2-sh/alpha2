fn generate(uv: vec2f) -> vec4f {
    let p = generator_point(uv, params.offset, params.rotation) / params.size * 0.5;
    let footprint = generator_footprint(params.rotation) / params.size * 0.5;
    let even = vec2f(builtin_aa_pulse(p.x, 0.5, footprint), builtin_aa_pulse(p.y, 0.5, footprint));
    let alike = even.x * even.y + (1.0 - even.x) * (1.0 - even.y);
    return mix(builtin_premultiply(params.color_b), builtin_premultiply(params.color_a), alike);
}
