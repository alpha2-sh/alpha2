//! Reads the project updates `alpha2/project-parts` cuts.

use alpha2_model::{LeftOut, ProjectParts, ValidProject};

use crate::error::Alpha2Error;

/// One element left out of a project, a `ProjectPart` of `alpha2/project-parts`.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ProjectPart {
    /// Stands for this content at the player until it shows a project without it.
    pub key: u64,
    /// The element's JSON.
    pub json: String,
    /// JSON of the list of what [`Self::json`] leaves out itself, as
    /// [`crate::Player::update_parts`] takes it; nothing when absent.
    #[uniffi(default = None)]
    pub left_out: Option<String>,
}

pub(crate) fn load_text(json: &str) -> Result<ValidProject, Alpha2Error> {
    ValidProject::from_json(json).map_err(|error| Alpha2Error::invalid(error.to_string()))
}

pub(crate) fn load_parts(
    previous: Option<&ProjectParts>,
    json: &str,
    left_out: &str,
    parts: &[ProjectPart],
) -> Result<ProjectParts, Alpha2Error> {
    let left_out = left_out_list(left_out)?;
    let left_out_of_parts = parts
        .iter()
        .map(|part| {
            part.left_out
                .as_deref()
                .map_or_else(|| Ok(Vec::new()), left_out_list)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let parts = parts
        .iter()
        .zip(&left_out_of_parts)
        .map(|(part, left_out)| alpha2_model::ProjectPart {
            key: part.key,
            json: &part.json,
            left_out,
        })
        .collect::<Vec<_>>();
    ProjectParts::load(previous, json, &left_out, &parts)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))
}

fn left_out_list(json: &str) -> Result<Vec<LeftOut>, Alpha2Error> {
    serde_json::from_str(json).map_err(|error| {
        Alpha2Error::invalid(format!("invalid list of left out project parts: {error}"))
    })
}

#[cfg(test)]
pub(crate) mod cut {
    use std::hash::{DefaultHasher, Hash, Hasher};

    use serde_json::{Value, json};

    use super::ProjectPart;
    use crate::{Alpha2Error, Player, PlayerRequest};

    pub(crate) fn cut(
        project_json: &str,
        holds: impl Fn(u64) -> bool,
    ) -> (String, String, Vec<ProjectPart>) {
        let mut project: Value = serde_json::from_str(project_json).expect("JSON");
        let tracks = project["timeline"]["tracks"].as_array().map_or(0, Vec::len);
        let places = ["sources", "effect_resources", "compositions", "data"]
            .map(|list| format!("/{list}"))
            .into_iter()
            .chain((0..tracks).map(|track| format!("/timeline/tracks/{track}/clips")));
        let (mut left_out, mut parts) = (Vec::new(), Vec::new());
        for place in places {
            let Some(Value::Array(list)) = project.pointer_mut(&place) else {
                continue;
            };
            for (index, element) in std::mem::take(list).into_iter().enumerate() {
                let json = element.to_string();
                let mut hasher = DefaultHasher::new();
                json.hash(&mut hasher);
                let key = hasher.finish();
                left_out.push(json!({"place": place, "index": index, "key": key}));
                if !holds(key) {
                    parts.push(ProjectPart {
                        key,
                        json,
                        left_out: None,
                    });
                }
            }
        }
        (
            project.to_string(),
            Value::from(left_out).to_string(),
            parts,
        )
    }

    #[derive(Clone, Copy, Debug)]
    pub(crate) enum By {
        Text,
        Parts,
    }

    impl By {
        pub(crate) const EACH: [Self; 2] = [Self::Text, Self::Parts];

        pub(crate) fn update(
            self,
            player: &Player,
            request: PlayerRequest,
        ) -> Result<(), Alpha2Error> {
            match self {
                Self::Text => player.update(request),
                Self::Parts => {
                    let (project_json, left_out, parts) =
                        cut(&request.project_json, |part| player.holds(part));
                    let request = PlayerRequest {
                        project_json,
                        ..request
                    };
                    player.update_parts(request, left_out, parts)
                }
            }
        }
    }
}
