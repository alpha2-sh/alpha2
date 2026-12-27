//! Built-in shaders on adapters without double-precision operations: naga writes an `f32` literal
//! to HLSL without a suffix, and DXC evaluates an expression of nothing but such literals in double
//! precision (gfx-rs/wgpu#10925).

use wgpu::naga::valid::{Capabilities, FunctionInfo, ModuleInfo, ValidationFlags, Validator};
use wgpu::naga::{Expression, Function, Handle, Literal, Module, UnaryOperator};

use super::{gpu, gpu_test_lock};
use crate::{EffectDef, Renderer};

fn builtins_but_transitions() -> Vec<EffectDef> {
    let mut definitions = crate::builtins::internal_effect_definitions();
    definitions.extend(crate::builtin_effect_definitions());
    definitions.extend(crate::builtin_generator_definitions());
    definitions
}

fn refused(definitions: Vec<EffectDef>) -> Vec<String> {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    definitions
        .into_iter()
        .filter_map(|definition| {
            let id = format!("copy.{}", definition.id);
            let pending = renderer
                .compile_effect(EffectDef {
                    id: id.clone(),
                    ..definition
                })
                .unwrap_or_else(|error| panic!("{id}: {error:?}"));
            pollster::block_on(pending.compiled())
                .err()
                .map(|error| format!("{id}: {error:?}"))
        })
        .collect()
}

#[test]
fn the_builtin_transitions_build_on_this_adapter() {
    let refused = refused(crate::builtin_transition_definitions());
    assert!(refused.is_empty(), "{refused:#?}");
}

#[test]
fn every_other_builtin_builds() {
    let refused = refused(builtins_but_transitions());
    assert!(refused.is_empty(), "{refused:#?}");
}

#[derive(Clone, Copy, PartialEq)]
enum Operand {
    Typed,
    LiteralConstant,
    LiteralChosenAtRun,
}

struct Scan<'a> {
    module: &'a Module,
    function: &'a Function,
    info: &'a FunctionInfo,
}

impl Scan<'_> {
    fn is_a_typed_variable(&self, handle: Handle<Expression>) -> bool {
        self.function.named_expressions.contains_key(&handle)
            || self.info[handle].ref_count >= self.function.expressions[handle].bake_ref_count()
    }

    fn operand(&self, handle: Handle<Expression>) -> Operand {
        match self.function.expressions[handle] {
            Expression::Literal(Literal::F32(_)) => Operand::LiteralConstant,
            Expression::Constant(constant) if self.module.constants[constant].name.is_none() => {
                Operand::LiteralConstant
            }
            _ if self.is_a_typed_variable(handle) => Operand::Typed,
            Expression::Select { accept, reject, .. } => match self.of_all([accept, reject]) {
                Operand::Typed => Operand::Typed,
                _ => Operand::LiteralChosenAtRun,
            },
            Expression::Unary {
                op: UnaryOperator::Negate,
                expr,
            } => self.operand(expr),
            Expression::Binary { left, right, .. } => self.of_all([left, right]),
            _ => Operand::Typed,
        }
    }

    fn of_all(&self, handles: impl IntoIterator<Item = Handle<Expression>>) -> Operand {
        handles
            .into_iter()
            .map(|handle| self.operand(handle))
            .reduce(|one, other| match (one, other) {
                (Operand::Typed, _) | (_, Operand::Typed) => Operand::Typed,
                (Operand::LiteralChosenAtRun, _) | (_, Operand::LiteralChosenAtRun) => {
                    Operand::LiteralChosenAtRun
                }
                _ => Operand::LiteralConstant,
            })
            .expect("an operand")
    }

    fn combines_chosen_literals(&self) -> bool {
        self.function.expressions.iter().any(|(_, expression)| {
            let operands = match *expression {
                Expression::Select { accept, reject, .. } => self.of_all([accept, reject]),
                Expression::Unary { expr, .. } => self.operand(expr),
                Expression::Binary { left, right, .. } => self.of_all([left, right]),
                Expression::Splat { value, .. } => self.operand(value),
                Expression::Math {
                    arg,
                    arg1,
                    arg2,
                    arg3,
                    ..
                } => self.of_all([Some(arg), arg1, arg2, arg3].into_iter().flatten()),
                _ => Operand::Typed,
            };
            operands == Operand::LiteralChosenAtRun
        })
    }
}

fn combines_untyped_literals(source: &str) -> bool {
    let module = wgpu::naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
    let info: ModuleInfo = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .expect("a valid module");
    let functions = module
        .functions
        .iter()
        .map(|(handle, function)| (function, &info[handle]));
    let entry_points = module
        .entry_points
        .iter()
        .enumerate()
        .map(|(index, entry)| (&entry.function, info.get_entry_point(index)));
    functions.chain(entry_points).any(|(function, info)| {
        Scan {
            module: &module,
            function,
            info,
        }
        .combines_chosen_literals()
    })
}

#[test]
fn the_scan_finds_literals_combined_without_a_typed_variable_between() {
    let body = |statements: &str| format!("fn sign(a: bool, b: bool) -> f32 {{ {statements} }}");
    for (statements, combines) in [
        ("return select(-1.0, 1.0, a) * select(1.0, -1.0, b);", true),
        ("return select(-1f, 1f, a) * select(1f, -1f, b);", true),
        ("return select(select(-3.1, 3.1, a), 3.1, b);", true),
        ("return select(-1.0, 1.0, a);", false),
        (
            "let side = select(-1.0, 1.0, a); let way = select(1.0, -1.0, b); return side * way;",
            false,
        ),
    ] {
        assert_eq!(
            combines_untyped_literals(&body(statements)),
            combines,
            "{statements}"
        );
    }
}

#[test]
fn no_builtin_combines_two_untyped_literals_in_hlsl() {
    let combining = builtins_but_transitions()
        .into_iter()
        .chain(crate::builtin_transition_definitions())
        .filter(|definition| combines_untyped_literals(&crate::registry::build_shader(definition)))
        .map(|definition| definition.id)
        .collect::<Vec<_>>();
    assert_eq!(combining, [] as [String; 0]);
}
