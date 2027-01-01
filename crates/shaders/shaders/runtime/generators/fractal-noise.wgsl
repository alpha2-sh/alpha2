fn fractal_plane(cell: vec2u, plane: u32, w: vec2f) -> f32 {
    let row = builtin_hash(cell.y ^ plane);
    let next_row = builtin_hash((cell.y + 1u) ^ plane);
    let a = builtin_unit(builtin_hash(cell.x ^ row));
    let b = builtin_unit(builtin_hash((cell.x + 1u) ^ row));
    let c = builtin_unit(builtin_hash(cell.x ^ next_row));
    let d = builtin_unit(builtin_hash((cell.x + 1u) ^ next_row));
    return mix(mix(a, b, w.x), mix(c, d, w.x), w.y);
}

fn fractal_value_noise(p: vec3f, origin: vec2f, layer: u32) -> f32 {
    let cell = floor(p);
    let f = p - cell;
    let w = f * f * (3.0 - 2.0 * f);
    let lattice = generator_cell(cell.xy, origin);
    let xy = vec2u(bitcast<u32>(lattice.x), bitcast<u32>(lattice.y));
    let z = bitcast<u32>(i32(cell.z));
    let below = fractal_plane(xy, builtin_hash(z ^ layer), w.xy);
    let above = fractal_plane(xy, builtin_hash((z + 1u) ^ layer), w.xy);
    return mix(below, above, w.z);
}

struct FractalSum {
    total: f32,
    weight: f32,
    frequency: f32,
    amplitude: f32,
}

fn fractal_layer(
    sum: FractalSum,
    base: vec2f,
    origin: vec4f,
    depth: f32,
    seed: u32,
    octave: u32,
) -> FractalSum {
    let share = clamp(params.complexity - f32(octave), 0.0, 1.0);
    if share <= 0.0 { return sum; }
    let lattice = vec3f(base * sum.frequency + origin.zw, depth);
    let noise = fractal_value_noise(lattice, origin.xy, builtin_hash(seed + octave));
    let shaped = select(noise, abs(noise * 2.0 - 1.0), params.kind == 1u);
    return FractalSum(
        sum.total + shaped * sum.amplitude * share,
        sum.weight + sum.amplitude * share,
        sum.frequency / params.sub_scaling,
        sum.amplitude * params.sub_influence,
    );
}

fn generate(uv: vec2f) -> vec4f {
    let seed = builtin_seed(params.seed);
    let base = generator_point(uv, params.cos_sin) / params.stretch;
    let depth = params.evolution * (1.0 / 360.0);
    var sum = FractalSum(0.0, 0.0, params.scale, 1.0);
    sum = fractal_layer(sum, base, params.origin_0, depth, seed, 0u);
    sum = fractal_layer(sum, base, params.origin_1, depth, seed, 1u);
    sum = fractal_layer(sum, base, params.origin_2, depth, seed, 2u);
    sum = fractal_layer(sum, base, params.origin_3, depth, seed, 3u);
    sum = fractal_layer(sum, base, params.origin_4, depth, seed, 4u);
    sum = fractal_layer(sum, base, params.origin_5, depth, seed, 5u);
    sum = fractal_layer(sum, base, params.origin_6, depth, seed, 6u);
    sum = fractal_layer(sum, base, params.origin_7, depth, seed, 7u);
    let level = (sum.total / sum.weight - 0.5) * params.contrast + 0.5 + params.brightness;
    let value = clamp(level, 0.0, 1.0);
    return vec4f(value, value, value, 1.0);
}
