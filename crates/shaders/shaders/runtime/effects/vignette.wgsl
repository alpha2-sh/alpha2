fn effect(uv: vec2f, src: vec4f) -> vec4f {
    let classic = all(params.center == vec2f(0.5)) && params.roundness == 0.0
        && all(params.color == vec4f(0.0, 0.0, 0.0, 1.0));
    if classic {
        let distance_from_center = distance(uv, vec2f(0.5)) * 1.41421356;
        let shade = 1.0 - params.amount * smoothstep(
            params.radius - params.softness,
            params.radius + params.softness,
            distance_from_center,
        );
        return vec4f(src.rgb * shade, src.a);
    }
    let aspect = builtin_aspect();
    let circle = aspect * (2.0 / length(aspect));
    let scale = mix(vec2f(1.41421356), circle, params.roundness);
    let distance_from_center = length((uv - params.center) * scale);
    let shade = 1.0 - params.amount * smoothstep(
        params.radius - params.softness,
        params.radius + params.softness,
        distance_from_center,
    );
    let rgb = builtin_straight(src);
    return builtin_output(mix(rgb, params.color.rgb, (1.0 - shade) * params.color.a), src.a);
}
