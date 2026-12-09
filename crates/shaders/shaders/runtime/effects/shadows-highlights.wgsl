fn effect(_uv: vec2f, src: vec4f) -> vec4f {
    let rgb = builtin_straight(src);
    let luma = clamp(builtin_luminance(rgb), 0.0, 1.0);
    let shadow = 1.0 - builtin_smoothstep(0.0, params.tonal_width, luma);
    let highlight = builtin_smoothstep(1.0 - params.tonal_width, 1.0, luma);
    let amount = params.shadows * shadow + params.highlights * highlight;
    let gain = 1.0 + amount * (1.0 - luma);
    let peak = max(rgb.r, max(rgb.g, rgb.b));
    let limited = select(gain, 1.0 / peak, peak * gain > 1.0);
    return builtin_output(rgb * limited, src.a);
}
