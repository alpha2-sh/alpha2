fn lens_flare_ghost(
    p: vec2f,
    axis: vec2f,
    along: f32,
    radius: f32,
    count: f32,
    index: f32,
) -> f32 {
    let weight = clamp(count - index, 0.0, 1.0);
    let distance_to_ghost = length(p - axis * along);
    return weight * (1.0 - builtin_smoothstep(radius * 0.5, radius, distance_to_ghost));
}

fn effect(uv: vec2f, src: vec4f) -> vec4f {
    let aspect = builtin_aspect();
    let p = (uv - params.center) * aspect;
    let axis = (vec2f(0.5) - params.center) * aspect;
    let s = params.size;
    let squared = dot(p, p);
    let core = exp(-squared / (0.0016 * s * s));
    let halo = 0.4 * exp(-squared / (0.09 * s * s));
    let ring_offset = (sqrt(squared) - 0.6 * s) / (0.03 * s);
    let ring = 0.12 * exp(-ring_offset * ring_offset);
    let thin = p.y / (0.01 * s);
    let streak = params.streak * exp(-abs(p.x) / (1.5 * s)) * exp(-thin * thin);
    let n = params.ghosts;
    var ghosts = vec3f(1.0, 0.8, 0.5) * (0.3 * lens_flare_ghost(p, axis, 0.35, 0.1 * s, n, 0.0));
    ghosts += vec3f(0.6, 1.0, 0.7) * (0.15 * lens_flare_ghost(p, axis, 0.65, 0.2 * s, n, 1.0));
    ghosts += vec3f(0.6, 0.8, 1.0) * (0.35 * lens_flare_ghost(p, axis, 1.2, 0.08 * s, n, 2.0));
    ghosts += vec3f(1.0, 0.6, 0.8) * (0.12 * lens_flare_ghost(p, axis, 1.45, 0.28 * s, n, 3.0));
    ghosts += vec3f(0.8, 1.0, 0.6) * (0.22 * lens_flare_ghost(p, axis, 1.7, 0.14 * s, n, 4.0));
    ghosts += vec3f(0.5, 0.7, 1.0) * (0.08 * lens_flare_ghost(p, axis, 2.0, 0.4 * s, n, 5.0));
    ghosts += vec3f(1.0, 0.7, 0.4) * (0.18 * lens_flare_ghost(p, axis, 2.4, 0.18 * s, n, 6.0));
    ghosts += vec3f(0.7, 0.6, 1.0) * (0.06 * lens_flare_ghost(p, axis, 2.9, 0.56 * s, n, 7.0));
    let light = vec3f(core + halo + ring + streak) + ghosts;
    let flare = clamp(
        params.color.rgb * light * (params.intensity * params.color.a),
        vec3f(0.0),
        vec3f(1.0),
    );
    let rgb = builtin_straight(src);
    return builtin_output(vec3f(1.0) - (vec3f(1.0) - rgb) * (vec3f(1.0) - flare), src.a);
}
