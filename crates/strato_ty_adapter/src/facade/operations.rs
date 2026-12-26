//! Python's implicit protocol invocations. Builtin names are the canonical
//! names returned by ty, so a locally shadowed builtin does not dispatch here.
use std::collections::BTreeSet;

use super::{SemanticCollector, SourceLocation, UnresolvedSite};
use crate::callbacks::{Use, callable, execution};
use crate::targets::{AdapterCallKind, DunderOperation, ResolvedTarget};
use ruff_python_ast::{self as ast, CmpOp, ConversionFlag, Expr};
use ruff_text_size::{Ranged, TextRange};
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::{
    HasType, SemanticModel,
    types::{Type, TypeDefinition},
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Iteration {
    Start,
    Advance,
    Both,
}

impl<'db> SemanticCollector<'_, 'db> {
    // member() deliberately skips types outside the project. That alone
    // is not evidence of a gap, including unions such as int | None.
    pub(super) fn unknown_receiver(&self, ty: Option<Type<'db>>) -> bool {
        match ty {
            None | Some(Type::Dynamic(_) | Type::TypeVar(_) | Type::ProtocolInstance(_)) => true,
            Some(Type::Union(union)) => {
                let db = self.model.db();
                let env = self.model.program_environment();
                union.elements(db).iter().any(|part| {
                    !part.is_none(db) && !matches!(part, Type::LiteralValue(_))
                    && !matches!(part.definition(db, &env), Some(TypeDefinition::StaticClass(def))
                        if def.file(db).path(db).is_vendored_path())
                })
            }
            _ => false,
        }
    }

    // A generator function without a return annotation may have a dynamic
    // result type. The body still proves which iterator is being resumed.
    fn known_generator(&self, receiver: &Expr) -> bool {
        let db = self.model.db();
        let module;
        let value = if receiver.is_name_expr() {
            let Some(DefinitionKind::Assignment(assignment)) =
                self.local_definition(receiver).map(|def| def.kind(db))
            else {
                return false;
            };
            if assignment.unpack().is_some() {
                return false;
            }
            module = self.facade.load_module(self.model.file());
            assignment.value(&module)
        } else {
            receiver
        };
        let Expr::Call(call) = value else {
            return value.is_generator_expr();
        };
        let Some(def) = callable(self.model, &call.func) else {
            return false;
        };
        let DefinitionKind::Function(f) = def.kind(db) else {
            return false;
        };
        let source = self.facade.load_module(def.file(db));
        let f = f.node(&source);
        f.decorator_list.is_empty()
            && execution(f, &SemanticModel::new(db, def.program_file(db))) == Use::Iterate
    }

    pub(super) fn implicit(&mut self, receiver: &Expr, name: &str, range: TextRange) {
        // Entering a shared primitive lock uses acquire() with no timeout.
        // Do not infer contention from a fresh constructor or from a name
        // such as "lock" that might refer to an async or reentrant lock.
        let db = self.model.db();
        if name == "__enter__"
            && matches!(receiver, Expr::Name(_) | Expr::Attribute(_))
            && let Some(ty @ Type::NominalInstance(_)) = receiver.inferred_type(self.model)
            && let Some(TypeDefinition::StaticClass(class)) =
                ty.definition(db, &self.model.program_environment())
            && matches!(class.name(db).as_deref(), Some("LockType" | "lock"))
            && class.file(db).path(db).is_vendored_path()
            && super::module_name(db, class.program_file(db)).as_deref() == Some("_thread")
        {
            // A fresh local lock (or an instance created per request) has
            // no demonstrated contender. Require a module-level object or a
            // caller that supplies such an object for this particular call.
            let owner = receiver.as_attribute_expr().map_or(receiver, |a| &a.value);
            let condition = if self.module_object(owner) {
                None
            } else if let Some(param) = self.parameter_path(owner) {
                Some(crate::predicates::evidence(&param, "shared"))
            } else {
                return;
            };
            let fact = self.push(
                receiver.range(),
                super::external("threading.Lock.acquire".into()),
            );
            fact.kind = AdapterCallKind::ImplicitDunder;
            fact.conditions.extend(condition);
            return;
        }
        let before = self.calls.len();
        self.emit_member(receiver, name, range, ResolvedTarget::Unknown);
        // A parameter with local callers is revisited in finish(). Other
        // dynamic expressions have no later opportunity to resolve.
        if before != self.calls.len() || (name == "__next__" && self.known_generator(receiver)) {
            return;
        }
        if self.unknown_receiver(receiver.inferred_type(self.model)) {
            self.skipped_protocol(range, name);
        } else if name == "__bool__" {
            self.emit_member(receiver, "__len__", range, ResolvedTarget::Unknown);
        }
    }

    fn skipped_protocol(&mut self, range: TextRange, name: &str) {
        self.unresolved_sites.push(UnresolvedSite::implicit(
            SourceLocation::from_range(range),
            name,
        ));
    }

    /// The returned iterator receives __next__. A generator-based __iter__
    /// also suspends its own body until the first item is requested.
    pub(super) fn iteration(&mut self, receiver: &Expr, range: TextRange, stage: Iteration) {
        let inferred = receiver.inferred_type(self.model);
        let Some(ty @ Type::NominalInstance(_)) = inferred else {
            if self.unknown_receiver(inferred) && !self.known_generator(receiver) {
                self.skipped_protocol(
                    range,
                    if stage == Iteration::Advance {
                        "__next__"
                    } else {
                        "__iter__"
                    },
                );
            }
            return;
        };
        let db = self.model.db();
        let env = self.model.program_environment();
        let Some(TypeDefinition::StaticClass(class)) = ty.definition(db, &env) else {
            return;
        };
        if !self.facade.project.contains_raw_file(class.file(db)) {
            return;
        }
        let Some(TypeDefinition::Function(def)) = super::member_types(db, self.model.program(), ty)
            .get("__iter__")
            .and_then(|member| member.definition(db, &env))
        else {
            return;
        };
        let DefinitionKind::Function(f) = def.kind(db) else {
            return;
        };
        let parsed = self.facade.load_module(def.file(db));
        let f = f.node(&parsed);
        let model = SemanticModel::new(db, def.program_file(db));
        let lazy = execution(f, &model) == Use::Iterate;
        if stage == Iteration::Both || (stage == Iteration::Advance) == lazy {
            let target = self.facade.definition_target(def);
            self.push(range, target).kind = AdapterCallKind::ImplicitDunder;
        }
        if stage == Iteration::Start || lazy {
            return;
        }
        let Some(returned) = f
            .body
            .last()
            .and_then(ast::Stmt::as_return_stmt)
            .and_then(|stmt| stmt.value.as_deref())
        else {
            return;
        };
        let iterator = if let Expr::Name(name) = returned
            && let Some(param) = f.parameters.iter_non_variadic_params().next()
            && name.id.as_str() == param.parameter.name.as_str()
            && model.reaching_definitions(name).is_some_and(|refs|
                matches!(refs.definitions(), [binding] if binding.kind(db).is_parameter_def()))
        {
            ty
        } else if let Some(ty) = returned.inferred_type(&model) {
            ty
        } else { return };
        let target = self.facade.member(self.model, iterator, "__next__");
        if !target.is_unknown() {
            self.push(range, target).kind = AdapterCallKind::ImplicitDunder;
        }
    }

    pub(super) fn builtin_protocol(&mut self, call: &ast::ExprCall, names: &BTreeSet<String>) {
        let Some(receiver) = call.arguments.find_positional(0) else {
            return;
        };
        for name in names {
            let member = match name.as_str() {
                "builtins.str" => "__str__",
                "builtins.ascii" | "builtins.repr" => "__repr__",
                "builtins.bool" => "__bool__",
                "builtins.int" => "__int__",
                "builtins.float" => "__float__",
                "builtins.len" => "__len__",
                "builtins.hash" => "__hash__",
                "builtins.iter" if call.arguments.args.len() == 1 => {
                    self.iteration(receiver, call.range(), Iteration::Start);
                    return;
                }
                "builtins.next" => "__next__",
                "builtins.format" => "__format__",
                _ => continue,
            };
            self.implicit(receiver, member, call.range());
            return;
        }
    }

    pub(super) fn operation(&mut self, expr: &Expr) {
        match expr {
            Expr::BinOp(binary) => self.operator(expr, DunderOperation::Binary(binary)),
            Expr::UnaryOp(unary) => self.operator(expr, DunderOperation::Unary(unary)),
            Expr::Compare(compare) => {
                for (op, pair) in compare.ops.iter().zip(compare.operands.windows(2)) {
                    let (receiver, name) = match op {
                        CmpOp::Lt => (&pair[0], "__lt__"),
                        CmpOp::LtE => (&pair[0], "__le__"),
                        CmpOp::Gt => (&pair[0], "__gt__"),
                        CmpOp::GtE => (&pair[0], "__ge__"),
                        CmpOp::Eq => (&pair[0], "__eq__"),
                        CmpOp::NotEq => (&pair[0], "__ne__"),
                        CmpOp::In | CmpOp::NotIn => (&pair[1], "__contains__"),
                        _ => continue,
                    };
                    self.implicit(receiver, name, expr.range());
                }
            }
            Expr::FString(f) => {
                for element in f.value.elements() {
                    if let ast::InterpolatedStringElement::Interpolation(field) = element {
                        self.format_field(field, expr.range());
                    }
                }
            }
            Expr::Subscript(s) => {
                let method = match s.ctx {
                    ast::ExprContext::Load => "__getitem__",
                    ast::ExprContext::Store => "__setitem__",
                    ast::ExprContext::Del => "__delitem__",
                    ast::ExprContext::Invalid => return,
                };
                self.implicit(&s.value, method, expr.range());
            }
            _ => {}
        }
    }

    fn operator(&mut self, expr: &Expr, operation: DunderOperation<'_>) {
        let targets = self.facade.dunder(self.model, operation);
        if targets.is_empty() {
            let (receiver, name) = match operation {
                DunderOperation::Binary(op) => (&op.left, op.op.dunder()),
                DunderOperation::Unary(op) => (
                    &op.operand,
                    match op.op {
                        ast::UnaryOp::Invert => "__invert__",
                        ast::UnaryOp::UAdd => "__pos__",
                        ast::UnaryOp::USub => "__neg__",
                        ast::UnaryOp::Not => "__bool__",
                    },
                ),
            };
            if self.unknown_receiver(receiver.inferred_type(self.model))
                && !(name == "__truediv__"
                    && crate::instance::joined_path(self.model, expr).is_some())
            {
                self.skipped_protocol(expr.range(), name);
            }
        }
        for target in targets {
            self.push(expr.range(), target).kind = AdapterCallKind::ImplicitDunder;
        }
    }

    fn format_field(&mut self, field: &ast::InterpolatedElement, range: TextRange) {
        let receiver = &field.expression;
        let names: &[&str] = match field.conversion {
            ConversionFlag::Ascii | ConversionFlag::Repr => &["__repr__"],
            ConversionFlag::Str => &["__str__", "__repr__"],
            ConversionFlag::None if field.debug_text.is_some() && field.format_spec.is_none() => {
                &["__repr__"]
            }
            ConversionFlag::None
                if field
                    .format_spec
                    .as_ref()
                    .is_some_and(|spec| !spec.elements.is_empty()) =>
            {
                &["__format__"]
            }
            // object.__format__(obj, "") delegates to str(obj).
            ConversionFlag::None => &["__format__", "__str__", "__repr__"],
        };
        if let Some(ty) = receiver.inferred_type(self.model) {
            for name in names {
                let target = self.facade.member(self.model, ty, name);
                if matches!(&target, ResolvedTarget::ExternalQualifiedNames(names)
                    if names.iter().any(|name| name.starts_with("builtins.object.")))
                {
                    continue;
                }
                if !target.is_unknown() {
                    self.push(range, target).kind = AdapterCallKind::ImplicitDunder;
                    return;
                }
            }
        }
        self.implicit(receiver, names[0], range);
    }
}
