use std::collections::BTreeMap;

use serde_json::json;

use super::*;

fn held(context: &Context<'_>) -> String {
    let made_by = context.made_by.iter().collect::<BTreeMap<_, _>>();
    let ids = [
        format!("{:?}", context.sources.clone().into_vec()),
        format!("{:?}", context.compositions.clone().into_vec()),
        format!("{:?} {:?}", context.media_sources, context.assets),
        format!("{:?}", context.blur_compositions),
        format!("{:?}", context.adjustment_source),
        format!("{made_by:?}"),
        format!("{:?}", context.warnings.len()),
    ];
    let next = (
        context.next_source,
        context.next_clip,
        context.next_composition,
    );
    format!("{} {next:?}", ids.join("\n"))
}

#[test]
fn a_rewound_context_holds_what_it_held() {
    let facts: Facts = serde_json::from_value(json!({"media": {
        "kept.png": {"width": 512, "height": 512},
        "dropped.png": {"width": 512, "height": 512},
        "short.mp4": {"width": 640, "height": 360, "frame_rate": {"num": 30, "den": 1},
            "duration_ticks": 120_000, "has_audio": true},
    }}))
    .expect("facts");
    let blurred = |path: &str, radius: f64| json!({"type": "media", "path": path, "blur": radius});
    let node = |children: serde_json::Value| -> crate::spec::Node {
        serde_json::from_value(json!({"type": "stack", "duration": 5, "children": children}))
            .expect("a node")
    };
    let kept = node(json!([blurred("kept.png", 0.02)]));
    let dropped = node(json!([
        blurred("kept.png", 0.02),
        blurred("dropped.png", 0.03),
        {"type": "media", "path": "short.mp4", "duration": 1,
            "enter": {"type": "fade", "duration": 0.8}, "exit": {"type": "fade", "duration": 0.8}},
        {"type": "adjustment", "effects": [
            {"effect": "gaussian-blur", "radius": 0.01}]},
    ]));
    let spec: VideoSpec =
        serde_json::from_value(json!({"body": {"type": "color", "color": "#000000"}}))
            .expect("a spec");
    let mut context = Context::new(&spec, &facts, &[]).expect("a context");
    let slot = Slot {
        start: 0,
        len: 600_000,
        rect: context.canvas_rect(),
        hold: Hold::None,
        ramp: None,
        owners: BTreeSet::new(),
        motions: Vec::new(),
        pending: Vec::new(),
        delay: 0,
    };
    let kept = context.lower(&kept, "kept").expect("lowers");
    let dropped = context.lower(&dropped, "dropped").expect("lowers");
    context
        .emit(&kept, &slot, &mut Lanes::default())
        .expect("emits");
    let before = held(&context);
    let mark = context.mark();
    let emitted = |context: &mut Context<'_>| {
        let mut lanes = Lanes::default();
        context.emit(&dropped, &slot, &mut lanes).expect("emits");
        format!("{lanes:?} {}", held(context))
    };
    let first = emitted(&mut context);
    assert!(context.adjustment_source.is_some());
    assert_eq!(context.blur_compositions.len(), 2);
    assert_eq!(context.media_sources.len(), 3);
    assert_eq!(context.warnings.len(), 1);
    context.rewind(&mark);
    assert_eq!(held(&context), before);
    assert_eq!(emitted(&mut context), first);
}
