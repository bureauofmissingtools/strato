//! Preserve declaration identity across navigation, re-exports and descriptor access.

use ruff_db::files::File;
use ruff_db::parsed::parsed_module;
use ruff_python_ast::{self as ast, ExprContext};
use ruff_text_size::Ranged;
use ty_python_core::{
    definition::{Definition, DefinitionKind},
    global_scope, place_table, use_def_map,
};
use ty_python_semantic::{
    HasType, SemanticModel,
    types::{
        Type, TypeDefinition,
        ide_support::{
            ImplementationsFinder, ImportAliasResolution, definitions_for_imported_symbol,
            static_member_type_for_attribute,
        },
    },
};

use crate::{
    facade::{StratoTyFacade, qualified_name, qualify},
    targets::ResolvedTarget,
};

impl StratoTyFacade {
    pub(crate) fn function_scope(
        &self,
        file: File,
        parent: Option<&str>,
        function: &ast::StmtFunctionDef,
    ) -> String {
        let name = qualify(parent, function.name.as_str());
        if self.project().contains_raw_file(file) {
            format!("{name}@{}", u32::from(function.name.start()))
        } else {
            name
        }
    }

    pub(crate) fn definition_name(&self, def: Definition<'_>) -> String {
        let db = self.project().db();
        let name = qualified_name(db, def);
        let file = def.file(db);
        if self.project().contains_raw_file(file)
            && !file.is_stub(db)
            && let DefinitionKind::Function(function) = def.kind(db)
        {
            let module = self.load_module(file);
            let start = function.node(&module).name.start();
            return format!("{name}@{}", u32::from(start));
        }
        name
    }

    pub(crate) fn property_accessor(
        &self,
        model: &SemanticModel<'_>,
        attr: &ast::ExprAttribute,
    ) -> Option<ResolvedTarget> {
        if matches!(
            attr.value.inferred_type(model),
            Some(Type::ClassLiteral(_) | Type::GenericAlias(_) | Type::SubclassOf(_))
        ) {
            // Class access returns the descriptor itself.
            return Some(ResolvedTarget::Unknown);
        }
        let Type::PropertyInstance(property) = static_member_type_for_attribute(model, attr)?
        else {
            return None;
        };
        let db = model.db();
        let accessor = match attr.ctx {
            ExprContext::Load => property.getter(db),
            ExprContext::Store => property.setter(db),
            ExprContext::Del => property.deleter(db),
            ExprContext::Invalid => None,
        };
        let mut target =
            match accessor.and_then(|ty| ty.definition(db, &model.program_environment())) {
                Some(TypeDefinition::Function(def)) => self.definition_target(def),
                _ if accessor.is_some() => {
                    // An annotation decorator may make the slot type opaque.
                    // Ask ty for the source accessor selected by this read/write.
                    ImplementationsFinder::for_attribute(model, attr)
                        .map_or(ResolvedTarget::Unknown, |finder| {
                            self.target_for_definitions(finder.into_initial_definitions())
                        })
                }
                _ => ResolvedTarget::Unknown,
            };
        if let ResolvedTarget::ExternalQualifiedNames(names) = &mut target {
            let suffix = match attr.ctx {
                ExprContext::Store => ".fset",
                ExprContext::Del => ".fdel",
                _ => "",
            };
            if !suffix.is_empty() {
                *names = names.iter().map(|name| format!("{name}{suffix}")).collect();
            }
        }
        Some(target)
    }
}

// Keep a re-export's original external identity even when the external library
// is absent. Follow only a single unconditional import binding selected by ty.
pub(crate) fn import_binding(
    model: &SemanticModel<'_>,
    file: File,
    symbol: &str,
) -> Option<String> {
    let db = model.db();
    let program = ty_python_core::ProgramFile::new(db, file, model.program_file().program(db));
    let scope = global_scope(db, program);
    let symbol = place_table(db, scope).symbol_id(symbol)?;
    let binding = use_def_map(db, scope)
        .end_of_scope_symbol_bindings(symbol)
        .single_unconstrained_binding()?;
    let DefinitionKind::ImportFrom(export) = binding.kind(db) else {
        return None;
    };
    let parsed = parsed_module(db, binding.python_file(db)).load(db);
    let source = export.import(&parsed);
    if source.level != 0 {
        return None;
    }
    Some(format!(
        "{}.{}",
        source.module.as_ref()?,
        export.alias(&parsed).name
    ))
}

pub(crate) fn missing_symbols(
    model: &SemanticModel<'_>,
    import: &ast::StmtImportFrom,
) -> Vec<String> {
    let name = import.module.as_ref().map(ast::Identifier::as_str);
    let Some(module) = model.resolve_module(name, import.level) else {
        return vec![format!(
            "{}{}",
            ".".repeat(import.level as usize),
            name.unwrap_or_default()
        )];
    };
    import
        .names
        .iter()
        .filter_map(|alias| {
            let symbol = alias.name.as_str();
            if symbol == "*"
                || !definitions_for_imported_symbol(
                    model,
                    import,
                    symbol,
                    ImportAliasResolution::ResolveAliases,
                )
                .is_empty()
                || module
                    .file(model.db())
                    .is_some_and(|file| import_binding(model, file, symbol).is_some())
            {
                return None;
            }
            Some(format!("{}.{symbol}", module.name(model.db())))
        })
        .collect()
}
