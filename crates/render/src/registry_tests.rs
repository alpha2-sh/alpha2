use super::*;

#[test]
fn uniform_members_receive_stable_sixteen_byte_slots() {
    let params = vec![
        ParamSpec {
            name: "radius".into(),
            param_type: ParamType::Float,
            default: ParamValue::Float(0.1),
            min: Some(0.0),
            max: Some(1.0),
            step: Some(0.01),
            unit: ParamUnit::Normalized,
            enum_values: Vec::new(),
            description: None,
        },
        ParamSpec {
            name: "tint".into(),
            param_type: ParamType::Color,
            default: ParamValue::Color([1.0; 4]),
            min: None,
            max: None,
            step: None,
            unit: ParamUnit::Color,
            enum_values: Vec::new(),
            description: None,
        },
    ];
    assert_eq!(
        uniform_layout(&params),
        UniformLayout {
            fields: vec![
                UniformField {
                    name: "radius".into(),
                    offset: 0,
                    size: 16,
                },
                UniformField {
                    name: "tint".into(),
                    offset: 16,
                    size: 16,
                },
            ],
            size: 32,
        }
    );
}

#[test]
fn a_color_parameter_must_be_a_color() {
    let color = |unit| ParamSpec {
        name: "tint".into(),
        param_type: ParamType::Color,
        default: ParamValue::Color([0.0, 0.2, 0.4, 0.0]),
        min: None,
        max: None,
        step: None,
        unit,
        enum_values: Vec::new(),
        description: None,
    };
    assert!(validate_param(&color(ParamUnit::Color)).is_ok());
    // Colors interpolate premultiplied, which is wrong for four non-color numbers.
    assert!(validate_param(&color(ParamUnit::Normalized)).is_err());
}

#[test]
fn runtime_wgsl_rejects_unbounded_or_resource_declaring_code() {
    for body in [
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { loop {} }",
        "@group(1) @binding(0) var extra: texture_2d<f32>;",
        "fn effect() { var<storage> data: array<u32>; }",
    ] {
        assert!(validate_wgsl_body(body).is_err(), "accepted {body}");
    }
    assert!(
        validate_wgsl_body("fn effect(uv: vec2f, src: vec4f) -> vec4f { return src; }").is_ok()
    );
}

#[test]
fn a_call_chain_that_inlines_exponentially_is_refused_at_registration() {
    // Under a kilobyte with no loop, yet 2^(depth + 1) bodies once inlined; drivers take tens of
    // seconds to compile depth 14-15.
    let chain = crate::call_budget::call_chain;
    assert!(validate_wgsl_body(&chain(12)).is_ok());
    for depth in [13, 14, 16] {
        let body = chain(depth);
        assert!(body.len() < 1024, "{} bytes", body.len());
        let error = validate_wgsl_body(&body).expect_err("an exponential chain");
        let message = format!("{error:?}");
        assert!(
            message.contains("function effect runs") && message.contains("at most 8192"),
            "{message}"
        );
    }
    let mut definitions = crate::builtins::internal_effect_definitions();
    definitions.extend(crate::builtin_effect_definitions());
    definitions.extend(crate::builtin_transition_definitions());
    definitions.extend(crate::builtin_generator_definitions());
    for definition in definitions {
        assert!(
            validate_wgsl_body(&definition.wgsl_body).is_ok(),
            "{}",
            definition.id
        );
    }
}

/// The doubling chain of `call_budget::call_chain`, with each function named by `name` and
/// `gap` between a callee and its `(`.
fn spelled_call_chain(depth: usize, name: impl Fn(usize) -> String, gap: &str) -> String {
    let base = format!(
        "fn {}(x: f32) -> f32 {{ return fract(x * 1.0001 + 0.37); }}\n",
        name(0)
    );
    let levels = (1..=depth).map(|level| {
        let callee = name(level - 1);
        format!(
            "fn {}(x: f32) -> f32 {{ return {callee}{gap}({callee}{gap}(x)); }}\n",
            name(level)
        )
    });
    let effect = format!(
        "fn effect(uv: vec2f, src: vec4f) -> vec4f {{ return vec4f({}{gap}(uv.x), src.g, src.b, src.a); }}",
        name(depth)
    );
    std::iter::once(base)
        .chain(levels)
        .chain([effect])
        .collect()
}

