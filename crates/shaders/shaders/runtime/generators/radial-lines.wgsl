fn radial_lines_edge(distance: f32, across: vec2f) -> f32 {
    let half = 0.5 * across;
    let low = abs(half.x - half.y);
    let high = half.x + half.y;
    let reach = abs(distance);
    let corner = high - reach;
    let middle = 0.5 + reach / max(across.x, across.y);
    let rounded = 1.0 - corner * corner / max(8.0 * half.x * half.y, 0.000000000001);
    let coverage = select(select(middle, rounded, reach > low), 1.0, reach >= high);
    return select(1.0 - coverage, coverage, distance >= 0.0);
}

fn radial_lines_taper(beyond: f32, footprint: f32) -> f32 {
    let half = 0.5 * footprint;
    let entering = (beyond + half) * (beyond + half) / (2.0 * footprint);
    return select(select(0.0, entering, beyond > -half), beyond, beyond >= half);
}

fn radial_line(
    turn: f32,
    index: f32,
    count: f32,
    wedge: f32,
    radius: f32,
    across: vec2f,
    side: f32,
    generation: u32,
    seed: u32,
) -> f32 {
    let wrapped = index - count * floor(index / count);
    let first = builtin_hash3(u32(wrapped), generation, seed);
    let second = builtin_hash(first);
    let third = builtin_hash(second);
    if builtin_unit(first) >= params.density { return 0.0; }
    let thickness = params.thickness;
    let centre = index + 0.5 + (builtin_unit(second) - 0.5) * (1.0 - thickness);
    let inner = params.inner_radius + params.length_jitter * builtin_unit(third);
    let footprint = (across.x + across.y) / side;
    let half_width = 0.5 * thickness * wedge * radial_lines_taper(radius - inner, footprint);
    let off = abs(turn - centre) * wedge * radius;
    return radial_lines_edge((half_width - off) * side, across)
        - radial_lines_edge((-half_width - off) * side, across);
}

fn generate(uv: vec2f) -> vec4f {
    let side = min(resolution().x, resolution().y);
    let p = (uv - params.center) * resolution() / side;
    let radius = length(p);
    if radius <= 0.000001 { return vec4f(0.0); }
    let across = abs(p) / radius;
    let count = clamp(round(params.count), 4.0, 256.0);
    let wedge = BUILTIN_TAU / count;
    let angle = atan2(p.y, p.x) - radians(params.rotation);
    let turn = fract(angle / BUILTIN_TAU) * count;
    let index = floor(turn);
    let neighbour = select(index + 1.0, index - 1.0, turn - index < 0.5);
    let seed = builtin_seed(params.seed);
    let generation = bitcast<u32>(i32(floor(params.evolution * (1.0 / 360.0))));
    let own = radial_line(turn, index, count, wedge, radius, across, side, generation, seed);
    let next = radial_line(turn, neighbour, count, wedge, radius, across, side, generation, seed);
    return builtin_premultiply(params.color) * (own + next - own * next);
}
