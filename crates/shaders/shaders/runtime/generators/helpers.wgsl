fn generator_point(uv: vec2f, cos_sin: vec2f) -> vec2f {
    let v = (uv - 0.5) * resolution() / min(resolution().x, resolution().y);
    return vec2f(cos_sin.x * v.x - cos_sin.y * v.y, cos_sin.y * v.x + cos_sin.x * v.y);
}

fn generator_pixel() -> f32 { return 1.0 / min(resolution().x, resolution().y); }

fn generator_footprint(cos_sin: vec2f) -> f32 {
    return generator_pixel() * (abs(cos_sin.x) + abs(cos_sin.y));
}

// GL's `int()` is undefined beyond the `i32` range, so the cell is clamped to it first.
fn generator_cell(cell: vec2f, origin: vec2f) -> vec2i {
    return vec2i(clamp(cell, vec2f(-2147483648.0), vec2f(2147483520.0))) + vec2i(origin);
}

fn builtin_pulse_integral(phase: f32, duty: f32) -> f32 {
    return floor(phase) * duty + min(fract(phase), duty);
}

fn builtin_aa_pulse(phase: f32, duty: f32, width: f32) -> f32 {
    let span = max(width, 0.0000001);
    let coverage = (builtin_pulse_integral(phase + span * 0.5, duty)
        - builtin_pulse_integral(phase - span * 0.5, duty)) / span;
    return clamp(coverage, 0.0, 1.0);
}
