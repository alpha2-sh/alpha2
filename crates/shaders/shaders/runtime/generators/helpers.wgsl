fn generator_point(uv: vec2f, offset: vec2f, degrees: f32) -> vec2f {
    let side = min(resolution().x, resolution().y);
    return builtin_rotate((uv - 0.5) * resolution() / side - offset, -radians(degrees));
}

fn generator_pixel() -> f32 { return 1.0 / min(resolution().x, resolution().y); }

fn generator_footprint(degrees: f32) -> f32 {
    let turned = radians(degrees);
    return generator_pixel() * (abs(cos(turned)) + abs(sin(turned)));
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
