fn effect(uv: vec2f, _src: vec4f) -> vec4f {
    let center = uv * params.scale + params.origin;
    let taps = i32(clamp(max_filter_samples(), 1.0, params.taps));
    var total = vec4f(0.0);
    var weight_sum = 0.0;
    for (var index: i32 = 0; index < 16; index++) {
        if (index >= taps) { continue; }
        let along = (2.0 * f32(index) + 1.0) / f32(taps) - 1.0;
        let weight = 1.0 - abs(along);
        total += sample_src(center + params.reach * along) * weight;
        weight_sum += weight;
    }
    return total / weight_sum;
}
