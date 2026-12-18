use super::*;
use alpha2_render::InputSpec;

#[test]
fn parses_the_typescript_wire_schema() {
    let definition = EffectRequest::parse(
        r#"{
            "id":"example.tint","version":1,"kind":"effect",
            "params":[{
                "name":"tint","type":"color","default":[1,0.5,0.25,1],
                "unit":"color"
            }],
            "wgslBody":"fn effect(uv: vec2f, src: vec4f) -> vec4f { return src; }"
        }"#,
    )
    .expect("valid wire definition");
    assert_eq!(definition.id, "example.tint");
    assert_eq!(definition.inputs, []);
    assert_eq!(definition.params.len(), 1);
    assert_eq!(definition.tier_min, CapabilityTier::TierB);
}

#[test]
fn parses_named_inputs_and_refuses_an_input_count() {
    let definition = EffectRequest::parse(
        r#"{
            "id":"example.displace","version":1,"kind":"effect",
            "inputs":[{"name":"map"}],
            "wgslBody":"fn effect(uv: vec2f, src: vec4f) -> vec4f { return sample_map(uv); }"
        }"#,
    )
    .expect("valid wire definition");
    assert_eq!(definition.inputs, [InputSpec { name: "map".into() }]);
    let error = EffectRequest::parse(
        r#"{"id":"old","version":1,"kind":"effect","inputs":1,"wgslBody":""}"#,
    )
    .expect_err("a count is not a list of inputs");
    assert!(error.contains("invalid type"), "{error}");
    let error = EffectRequest::parse(
        r#"{"id":"odd","version":1,"kind":"effect","inputs":[{"name":"map","wrap":"repeat"}],"wgslBody":""}"#,
    )
    .expect_err("an input has only a name");
    assert!(error.contains("unknown field"), "{error}");
}

#[test]
fn parses_a_generator_and_refuses_another_kind() {
    let definition = EffectRequest::parse(
        r#"{
            "id":"example.stripes","version":1,"kind":"generator",
            "wgslBody":"fn generate(uv: vec2f) -> vec4f { return vec4f(fract(uv.x * 8.0)); }"
        }"#,
    )
    .expect("valid wire definition");
    assert_eq!(definition.kind, EffectKind::Generator);
    let error = EffectRequest::parse(r#"{"id":"odd","version":1,"kind":"source","wgslBody":""}"#)
        .expect_err("a kind the engine has not");
    assert!(error.contains("unknown variant"), "{error}");
}

#[test]
fn rejects_a_default_with_the_wrong_shape() {
    let error = EffectRequest::parse(
        r#"{
            "id":"bad","version":1,"kind":"effect",
            "params":[{"name":"offset","type":"vec2","default":[1],"unit":"normalized"}],
            "wgslBody":""
        }"#,
    )
    .expect_err("wrong vector shape is rejected");
    assert!(error.contains("offset"));
}

#[test]
fn refuses_an_unknown_top_level_field() {
    for field in [r#""tierMIn":"a""#, r#""licence":"MIT""#] {
        let error = EffectRequest::parse(&format!(
            r#"{{"id":"a.b","version":1,"kind":"effect","wgslBody":"",{field}}}"#
        ))
        .expect_err("a field the definition has not");
        assert!(error.contains("unknown field"), "{error}");
    }
}

#[test]
fn refuses_an_unknown_field_in_a_parameter_or_a_resource() {
    for json in [
        r#"{"id":"a.b","version":1,"kind":"effect","wgslBody":"",
            "params":[{"name":"x","type":"float","default":0,"unit":"normalized","stpe":0.1}]}"#,
        r#"{"id":"a.b","version":1,"kind":"effect","wgslBody":"",
            "resources":[{"name":"look","kind":"lut3d","size":33}]}"#,
    ] {
        let error = EffectRequest::parse(json).expect_err("a field the definition has not");
        assert!(error.contains("unknown field"), "{error}");
    }
}

#[test]
fn parses_a_definition_with_every_optional_field() {
    let definition = EffectRequest::parse(
        r#"{
            "id":"example.grade","version":3,"kind":"effect",
            "inputs":[{"name":"map"}],
            "params":[{
                "name":"amount","type":"enum","default":1,"min":0,"max":2,"step":1,
                "unit":"enum","enumValues":["low","mid","high"]
            }],
            "resources":[{"name":"look","kind":"lut3d"}],
            "wgslBody":"fn effect(uv: vec2f, src: vec4f) -> vec4f { return src; }",
            "tierMin":"a",
            "license":"MIT"
        }"#,
    )
    .expect("every optional field is a field of the definition");
    assert_eq!(definition.tier_min, CapabilityTier::TierA);
    assert_eq!(definition.license.as_deref(), Some("MIT"));
    assert_eq!(definition.params[0].enum_values, ["low", "mid", "high"]);
    assert_eq!(definition.resources.len(), 1);
}
