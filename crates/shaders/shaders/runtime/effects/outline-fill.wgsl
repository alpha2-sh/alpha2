fn most_around(uv: vec2f, step: vec2f, cover: f32) -> f32 {
    if all(step == vec2f(0.0)) { return cover; }
    let along = step / resolution();
    let across = vec2f(-step.y, step.x) / resolution();
    return max(
        max(cover, max(sample_src(uv + along).a, sample_src(uv - along).a)),
        max(sample_src(uv + across).a, sample_src(uv - across).a),
    );
}

fn effect(uv: vec2f, src: vec4f) -> vec4f {
    var cover = src.a;
    if cover >= 1.0 { return vec4f(0.0, 0.0, 0.0, cover); }
    cover = most_around(uv, params.steps_0.xy, cover);
    cover = most_around(uv, params.steps_0.zw, cover);
    cover = most_around(uv, params.steps_1.xy, cover);
    cover = most_around(uv, params.steps_1.zw, cover);
    cover = most_around(uv, params.steps_2.xy, cover);
    cover = most_around(uv, params.steps_2.zw, cover);
    return vec4f(0.0, 0.0, 0.0, cover);
}
