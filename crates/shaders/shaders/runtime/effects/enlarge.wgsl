fn effect(uv: vec2f, _src: vec4f) -> vec4f {
    let at = (uv * params.scale + params.origin) / params.texel;
    let texel = floor(at);
    let t = at - texel;
    let before = 0.5 * (1.0 - t) * (1.0 - t);
    let after = 0.5 * t * t;
    let half_center = 0.5 * (1.0 - before - after);
    let near_weight = before + half_center;
    let far_weight = after + half_center;
    let near = (texel + 0.5 - before / near_weight) * params.texel;
    let far = (texel + 0.5 + after / far_weight) * params.texel;
    return near_weight.y * (near_weight.x * sample_src(near) + far_weight.x * sample_src(vec2f(far.x, near.y)))
        + far_weight.y * (near_weight.x * sample_src(vec2f(near.x, far.y)) + far_weight.x * sample_src(far));
}
