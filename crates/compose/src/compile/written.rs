use serde_json::Value;

use crate::ComposeError;
use crate::lower::{BoxContent, BoxKid, BoxTree};

const SAME_NAME_IN_A_TEXT: [&str; 5] = ["text", "font_size", "font_family", "strokes", "shadows"];

pub(super) fn written(tree: &BoxTree, at: &str) -> String {
    let at = at.strip_prefix("root").unwrap_or(at);
    let Some((0, mut rest)) = child_index(at) else {
        return tree.path.clone();
    };
    let mut place = Written {
        tree: Some(tree),
        kid: None,
        path: &tree.path,
    };
    while let Some((index, below)) = child_index(rest) {
        let Some(kid) = place.tree.and_then(|tree| tree.children.get(index)) else {
            break;
        };
        rest = below;
        place = Written {
            tree: match &kid.content {
                BoxContent::Tree(tree) => Some(tree),
                _ => None,
            },
            kid: Some(kid),
            path: match &kid.content {
                BoxContent::Tree(tree) => &tree.path,
                BoxContent::Native(visual) => &visual.head.path,
                BoxContent::Foreign(prim, _) => &prim.head().path,
            },
        };
    }
    place.field(rest.strip_prefix('.').unwrap_or(rest))
}

pub(super) fn refusal(tree: &BoxTree, error: &ComposeError) -> ComposeError {
    ComposeError::new(&written(tree, &error.path), error.message.clone())
}

struct Written<'a> {
    tree: Option<&'a BoxTree>,
    kid: Option<&'a BoxKid>,
    path: &'a str,
}

impl Written<'_> {
    fn field(&self, at: &str) -> String {
        let end = at.find(['.', '[']).unwrap_or(at.len());
        let (name, rest) = at.split_at(end);
        if let Some(kid) = self.kid
            && let Some(value) = kid.item.get(name)
        {
            return format!("{}.box.{name}{}", kid.path, held(value, rest));
        }
        if let Some(tree) = self.tree {
            if let Some(value) = tree.css.get(name) {
                return format!("{}.{name}{}", self.path, held(value, rest));
            }
            let set_apart = match name {
                "background" => tree.background.is_some(),
                "border" => tree.border.is_some(),
                "children" => true,
                _ => false,
            };
            if set_apart {
                return format!("{}.{name}", self.path);
            }
        } else if SAME_NAME_IN_A_TEXT.contains(&name) {
            return format!("{}.{name}", self.path);
        }
        self.path.to_owned()
    }
}

fn child_index(at: &str) -> Option<(usize, &str)> {
    let inside = at.strip_prefix('.').unwrap_or(at);
    let (index, rest) = inside.strip_prefix("children[")?.split_once(']')?;
    Some((index.parse().ok()?, rest))
}

fn held<'a>(value: &Value, rest: &'a str) -> &'a str {
    let mut value = value;
    let mut length = 0;
    while length < rest.len() {
        let left = &rest[length..];
        let (step, inner) = if let Some(index) = left.strip_prefix('[') {
            let Some((index, _)) = index.split_once(']') else {
                break;
            };
            let inner = index.parse::<usize>().ok().and_then(|at| value.get(at));
            (index.len() + 2, inner)
        } else {
            let name = left.strip_prefix('.').unwrap_or(left);
            let name = &name[..name.find(['.', '[']).unwrap_or(name.len())];
            (left.len().min(name.len() + 1), value.get(name))
        };
        let Some(inner) = inner else {
            break;
        };
        value = inner;
        length += step;
    }
    &rest[..length]
}
