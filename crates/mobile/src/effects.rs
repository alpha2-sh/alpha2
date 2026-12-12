//! Runtime WGSL effects a request defines, registered as the desktop host registers them.

use std::collections::HashMap;

use alpha2_engine::{EngineError, EngineProject};
use alpha2_host_protocol::effect_request::EffectRequest;
use alpha2_render::{EffectDef, EffectId, Renderer};

use crate::error::Alpha2Error;

pub(crate) const CPU_RUNTIME_EFFECT: &str = "the CPU renderer runs no runtime WGSL effects";

type Key = (String, u32);

#[derive(Clone, Debug, Default)]
pub(crate) struct EffectSet {
    definitions: HashMap<Key, (String, EffectRequest)>,
}

impl EffectSet {
    pub(crate) fn parse(effects_json: Option<&str>) -> Result<Self, Alpha2Error> {
        let Some(json) = effects_json else {
            return Ok(Self::default());
        };
        let effects = serde_json::from_str::<Vec<EffectRequest>>(json)
            .map_err(|error| Alpha2Error::invalid(format!("effects: {error}")))?;
        let mut definitions = HashMap::<Key, (String, EffectRequest)>::new();
        for effect in effects {
            let key = (effect.id.clone(), effect.version);
            let definition = format!("{effect:?}");
            match definitions.get(&key) {
                Some((first, _)) if *first == definition => {}
                Some(_) => {
                    return Err(Alpha2Error::invalid(format!(
                        "effects defines {}@{} twice, differently",
                        key.0, key.1
                    )));
                }
                None => {
                    definitions.insert(key, (definition, effect));
                }
            }
        }
        Ok(Self { definitions })
    }
}

pub(crate) trait EffectRegistry {
    fn register(&self, effect: EffectDef) -> Result<(), String>;

    fn unregister(&self, id: &EffectId);
}

impl EffectRegistry for Renderer {
    fn register(&self, effect: EffectDef) -> Result<(), String> {
        pollster::block_on(self.register_effect(effect))
            .map(drop)
            .map_err(|diagnostics| format!("{diagnostics:?}"))
    }

    fn unregister(&self, id: &EffectId) {
        self.unregister_effect(id);
    }
}

#[derive(Debug, Default)]
pub(crate) struct RuntimeEffects {
    applied: HashMap<Key, (String, Option<String>)>,
}

impl RuntimeEffects {
    pub(crate) fn apply(
        &mut self,
        registry: Option<&dyn EffectRegistry>,
        set: EffectSet,
    ) -> Vec<(String, u32)> {
        self.applied.retain(|key, (definition, refused)| {
            let kept = set
                .definitions
                .get(key)
                .is_some_and(|(wanted, _)| wanted == definition);
            if !kept
                && refused.is_none()
                && let Some(registry) = registry
            {
                registry.unregister(&EffectId::new(key.0.clone(), key.1));
            }
            kept
        });
        let mut compiled = Vec::new();
        for (key, (definition, effect)) in set.definitions {
            if self.applied.contains_key(&key) {
                continue;
            }
            let refused = match (effect.into_definition(), registry) {
                (Ok(effect), Some(registry)) => registry.register(effect).err(),
                (Ok(_), None) => Some(CPU_RUNTIME_EFFECT.to_owned()),
                (Err(error), _) => Some(error),
            };
            match &refused {
                Some(reason) => alpha2_os::diagnostic!(
                    "alpha2: runtime effect {}@{} is refused: {reason}",
                    key.0,
                    key.1
                ),
                None => compiled.push(key.clone()),
            }
            self.applied.insert(key, (definition, refused));
        }
        compiled
    }

    pub(crate) fn refusal(&self, effect: &str, version: u32) -> Option<String> {
        let (_, refused) = self.applied.get(&(effect.to_owned(), version))?;
        refused.as_ref().map(|reason| {
            format!(
                "project requires effect {effect}@{version}, but its shader registration failed: \
                 {reason}"
            )
        })
    }

    pub(crate) fn explain(&self, error: &EngineError) -> String {
        match error {
            EngineError::UnregisteredEffect { effect, version } => self
                .refusal(effect, *version)
                .unwrap_or_else(|| error.to_string()),
            _ => error.to_string(),
        }
    }

    pub(crate) fn check(&self, snapshot: &EngineProject) -> Result<(), Alpha2Error> {
        match snapshot
            .effects()
            .into_iter()
            .find_map(|(effect, version)| self.refusal(effect, version))
        {
            Some(reason) => Err(crate::export::failed("EFFECT_ERROR", reason)),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    struct Counted {
        registered: RefCell<Vec<Key>>,
        unregistered: RefCell<Vec<Key>>,
    }

    impl EffectRegistry for Counted {
        fn register(&self, effect: EffectDef) -> Result<(), String> {
            if effect.wgsl_body.contains("broken") {
                return Err("line 1: expected expression".into());
            }
            self.registered
                .borrow_mut()
                .push((effect.id, effect.version));
            Ok(())
        }

        fn unregister(&self, id: &EffectId) {
            self.unregistered
                .borrow_mut()
                .push((id.as_str().to_owned(), id.version()));
        }
    }

    fn generator(id: &str, body: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id, "version": 1, "kind": "generator",
            "wgslBody": body
        })
    }