#[test]
fn runtime_effect_code_outside_comments_is_ascii() {
    let refused = |body: &str| {
        let error = validate_wgsl_body(body).expect_err("non-ASCII code");
        assert!(
            error.messages[0]
                .message
                .contains("a runtime effect's code is ASCII"),
            "{error:?}"
        );
    };
    let ascii = |level: usize| format!("f{level}");
    assert_eq!(
        spelled_call_chain(13, ascii, ""),
        crate::call_budget::call_chain(13)
    );
    refused(&spelled_call_chain(
        13,
        |level| format!("\u{e9}{level}"),
        "",
    ));
    refused(&spelled_call_chain(13, ascii, "\u{200e}"));
    refused(&spelled_call_chain(13, ascii, "\u{200f}"));
    refused(
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { var acc = 0.0; for (var i = 0u; i < 4u; i++) { i\u{200e}= 0u; acc += 1.0; } return vec4f(acc); }",
    );
    assert_eq!(
        validate_wgsl_body(
            "// d\u{e9}grad\u{e9} \u{2014} \u{200e}\nfn effect(uv: vec2f, src: vec4f) -> vec4f { /* \u{e9}t\u{e9} */ return src; }"
        ),
        Ok(())
    );
}

#[test]
fn a_body_cannot_name_what_the_wrapper_declares() {
    // A body that could assign the loop guard would reset it and never end.
    for body in [
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { var acc = 0.0; for (var i = 0; true; i++) { alpha2_loop_0 = 0u; acc += 1.0; } return vec4f(acc); }",
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { var acc = 0.0; for (var i = 0; true; alpha2_loop_0 = 0u) { acc += 1.0; } return vec4f(acc); }",
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { var acc = 0.0; for (;;) { alpha2_budget = 1024u; acc += 1.0; } return vec4f(acc); }",
        "fn alpha2_fs() {} fn effect(uv: vec2f, src: vec4f) -> vec4f { return src; }",
    ] {
        let error = validate_wgsl_body(body).expect_err(body);
        assert!(error.messages[0].message.contains("reserved"), "{error:?}");
    }
    // Only identifiers count: comments may mention the name, and other words may contain the
    // prefix.
    assert_eq!(
        validate_wgsl_body(
            "// alpha2_budget\nfn effect(uv: vec2f, src: vec4f) -> vec4f { let my_alpha2_x = 1.0; return src * my_alpha2_x; }"
        ),
        Ok(())
    );
    assert!(!valid_wgsl_identifier("alpha2_strength"));
}

#[test]
fn a_statement_is_limited_in_operators_not_delimiters() {
    let chain = |operands: usize| {
        format!(
            "fn effect(uv: vec2f, src: vec4f) -> vec4f {{ let x = src.r; return vec4f({}); }}",
            vec!["x"; operands].join("+")
        )
    };
    assert!(validate_wgsl_body(&chain(3_000)).is_err());
    assert_eq!(validate_wgsl_body(&chain(200)), Ok(()));
    let split = format!(
        "fn effect(uv: vec2f, src: vec4f) -> vec4f {{ var x = src.r; {} return vec4f(x); }}",
        "x = x+x+x+x+x+x+x+x+x+x+x+x+x+x+x+x+x+x+x+x;".repeat(100)
    );
    assert_eq!(validate_wgsl_body(&split), Ok(()));
}

fn else_if_chain(arms: usize) -> String {
    format!(
        "if b {{ x += 1.0; }}{}",
        "else if b { x += 1.0; }".repeat(arms - 1)
    )
}

fn in_effect(code: &str) -> String {
    format!(
        "fn effect(uv: vec2f, src: vec4f) -> vec4f {{ let b = src.a > 2.0; var x = src.r; \
         {code} return vec4f(x); }}"
    )
}

#[test]
fn each_arm_of_an_else_if_chain_nests_one_level() {
    let error = validate_wgsl_body(&in_effect(&else_if_chain(70))).expect_err("70 arms");
    assert!(error.messages[0].message.contains("switch"), "{error:?}");
    assert_eq!(validate_wgsl_body(&in_effect(&else_if_chain(40))), Ok(()));
    assert_eq!(
        validate_wgsl_body(&in_effect(&else_if_chain(20).repeat(4))),
        Ok(())
    );
    assert_eq!(
        validate_wgsl_body(&in_effect(&format!(
            "{} else {{ x = 0.0; }}",
            else_if_chain(62)
        ))),
        Ok(())
    );
    // The body of a deep arm starts at that arm's depth.
    let nested = format!(
        "{} else if b {{ {} }}",
        else_if_chain(39),
        else_if_chain(30)
    );
    assert!(validate_wgsl_body(&in_effect(&nested)).is_err());
}

