struct CellularSite {
    offset: vec2f,
    squared: f32,
    grey: f32,
}

struct CellularPair {
    nearest: CellularSite,
    second: CellularSite,
}

// GL's `int()` is undefined beyond the `i32` range, so the cell is clamped to it first.
fn cellular_site(
    neighbour: vec2f,
    cell: vec2f,
    within: vec2f,
    seed: u32,
    turn: f32,
) -> CellularSite {
    let lattice = vec2i(clamp(cell + neighbour, vec2f(-2147483648.0), vec2f(2147483520.0)));
    let first = builtin_hash3(bitcast<u32>(lattice.x), bitcast<u32>(lattice.y), seed);
    let other = builtin_hash(first);
    let phase = vec2f(builtin_unit(first), builtin_unit(other));
    let anchor = neighbour + 0.5 + 0.5 * params.jitter * sin(BUILTIN_TAU * (phase + turn));
    let offset = anchor - within;
    return CellularSite(offset, dot(offset, offset), builtin_unit(builtin_hash(other)));
}

fn cellular_nearer(pair: CellularPair, site: CellularSite) -> CellularPair {
    if site.squared < pair.nearest.squared { return CellularPair(site, pair.nearest); }
    if site.squared < pair.second.squared { return CellularPair(pair.nearest, site); }
    return pair;
}

fn cellular_row(
    pair: CellularPair,
    row: f32,
    cell: vec2f,
    within: vec2f,
    seed: u32,
    turn: f32,
) -> CellularPair {
    var nearer = pair;
    nearer = cellular_nearer(nearer, cellular_site(vec2f(-2.0, row), cell, within, seed, turn));
    nearer = cellular_nearer(nearer, cellular_site(vec2f(-1.0, row), cell, within, seed, turn));
    nearer = cellular_nearer(nearer, cellular_site(vec2f(0.0, row), cell, within, seed, turn));
    nearer = cellular_nearer(nearer, cellular_site(vec2f(1.0, row), cell, within, seed, turn));
    nearer = cellular_nearer(nearer, cellular_site(vec2f(2.0, row), cell, within, seed, turn));
    return nearer;
}

fn generate(uv: vec2f) -> vec4f {
    let seed = builtin_seed(params.seed);
    let p = generator_point(uv, params.offset, params.rotation) * params.scale;
    let cell = floor(p);
    let within = p - cell;
    let turn = fract(params.evolution * (1.0 / 360.0));
    let far = CellularSite(vec2f(0.0), 64.0, 0.0);
    var pair = CellularPair(far, far);
    pair = cellular_row(pair, -2.0, cell, within, seed, turn);
    pair = cellular_row(pair, -1.0, cell, within, seed, turn);
    pair = cellular_row(pair, 0.0, cell, within, seed, turn);
    pair = cellular_row(pair, 1.0, cell, within, seed, turn);
    pair = cellular_row(pair, 2.0, cell, within, seed, turn);
    let distance_to_nearest = sqrt(pair.nearest.squared);
    var value = distance_to_nearest;
    if params.kind == 1u {
        value = sqrt(pair.second.squared) - distance_to_nearest;
    } else if params.kind == 2u {
        let apart = max(length(pair.second.offset - pair.nearest.offset), 0.0000001);
        let to_border = (pair.second.squared - pair.nearest.squared) / (2.0 * apart);
        let pixel = generator_pixel() * params.scale;
        let inside = clamp(0.5 + to_border / pixel, 0.0, 1.0);
        value = mix(pair.second.grey, pair.nearest.grey, inside);
    }
    value = clamp(value, 0.0, 1.0);
    if params.invert != 0u { value = 1.0 - value; }
    return vec4f(value, value, value, 1.0);
}