    fn set(effects: &[serde_json::Value]) -> EffectSet {
        EffectSet::parse(Some(&serde_json::Value::from(effects.to_vec()).to_string()))
            .expect("effects")
    }

    fn key(id: &str) -> Key {
        (id.to_owned(), 1)
    }

    #[test]
    fn one_effect_defined_twice_differently_is_refused() {
        let twice = serde_json::json!([
            generator("studio.glow", "return vec4(1.0);"),
            generator("studio.glow", "return vec4(0.5);")
        ]);
        let refused = EffectSet::parse(Some(&twice.to_string()));
        assert!(
            matches!(&refused, Err(Alpha2Error::InvalidInput { problems })
                if problems == &["effects defines studio.glow@1 twice, differently"]),
            "{refused:?}"
        );
        let same = serde_json::json!([
            generator("studio.glow", "return vec4(1.0);"),
            generator("studio.glow", "return vec4(1.0);")
        ]);
        assert_eq!(
            EffectSet::parse(Some(&same.to_string()))
                .expect("repeated unchanged")
                .definitions
                .len(),
            1
        );
        assert!(EffectSet::parse(Some("{}")).is_err());
        assert!(EffectSet::parse(None).expect("none").definitions.is_empty());
    }

    #[test]
    fn an_unchanged_definition_keeps_its_pipelines() {
        let registry = Counted::default();
        let mut effects = RuntimeEffects::default();
        let glow = generator("studio.glow", "return vec4(1.0);");
        assert_eq!(
            effects.apply(Some(&registry), set(std::slice::from_ref(&glow))),
            [key("studio.glow")]
        );
        assert_eq!(
            effects.apply(Some(&registry), set(&[glow])),
            Vec::<Key>::new()
        );
        assert_eq!(*registry.registered.borrow(), [key("studio.glow")]);
        assert!(registry.unregistered.borrow().is_empty());
    }

    #[test]
    fn an_edited_body_is_registered_again_and_a_dropped_one_is_gone() {
        let registry = Counted::default();
        let mut effects = RuntimeEffects::default();
        effects.apply(
            Some(&registry),
            set(&[
                generator("studio.glow", "return vec4(1.0);"),
                generator("studio.dots", "return vec4(0.0);"),
            ]),
        );
        let compiled = effects.apply(
            Some(&registry),
            set(&[generator("studio.glow", "return vec4(0.5);")]),
        );
        assert_eq!(compiled, [key("studio.glow")]);
        let mut gone = registry.unregistered.borrow().clone();
        gone.sort();
        assert_eq!(gone, [key("studio.dots"), key("studio.glow")]);
        assert_eq!(effects.applied.len(), 1);
    }

    #[test]
    fn a_runtime_effect_that_does_not_compile_is_refused_with_its_diagnostics() {
        let registry = Counted::default();
        let mut effects = RuntimeEffects::default();
        effects.apply(
            Some(&registry),
            set(&[
                generator("studio.broken", "broken"),
                generator("studio.glow", "return vec4(1.0);"),
            ]),
        );
        assert_eq!(
            effects.refusal("studio.broken", 1).as_deref(),
            Some(
                "project requires effect studio.broken@1, but its shader registration failed: \
                 line 1: expected expression"
            )
        );
        assert_eq!(effects.refusal("studio.glow", 1), None);
        assert_eq!(
            effects.explain(&EngineError::UnregisteredEffect {
                effect: "studio.broken".into(),
                version: 1
            }),
            effects.refusal("studio.broken", 1).expect("refused")
        );
        assert_eq!(
            effects.explain(&EngineError::UnregisteredEffect {
                effect: "studio.missing".into(),
                version: 1
            }),
            "the project draws effect studio.missing@1, which is not registered"
        );
        effects.apply(Some(&registry), set(&[]));
        assert_eq!(
            *registry.unregistered.borrow(),
            [key("studio.glow")],
            "a refused effect was never registered"
        );
    }

    #[test]
    fn the_cpu_renderer_refuses_runtime_effects() {
        let mut effects = RuntimeEffects::default();
        assert_eq!(
            effects.apply(None, set(&[generator("studio.glow", "return vec4(1.0);")])),
            Vec::<Key>::new()
        );
        assert_eq!(
            effects.refusal("studio.glow", 1).as_deref(),
            Some(
                "project requires effect studio.glow@1, but its shader registration failed: the \
                 CPU renderer runs no runtime WGSL effects"
            )
        );
    }
}