#[test]
fn array_sizes_are_literal_and_bounded() {
    let body = |declaration: &str| {
        format!(
            "{declaration}\nfn effect(uv: vec2f, src: vec4f) -> vec4f {{ \
             let i = u32(uv.x * 4.0) % 4u; return src + vec4f(f32(i)); }}"
        )
    };
    for refused in [
        "var<private> big: array<vec4f, 16777216>;",
        "var<private> big: array<array<vec4f, 16>, 16>;",
        "var<private> big: array<mat4x4f, 64>;",
        "const n = 4u;\nvar<private> big: array<vec4f, n>;",
        "var<private> big: array<vec4f, 2 * 2>;",
        "var<private> big: array<vec4f>;",
        "struct S { a: vec4f, }\nvar<private> big: array<S, 4>;",
        "const big = array(1.0, 2.0, 3.0);",
        &"var<private> a: array<f32, 2>;".repeat(33),
    ] {
        assert!(
            validate_wgsl_body(&body(refused)).is_err(),
            "accepted {refused}"
        );
    }
    for accepted in [
        "var<private> big: array<vec4f, 128>;",
        "var<private> big: array<array<vec4f, 8>, 16u>;",
        "var<private> big: array<mat4x4<f32>, 32>;",
        "const taps = array<vec2f, 3>(vec2f(0.0), vec2f(1.0), vec2f(2.0));",
    ] {
        assert_eq!(validate_wgsl_body(&body(accepted)), Ok(()), "{accepted}");
    }
}

#[test]
fn an_effect_is_checked_without_a_device_as_registration_checks_it() {
    let checked = check_effect(&definition(Vec::new(), Vec::new())).expect("a valid effect");
    assert!(checked.module.contains("fn effect("), "{}", checked.module);
    assert_eq!(checked.functions, 1);
    let refused = EffectDef {
        wgsl_body: "fn effect(uv: vec2f, src: vec4f) -> vec4f { loop { } }".into(),
        ..definition(Vec::new(), Vec::new())
    };
    assert_eq!(
        check_effect(&refused).map(drop),
        validate_definition(&refused)
    );
}

#[test]
fn delimiters_in_comments_are_not_counted() {
    // Balance is checked on code only; a comment may contain a half-open range.
    assert_eq!(
        validate_wgsl_body(
            "// hash to [0, 1)\nfn effect(uv: vec2f, src: vec4f) -> vec4f { /* ( */ return src; }"
        ),
        Ok(())
    );
    for body in [
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src; // }",
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src; /* } */",
    ] {
        assert!(validate_wgsl_body(body).is_err(), "accepted {body}");
    }
}

fn float_param(name: &str) -> ParamSpec {
    ParamSpec {
        name: name.into(),
        param_type: ParamType::Float,
        default: ParamValue::Float(0.5),
        min: Some(0.0),
        max: Some(1.0),
        step: Some(0.01),
        unit: ParamUnit::Normalized,
        enum_values: Vec::new(),
        description: None,
    }
}

fn lut(name: &str) -> ResourceSpec {
    ResourceSpec {
        name: name.into(),
        kind: EffectResourceKind::Lut3d,
    }
}

fn definition(params: Vec<ParamSpec>, resources: Vec<ResourceSpec>) -> EffectDef {
    EffectDef {
        id: "test.schema".into(),
        version: 1,
        kind: EffectKind::Effect,
        inputs: Vec::new(),
        params,
        resources,
        wgsl_body: "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src; }".into(),
        time_scale: None,
        tier_min: CapabilityTier::TierB,
        license: None,
        description: None,
    }
}

