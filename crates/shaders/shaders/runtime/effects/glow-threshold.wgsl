fn straight(c: vec4f) -> vec3f {
    if c.a <= 0.0001 { return vec3f(0.0); }
    return c.rgb / c.a;
}

// The straight color above the threshold, opaque so the following blur spreads it evenly.
fn effect(_uv: vec2f, src: vec4f) -> vec4f {
    if params.knee == 0.0 {
        return vec4f(max(straight(src) - vec3f(params.threshold), vec3f(0.0)), 1.0);
    }
    let rgb = straight(src);
    let start = params.threshold - params.knee * 0.5;
    let ramp = clamp(rgb - vec3f(start), vec3f(0.0), vec3f(params.knee));
    let eased = ramp * ramp / (2.0 * params.knee);
    return vec4f(max(eased, rgb - vec3f(params.threshold)), 1.0);
}
