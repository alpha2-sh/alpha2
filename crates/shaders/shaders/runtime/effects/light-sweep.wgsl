fn effect(uv: vec2f, src: vec4f) -> vec4f {
    let aspect = builtin_aspect();
    let turned = radians(params.angle);
    let normal = vec2f(cos(turned), sin(turned));
    let offset = (uv - params.center) * aspect;
    let across = abs(offset.x * normal.x + offset.y * normal.y);
    let half_width = params.width * 0.5;
    var band = max(1.0 - across / half_width, 0.0);
    if params.shape == 1u {
        band = band * band * (3.0 - 2.0 * band);
    } else if params.shape == 2u {
        let footprint = (abs(normal.x) + abs(normal.y)) / resolution().y;
        band = clamp((half_width - across) / footprint + 0.5, 0.0, 1.0);
    }
    let reach = vec2f(params.edge_thickness) / aspect;
    let inner = min(
        min(sample_src(uv + vec2f(reach.x, 0.0)).a, sample_src(uv - vec2f(reach.x, 0.0)).a),
        min(sample_src(uv + vec2f(0.0, reach.y)).a, sample_src(uv - vec2f(0.0, reach.y)).a),
    );
    let edge = clamp(src.a - inner, 0.0, 1.0);
    let strength = band * (params.intensity + params.edge_intensity * edge) * params.color.a;
    return builtin_output(builtin_straight(src) + params.color.rgb * strength, src.a);
}
