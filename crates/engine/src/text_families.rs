use alpha2_eval::{EvaluatedLayout, EvaluatedNode, EvaluatedText, NodeContent};
use alpha2_model::{TextContent, TextRun, TextRunStyle, TextStyle};

pub(crate) fn text_families<'t>(
    content: &'t TextContent,
    style: &'t TextStyle,
    add: &mut impl FnMut(&'t str),
) {
    let TextStyle {
        font_family,
        font_size: _,
        fill: _,
        line_height: _,
        letter_spacing: _,
        font_weight: _,
        font_synthesis_weight: _,
        embolden: _,
        font_style: _,
        underline: _,
        line_through: _,
        align: _,
        max_width: _,
        max_height: _,
        font_size_fit: _,
        line_clamp: _,
        position: _,
        anchor: _,
        strokes: _,
        shadows: _,
        background: _,
        highlight: _,
        animators: _,
        animator_grouping: _,
        animator_pivot: _,
    } = style;
    content_families(content, font_family.as_deref(), add);
}

pub(crate) fn layout_families<'t>(layout: &'t EvaluatedLayout, add: &mut impl FnMut(&'t str)) {
    let EvaluatedLayout {
        root,
        time: _,
        key: _,
    } = layout;
    node_families(root, add);
}

fn node_families<'t>(node: &'t EvaluatedNode, add: &mut impl FnMut(&'t str)) {
    let EvaluatedNode {
        layout: _,
        paint: _,
        visual: _,
        clip: _,
        blend_mode: _,
        clip_path: _,
        content,
    } = node;
    match content {
        NodeContent::Empty | NodeContent::Shape(_) | NodeContent::Image(_) => {}
        NodeContent::Children(children) => {
            for child in children {
                node_families(child, add);
            }
        }
        NodeContent::Text(text) => {
            let EvaluatedText {
                content,
                font_family,
                font_size: _,
                fill: _,
                line_height: _,
                letter_spacing: _,
                font_weight: _,
                font_synthesis_weight: _,
                embolden: _,
                text_align: _,
                strokes: _,
                shadows: _,
                animators: _,
                animator_grouping: _,
                animator_pivot: _,
                advance_headroom: _,
                font_size_fit: _,
                line_clamp: _,
                separate_characters: _,
            } = &**text;
            content_families(content, font_family.as_deref(), add);
        }
    }
}

fn content_families<'t>(
    content: &'t TextContent,
    family: Option<&'t str>,
    add: &mut impl FnMut(&'t str),
) {
    if content.is_empty() {
        return;
    }
    if let Some(family) = family {
        add(family);
    }
    let TextContent::Runs(runs) = content else {
        return;
    };
    for run in runs {
        let TextRun {
            text,
            class: _,
            time: _,
            style,
            generated: _,
        } = run;
        let Some(style) = style.as_ref().filter(|_| !text.is_empty()) else {
            continue;
        };
        let TextRunStyle {
            font_family,
            font_weight: _,
            font_synthesis_weight: _,
            font_style: _,
            font_scale: _,
            letter_spacing: _,
            fill: _,
            strokes: _,
            background_color: _,
            background: _,
            shadows: _,
            underline: _,
            line_through: _,
        } = style;
        if let Some(Some(family)) = font_family {
            add(family);
        }
    }
}