fn refusal(definition: &EffectDef) -> Option<String> {
    validate_definition(definition).err().map(|diagnostics| {
        diagnostics
            .messages
            .iter()
            .map(|message| message.message.clone())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

#[test]
#[allow(clippy::too_many_lines)]
fn every_schema_rule_refuses_what_it_names_and_accepts_its_boundary() {
    // Names are pasted into module-scope WGSL after the body's token checks, so the identifier rule
    // alone must stop a name from injecting code.
    let with = |edit: &dyn Fn(&mut EffectDef)| {
        let mut definition = definition(vec![float_param("amount")], vec![lut("grade")]);
        edit(&mut definition);
        definition
    };
    let param = |edit: &dyn Fn(&mut ParamSpec)| with(&|definition| edit(&mut definition.params[0]));
    let named = |name: &'static str| param(&move |param| param.name = name.into());
    let resource =
        |name: &'static str| with(&move |definition| definition.resources[0].name = name.into());
    let refused: Vec<(&str, EffectDef, &str)> = vec![
        (
            "empty id",
            with(&|d| d.id = String::new()),
            "effect id must contain",
        ),
        (
            "id with a space",
            with(&|d| d.id = "bad id".into()),
            "effect id must contain",
        ),
        (
            "id with a slash",
            with(&|d| d.id = "a/b".into()),
            "effect id must contain",
        ),
        (
            "time scale that names nothing",
            with(&|d| d.time_scale = Some("speed".into())),
            "time_scale names no float parameter: speed",
        ),
        (
            "time scale that is no float",
            with(&|d| {
                d.params.push(crate::builtins::boolean("lit", false));
                d.time_scale = Some("lit".into());
            }),
            "time_scale names no float parameter: lit",
        ),
        (
            "version 0",
            with(&|d| d.version = 0),
            "version must be non-zero",
        ),
        (
            "name declaring code",
            named("x: f32 }; fn spin() { loop {} } struct Pad { y"),
            "invalid WGSL parameter name",
        ),
        (
            "name with a colon",
            named("a:b"),
            "invalid WGSL parameter name",
        ),
        (
            "name with a brace",
            named("a}"),
            "invalid WGSL parameter name",
        ),
        (
            "name with a semicolon",
            named("a;b"),
            "invalid WGSL parameter name",
        ),
        (
            "name with a space",
            named("a b"),
            "invalid WGSL parameter name",
        ),
        (
            "non-ASCII name",
            named("größe"),
            "invalid WGSL parameter name",
        ),
        (
            "name starting with a digit",
            named("1x"),
            "invalid WGSL parameter name",
        ),
        ("empty name", named(""), "invalid WGSL parameter name"),
        (
            "reserved prefix",
            named("alpha2_amount"),
            "invalid WGSL parameter name",
        ),
        (
            "wrapper name params",
            named("params"),
            "invalid WGSL parameter name",
        ),
        (
            "wrapper name EffectParams",
            named("EffectParams"),
            "invalid WGSL parameter name",
        ),
        (
            "wrapper name sample_src",
            named("sample_src"),
            "invalid WGSL parameter name",
        ),
        (
            "duplicate parameter",
            with(&|d| d.params.push(float_param("amount"))),
            "duplicate parameter name",
        ),
        (
            "resource name declaring code",
            resource("x; fn spin() { loop {} } //"),
            "invalid or duplicate effect resource name",
        ),
        (
            "resource name with a colon",
            resource("a:b"),
            "invalid or duplicate effect resource name",
        ),
        (
            "resource name reserved",
            resource("alpha2_grade"),
            "invalid or duplicate effect resource name",
        ),
        (
            "resource named as a parameter",
            resource("amount"),
            "invalid or duplicate effect resource name",
        ),
        (
            "resource whose helper is the wrapper's sample_src",
            resource("src"),
            "invalid or duplicate effect resource name",
        ),
        (
            "duplicate resource",
            with(&|d| d.resources.push(lut("grade"))),
            "invalid or duplicate effect resource name",
        ),
        (
            "nine resources",
            with(&|d| d.resources = (0..9).map(|index| lut(&format!("lut{index}"))).collect()),
            "declares more than 8 resources",
        ),
        (
            "float with a vec2 default",
            param(&|p| p.default = ParamValue::Vec2([0.5; 2])),
            "incompatible type, default, and unit",
        ),
        (
            "float with a color unit",
            param(&|p| p.unit = ParamUnit::Color),
            "incompatible type, default, and unit",
        ),
        (
            "color with a normalized unit",
            param(&|p| {
                p.param_type = ParamType::Color;
                p.default = ParamValue::Color([1.0; 4]);
                (p.min, p.max, p.step) = (None, None, None);
            }),
            "incompatible type, default, and unit",
        ),
        (
            "NaN default",
            param(&|p| p.default = ParamValue::Float(f32::NAN)),
            "invalid numeric range",
        ),
        (
            "infinite minimum",
            param(&|p| p.min = Some(f32::NEG_INFINITY)),
            "invalid numeric range",
        ),
        (
            "infinite maximum",
            param(&|p| p.max = Some(f32::INFINITY)),
            "invalid numeric range",
        ),
        (
            "zero step",
            param(&|p| p.step = Some(0.0)),
            "invalid numeric range",
        ),
        (
            "negative step",
            param(&|p| p.step = Some(-0.1)),
            "invalid numeric range",
        ),
        (
            "inverted range",
            param(&|p| (p.min, p.max) = (Some(1.0), Some(0.0))),
            "invalid numeric range",
        ),
        (
            "bool with a range",
            param(&|p| {
                p.param_type = ParamType::Bool;
                p.default = ParamValue::Bool(true);
                p.unit = ParamUnit::Bool;
                (p.min, p.max, p.step) = (None, Some(1.0), None);
            }),
            "may declare a numeric range",
        ),
        (
            "default above the maximum",
            param(&|p| p.default = ParamValue::Float(1.5)),
            "outside its numeric range",
        ),
        (
            "default below the minimum",
            param(&|p| p.default = ParamValue::Float(-0.5)),
            "outside its numeric range",
        ),
        (
            "color default above 1",
            param(&|p| {
                p.param_type = ParamType::Color;
                p.default = ParamValue::Color([1.0, 1.5, 0.0, 1.0]);
                p.unit = ParamUnit::Color;
                (p.min, p.max, p.step) = (None, None, None);
            }),
            "must be inside 0..=1",
        ),
        (
            "enum without values",
            param(&|p| {
                p.param_type = ParamType::Enum;
                p.default = ParamValue::Enum(0);
                p.unit = ParamUnit::Enum;
                (p.min, p.max, p.step) = (None, None, None);
            }),
            "requires named values",
        ),
        (
            "enum default past its values",
            param(&|p| {
                p.param_type = ParamType::Enum;
                p.default = ParamValue::Enum(2);
                p.unit = ParamUnit::Enum;
                p.enum_values = vec!["a".into(), "b".into()];
                (p.min, p.max, p.step) = (None, None, None);
            }),
            "default is out of range",
        ),
    ];
    for (label, definition, expected) in &refused {
        let message = refusal(definition).unwrap_or_else(|| panic!("{label}: accepted"));
        assert!(message.contains(expected), "{label}: {message}");
    }
    let accepted: Vec<(&str, EffectDef)> = vec![
        ("the base definition", with(&|_| ())),
        ("underscore-led name", named("_amount")),
        ("name with digits", named("amount2")),
        (
            "name containing the prefix later",
            named("my_alpha2_amount"),
        ),
        (
            "id with every allowed symbol",
            with(&|d| d.id = "a-b_c.D9".into()),
        ),
        ("a transition", with(&|d| d.kind = EffectKind::Transition)),
        ("a generator", with(&|d| d.kind = EffectKind::Generator)),
        (
            "eight resources",
            with(&|d| d.resources = (0..8).map(|index| lut(&format!("lut{index}"))).collect()),
        ),
        (
            "default on the minimum",
            param(&|p| p.default = ParamValue::Float(0.0)),
        ),
        (
            "default on the maximum",
            param(&|p| p.default = ParamValue::Float(1.0)),
        ),
        (
            "an empty range",
            param(&|p| {
                (p.min, p.max, p.default) = (Some(0.5), Some(0.5), ParamValue::Float(0.5));
            }),
        ),
        (
            "no range",
            param(&|p| (p.min, p.max, p.step) = (None, None, None)),
        ),
        ("degrees", param(&|p| p.unit = ParamUnit::Degrees)),
        (
            "color at 0 and 1",
            param(&|p| {
                p.param_type = ParamType::Color;
                p.default = ParamValue::Color([0.0, 1.0, 0.0, 1.0]);
                p.unit = ParamUnit::Color;
                (p.min, p.max, p.step) = (None, None, None);
            }),
        ),
        (
            "enum default on its last value",
            param(&|p| {
                p.param_type = ParamType::Enum;
                p.default = ParamValue::Enum(1);
                p.unit = ParamUnit::Enum;
                p.enum_values = vec!["a".into(), "b".into()];
                (p.min, p.max, p.step) = (None, None, None);
            }),
        ),
    ];
    for (label, definition) in &accepted {
        assert_eq!(refusal(definition), None, "{label}");
    }
}

fn input(name: &str) -> InputSpec {
    InputSpec { name: name.into() }
}

#[test]
fn named_inputs_are_declared_by_effects_only() {
    // Transitions and generators have no node that could connect another image.
    for kind in [EffectKind::Transition, EffectKind::Generator] {
        let mut definition = definition(Vec::new(), Vec::new());
        definition.kind = kind;
        definition.inputs = vec![input("map")];
        let message = refusal(&definition).unwrap_or_else(|| panic!("{kind:?}: accepted"));
        assert!(
            message.contains("only effects declare named inputs"),
            "{message}"
        );
    }
    let mut effect = definition(Vec::new(), Vec::new());
    effect.inputs = vec![input("map")];
    assert_eq!(refusal(&effect), None);
}

#[test]
fn an_effect_declares_at_most_eight_named_inputs() {
    let mut definition = definition(Vec::new(), Vec::new());
    definition.inputs = (0..8).map(|index| input(&format!("in{index}"))).collect();
    assert_eq!(refusal(&definition), None);
    definition.inputs.push(input("in8"));
    let message = refusal(&definition).expect("nine inputs are refused");
    assert!(message.contains("more than 8 named inputs"), "{message}");
}

#[test]
fn an_input_name_may_not_shadow_a_parameter_resource_or_the_source() {
    let with_inputs = |names: &[&str]| {
        let mut definition = definition(vec![float_param("amount")], vec![lut("grade")]);
        definition.inputs = names.iter().map(|name| input(name)).collect();
        definition
    };
    for (label, names) in [
        ("a parameter's name", &["amount"][..]),
        ("a resource's name", &["grade"]),
        ("the source, whose sample_src is the prelude's", &["src"]),
        ("a reserved prefix", &["alpha2_x"]),
        ("code", &["x; fn spin() { loop {} } //"]),
        ("a duplicate", &["map", "map"]),
        ("an empty name", &[""]),
    ] {
        let message = refusal(&with_inputs(names)).unwrap_or_else(|| panic!("{label}: accepted"));
        assert!(
            message.contains("invalid or duplicate effect input name"),
            "{label}: {message}"
        );
    }
    // Only `sample_<name>` collides between a resource and an input; lookalike names are accepted.
    let alike = EffectDef {
        resources: vec![lut("size_a")],
        ..with_inputs(&["a", "input_b"])
    };
    assert_eq!(refusal(&alike), None);
}

#[test]
fn an_effect_without_named_inputs_generates_the_same_module() {
    // Input declarations come after the resources', so stripping them gives the module without
    // inputs.
    let builtin = crate::builtin_effect_definitions()
        .into_iter()
        .find(|definition| !definition.params.is_empty())
        .expect("a built-in with parameters");
    assert_eq!(builtin.inputs, []);
    let plain = build_shader(&builtin);
    let mut with_inputs = builtin.clone();
    with_inputs.inputs = vec![input("glow"), input("map")];
    let declarations = input_declarations(&with_inputs.inputs);
    let module = build_shader(&with_inputs);
    assert!(declarations.starts_with('\n'));
    assert!(module.contains(&declarations));
    assert_eq!(module.replacen(&declarations, "", 1), plain);
    assert!(!plain.contains("@binding(20)"));
    assert!(declarations.contains("@binding(20) var input_glow"));
    assert!(declarations.contains("@binding(21) var input_map"));
}

#[test]
fn the_render_scale_accessors_are_reserved() {
    for name in ["render_scale", "render_scale_fixed"] {
        assert!(
            refusal(&definition(vec![float_param(name)], Vec::new())).is_some(),
            "a parameter named {name} is accepted"
        );
        let body = format!(
            "fn {name}() -> f32 {{ return 2.0; }} fn effect(uv: vec2f, src: vec4f) -> vec4f {{ return src; }}"
        );
        let source = build_shader(&EffectDef {
            wgsl_body: body,
            ..definition(Vec::new(), Vec::new())
        });
        assert!(
            wgpu::naga::front::wgsl::parse_str(&source).is_err(),
            "a body defining {name} compiles"
        );
    }
}
