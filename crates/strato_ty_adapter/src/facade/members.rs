//! Ask for a method by name before enumerating every specialized member.
use ruff_db::parsed::parsed_module;
use ty_python_core::{
    definition::{Definition, DefinitionKind},
    receiver_attribute_places,
    scope::NodeWithScopeRef,
    semantic_index,
};
use ty_python_semantic::{
    HasType, SemanticModel,
    types::{KnownClass, KnownInstanceType, Type, TypeDefinition},
};

#[derive(Clone, Copy, Debug, salsa::SalsaValue)]
enum Selection<'db> {
    Method(Definition<'db>),
    Absent,
    Complex,
}

// Only look these up on instances. On a class the metaclass can supply
// them even when the class itself has no such binding.
const INSTANCE_PROTOCOLS: &[&str] = &[
    "__bool__",
    "__len__",
    "__contains__",
    "__iter__",
    "__next__",
    "__aiter__",
    "__anext__",
    "__enter__",
    "__exit__",
    "__aenter__",
    "__aexit__",
    "__setitem__",
    "__delitem__",
    "__str__",
    "__repr__",
    "__format__",
    "__int__",
    "__float__",
    "__eq__",
    "__ne__",
    "__lt__",
    "__le__",
    "__gt__",
    "__ge__",
];

pub(super) fn method<'db>(
    model: &SemanticModel<'db>,
    ty: Type<'db>,
    root: Definition<'db>,
    name: &str,
) -> Option<Definition<'db>> {
    let db = model.db();
    let instance = matches!(ty, Type::NominalInstance(_));
    let env = model.program_environment();
    // These hooks account for most of the wide lookups. In particular, a
    // class-level __call__ comes from the metaclass and must stay with ty.
    let query = match name {
        "__init__" => Some("__init__"),
        "__new__" => Some("__new__"),
        "__call__" if instance => Some("__call__"),
        "__getitem__" => Some("__getitem__"),
        _ if instance && name.starts_with("__") => {
            INSTANCE_PROTOCOLS.iter().copied().find(|&n| n == name)
        }
        _ => None,
    };
    let receiver = match query.map(|n| *select(db, root, n, instance)) {
        Some(Selection::Method(def)) => return Some(def),
        // Keep the builtin definitions (including object.__init__) in
        // the graph. Share one table for the implicit end of the MRO.
        Some(Selection::Absent) => KnownClass::Object.to_instance(db, &env),
        _ => ty,
    };
    let member = super::member_types(db, model.program(), receiver).get(name)?;
    if let TypeDefinition::Function(method) = member.definition(db, &env)? {
        Some(method)
    } else {
        None
    }
}

// Only the identity of an ordinary function matters. Cache that decision
// by class definition, across all specializations of the same generic.
// All symbol tables, method bodies and base expressions stay tracked.
#[salsa::tracked(no_eq)]
fn select<'db>(
    db: &'db dyn ty_python_semantic::Db,
    root: Definition<'db>,
    name: &'static str,
    instance: bool,
) -> Selection<'db> {
    try_select(db, root, name, instance).unwrap_or(Selection::Complex)
}

