// A wave travelling along `angle`, displacing across it. Cycles are reduced to their
// fraction first because large-argument `sin` is imprecise and time grows without bound.
fn effect(uv: vec2f, _src: vec4f) -> vec4f {
    let aspect = builtin_aspect();
    let turn = radians(params.angle);
    let direction = vec2f(cos(turn), -sin(turn));
    let normal = vec2f(-direction.y, direction.x);
    let p = (uv - 0.5) * aspect;
    let cycles = fract(params.speed * time());
    if params.wave == 0u {
        let phase = BUILTIN_TAU * (dot(p, direction) / params.wavelength - cycles) + radians(params.phase);
        let q = p + normal * params.amplitude * sin(phase);
        let source = q / aspect + 0.5;
        return builtin_sample_edge(source, fwidthFine(source), params.edge);
    }
    let x = dot(p, direction) / params.wavelength - cycles + params.phase / 360.0;
    let width = (abs(direction.x) + abs(direction.y)) / (resolution().y * params.wavelength);
    let q = p + normal * params.amplitude * wave_warp_shape(x, min(width, 0.5) * 0.5);
    let source = q / aspect + 0.5;
    return builtin_sample_edge(source, fwidthFine(source), params.edge);
}

fn wave_warp_level(band: f32) -> f32 {
    let local = bitcast<u32>(i32(clamp(band, -2147483648.0, 2147483520.0)));
    if params.wave == 1u {
        return select(-1.0, 1.0, (local & 1u) == 0u);
    }
    let travelled = bitcast<u32>(i32(clamp(floor(params.speed * time()), -2147483648.0, 2147483520.0)));
    return builtin_unit(builtin_hash(local - 2u * travelled)) * 2.0 - 1.0;
}

fn wave_warp_saw_integral(x: f32) -> f32 {
    let g = fract(x + 0.5);
    return g * g - g;
}

fn wave_warp_shape(x: f32, half: f32) -> f32 {
    if params.wave == 2u {
        return 4.0 * abs(fract(x - 0.25) - 0.5) - 1.0;
    }
    if params.wave == 3u {
        return (wave_warp_saw_integral(x + half) - wave_warp_saw_integral(x - half)) / (2.0 * half);
    }
    let left = floor(2.0 * (x - half));
    let right = floor(2.0 * (x + half));
    if left == right {
        return wave_warp_level(left);
    }
    let share = (x + half - right * 0.5) / (2.0 * half);
    return mix(wave_warp_level(left), wave_warp_level(right), share);
}
