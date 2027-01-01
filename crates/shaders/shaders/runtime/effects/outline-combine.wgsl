fn most_filled(uv: vec2f, step: vec2f, cover: f32) -> f32 {
    if all(step == vec2f(0.0)) { return cover; }
    let along = step / resolution();
    let across = vec2f(-step.y, step.x) / resolution();
    return max(
        max(cover, max(to_color(uv + along).a, to_color(uv - along).a)),
        max(to_color(uv + across).a, to_color(uv - across).a),
    );
}

fn transition(uv: vec2f) -> vec4f {
    let src = from_color(uv);
    let taps = (u32(clamp(max_filter_samples(), 8.0, 64.0)) + 1u) / 2u;
    let reach = params.width / builtin_aspect();
    var cover = max(src.a, to_color(uv).a);
    cover = most_filled(uv, params.steps_0.xy, cover);
    cover = most_filled(uv, params.steps_0.zw, cover);
    cover = most_filled(uv, params.steps_1.xy, cover);
    cover = most_filled(uv, params.steps_1.zw, cover);
    for (var i = 0u; i < 32u; i++) {
        if i >= taps || cover >= 1.0 { break; }
        let angle = f32(i) * (BUILTIN_TAU / f32(taps));
        cover = max(cover, from_color(uv + vec2f(cos(angle), sin(angle)) * reach).a);
    }
    return src + builtin_premultiply(params.color) * (cover - src.a);
}