fn try_select<'db>(
    db: &'db dyn ty_python_semantic::Db,
    root: Definition<'db>,
    name: &str,
    instance: bool,
) -> Option<Selection<'db>> {
    // Stop at the nearest binding on each path. If the paths disagree,
    // defer to ty for MRO precedence. A shared base in a diamond only
    // needs visiting once. A back edge on the active path is a cycle.
    let mut pending = vec![(root, 0)];
    let mut ancestors = Vec::new();
    let mut seen = Vec::new();
    let mut selected = None;
    while let Some((def, depth)) = pending.pop() {
        ancestors.truncate(depth);
        if ancestors.contains(&def) {
            return None;
        }
        if seen.contains(&def) {
            continue;
        }
        ancestors.push(def);
        seen.push(def);
        let DefinitionKind::Class(class) = def.kind(db) else {
            return None;
        };
        let parsed = parsed_module(db, def.python_file(db)).load(db);
        let class = class.node(&parsed);
        let owner = SemanticModel::new(db, def.program_file(db));
        let index = semantic_index(db, def.program_file(db));
        let scope = index.try_node_scope(NodeWithScopeRef::Class(class))?;
        let table = index.place_table(scope);
        // Class decorators can synthesize methods (including comparisons
        // and repr). A custom metaclass or a receiver write can change
        // lookup precedence.
        if class
            .keywords()
            .iter()
            .any(|kw| kw.arg.as_ref().is_none_or(|n| n.as_str() == "metaclass"))
            || (!class.decorator_list.is_empty()
                && !matches!(name, "__new__" | "__call__" | "__getitem__"))
        {
            return None;
        }
        if instance
            && receiver_attribute_places(db, index.scope_id(scope), name)
                .next()
                .is_some()
        {
            return None;
        }
        if let Some(id) = table.symbol_id(name)
            && (table.symbol(id).is_bound() || table.symbol(id).is_declared())
        {
            let binding = index
                .use_def_map(db, scope)
                .end_of_scope_symbol_bindings(id)
                .single_unconstrained_binding()?;
            let DefinitionKind::Function(f) = binding.kind(db) else {
                return None;
            };
            if f.has_decorators() || table.symbol(id).is_reassigned() {
                return None;
            }
            if selected.is_some_and(|old| old != binding) {
                return None;
            }
            selected = Some(binding);
            continue;
        }
        for base in class.bases() {
            let ty = base.inferred_type(&owner)?;
            // typing.Generic[T] contributes no implementation of these hooks.
            if matches!(
                ty,
                Type::KnownInstance(KnownInstanceType::SubscriptedGeneric(_))
            ) {
                continue;
            }
            if !matches!(ty, Type::ClassLiteral(_) | Type::GenericAlias(_))
                || matches!(ty, Type::ClassLiteral(c) if c.is_typed_dict(db))
            {
                return None;
            }
            let TypeDefinition::StaticClass(parent) =
                ty.definition(db, &owner.program_environment())?
            else {
                return None;
            };
            pending.push((parent, depth + 1));
        }
    }
    Some(selected.map_or(Selection::Absent, Selection::Method))
}

#[cfg(test)]
mod tests {
    use super::{HasType, SemanticModel, TypeDefinition, method};
    use crate::{facade::StratoTyFacade, project::StratoProject, targets::FileId};

    #[test]
    fn named_lookup_agrees_with_full_tables() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("app.py"),
            r"from typing import Generic, TypeVar
from dataclasses import dataclass
T = TypeVar('T')
class Base(Generic[T]):
    def __init__(self, x: T): pass
    def __call__(self): pass
    def __getitem__(self, item): pass
    def __bool__(self): return True
    def __iter__(self): yield 1
    def __repr__(self): return 'base'
    def __enter__(self): return self
    def __len__(self): return 1
class Child(Base[int]): pass
class Sibling(Base[int]): pass
class Diamond(Child, Sibling): pass
class Other:
    def __init__(self): pass
    def __new__(cls): return super().__new__(cls)
class Both(Child, Other): pass
class Empty: pass
@dataclass
class Generated:
    x: int
class Meta(type):
    def __getitem__(cls, key): pass
class Custom(metaclass=Meta): pass
class Shadow(Child):
    __getitem__ = None
    __bool__ = None
class Decorated:
    @staticmethod
    def __call__(): pass
    @staticmethod
    def __len__(): return 1
class Written:
    def f(self): self.__call__ = lambda: None
    def g(self): self.__len__ = lambda: 1
a = Child(1)
b = Both(1)
c = Decorated()
d = Written()
e = Shadow(1)
f = Diamond(1)
g = Generated(1)
h = Custom()
i = Empty()
",
        )
        .unwrap();
        let facade = StratoTyFacade::new(StratoProject::from_root(dir.path()).unwrap());
        let db = facade.project().db();
        let file = facade.project().project_file(FileId::new(0)).unwrap().raw;
        let parsed = facade.load_module(file);
        let model = SemanticModel::new(db, ty_python_semantic::Db::program_file(db, file));
        let env = model.program_environment();
        let mut checked = 0;
        for stmt in parsed.suite() {
            let ty = match stmt {
                ruff_python_ast::Stmt::ClassDef(class) => class.inferred_type(&model),
                ruff_python_ast::Stmt::Assign(assign) => assign.value.inferred_type(&model),
                _ => continue,
            };
            let Some(ty) = ty else { continue };
            let Some(TypeDefinition::StaticClass(def)) = ty.definition(db, &env) else {
                continue;
            };
            let table = super::super::member_types(db, model.program(), ty);
            for name in ["__init__", "__new__", "__call__", "__getitem__"]
                .into_iter()
                .chain(super::INSTANCE_PROTOCOLS.iter().copied())
            {
                let full =
                    table
                        .get(name)
                        .and_then(|member| match member.definition(db, &env)? {
                            TypeDefinition::Function(function) => Some(function),
                            _ => None,
                        });
                assert_eq!(method(&model, ty, def, name), full, "{ty:?}.{name}");
            }
            checked += 1;
        }
        assert!(checked >= 22, "{checked}");
    }
}
