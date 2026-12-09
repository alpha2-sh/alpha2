const FRACTURE_JITTER: f32 = 0.6;

struct FractureSite {
    offset: vec2f,
    squared: f32,
    key: u32,
}

struct FracturePair {
    nearest: FractureSite,
    second: FractureSite,
}

// GL's `int()` is undefined beyond the `i32` range, so the cell is clamped to it first.
fn fracture_site(neighbour: vec2f, cell: vec2f, within: vec2f, seed: u32) -> FractureSite {
    let lattice = vec2i(clamp(cell + neighbour, vec2f(-2147483648.0), vec2f(2147483520.0)));
    let first = builtin_hash3(bitcast<u32>(lattice.x), bitcast<u32>(lattice.y), seed);
    let second = builtin_hash(first);
    let jitter = vec2f(builtin_unit(first), builtin_unit(second)) - 0.5;
    let offset = neighbour + 0.5 + jitter * FRACTURE_JITTER - within;
    return FractureSite(offset, dot(offset, offset), builtin_hash(second));
}

fn fracture_nearer(pair: FracturePair, site: FractureSite) -> FracturePair {
    if site.squared < pair.nearest.squared { return FracturePair(site, pair.nearest); }
    if site.squared < pair.second.squared { return FracturePair(pair.nearest, site); }
    return pair;
}

fn fracture_row(
    pair: FracturePair,
    row: f32,
    cell: vec2f,
    within: vec2f,
    seed: u32,
) -> FracturePair {
    var nearer = pair;
    nearer = fracture_nearer(nearer, fracture_site(vec2f(-1.0, row), cell, within, seed));
    nearer = fracture_nearer(nearer, fracture_site(vec2f(0.0, row), cell, within, seed));
    nearer = fracture_nearer(nearer, fracture_site(vec2f(1.0, row), cell, within, seed));
    return nearer;
}

fn fracture_shard(uv: vec2f, key: u32, reach: vec2f, width: vec2f) -> vec4f {
    let first = builtin_hash(key);
    let second = builtin_hash(first);
    let third = builtin_hash(second);
    let turn = builtin_unit(first) * BUILTIN_TAU;
    let shift = vec2f(cos(turn), sin(turn)) * (builtin_unit(second) * reach);
    let picture = builtin_sample_edge(uv + shift, width, params.edge);
    let shade = 1.0 + (builtin_unit(third) * 2.0 - 1.0) * params.shade;
    return vec4f(clamp(picture.rgb * shade, vec3f(0.0), vec3f(picture.a)), picture.a);
}

fn effect(uv: vec2f, _src: vec4f) -> vec4f {
    let aspect = builtin_aspect();
    let q = uv * vec2f(params.cells, params.cells / aspect.x);
    let cell = floor(q);
    let within = q - cell;
    let seed = builtin_seed(params.seed);
    let far = FractureSite(vec2f(0.0), 64.0, 0u);
    var pair = FracturePair(far, far);
    pair = fracture_row(pair, -1.0, cell, within, seed);
    pair = fracture_row(pair, 0.0, cell, within, seed);
    pair = fracture_row(pair, 1.0, cell, within, seed);
    let apart = max(length(pair.second.offset - pair.nearest.offset), 0.0000001);
    let to_border = (pair.second.squared - pair.nearest.squared) / (2.0 * apart);
    let border = to_border * (resolution().x / params.cells);
    let reach = params.displacement / aspect;
    let width = 1.0 / resolution();
    let near = fracture_shard(uv, pair.nearest.key, reach, width);
    let other = fracture_shard(uv, pair.second.key, reach, width);
    let picture = near + (other - near) * clamp(0.5 - border, 0.0, 1.0);
    let half_width = params.edge_width * 0.5 * resolution().y;
    let line = clamp(half_width - border + 0.5, 0.0, 1.0)
        - clamp(-half_width - border + 0.5, 0.0, 1.0);
    let ink = builtin_premultiply(params.edge_color) * line;
    return ink + picture * (1.0 - ink.a);
}
