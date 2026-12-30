//! In botocore 1.37.2 and 1.37.3 (`httpchecksum.py` lines 154–175) the inherited
//! constructor stores raw unchanged and sets a positive default chunk size.
//! A wrapper alone does not prove that its body is a synchronous file.
use super::{SemanticCollector, classes, fallback};
use crate::{
    facade::{branches::Arguments, external, imported_symbol},
    predicates,
    targets::AdapterCallKind,
};
use ruff_python_ast::{self as ast, Stmt};
use ruff_text_size::Ranged;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::SemanticModel;

fn inherits_stream(model: &SemanticModel<'_>, class: &ast::StmtClassDef) -> bool {
    let [base] = class.bases() else {
        return false;
    };
    class.decorator_list.is_empty()
        && class.keywords().is_empty()
        && imported_symbol(model, base, false).as_deref()
            == Some("botocore.httpchecksum.AwsChunkedWrapper")
        && class.body.iter().all(|stmt| match stmt {
            Stmt::FunctionDef(f) => {
                f.decorator_list.is_empty()
                    && !matches!(
                        f.name.as_str(),
                        "__init__"
                            | "__new__"
                            | "__getattribute__"
                            | "__setattr__"
                            | "_raw"
                            | "_reset"
                            | "_chunk_size"
                            | "_DEFAULT_CHUNK_SIZE"
                    )
            }
            Stmt::Expr(e) => e.value.is_string_literal_expr(),
            _ => false,
        })
        && fallback::field_writes(class)
            .is_some_and(|w| !w.names.contains("_raw") && !w.names.contains("_chunk_size"))
}

impl SemanticCollector<'_, '_> {
    // Only an immediate call on a fresh instance can use the initial
    // backing without having to prove that the wrapper did not escape.
    pub(in crate::facade) fn chunked_reader(
        &self,
        attr: &ast::ExprAttribute,
        method: Definition<'_>,
    ) -> Option<()> {
        let ctor = attr.value.as_call_expr()?;
        let [stream] = ctor.arguments.args.as_ref() else {
            return None;
        };
        if !ctor.arguments.keywords.is_empty() {
            return None;
        }
        let mut input = Arguments::default();
        self.argument_facts("raw", stream, &mut input);
        if !input
            .known
            .contains(&predicates::evidence("raw", "buffered reader"))
        {
            return None;
        }
        let db = self.model.db();
        let def = classes::definition(self.model, &ctor.func)?;
        let DefinitionKind::Class(c) = def.kind(db) else {
            return None;
        };
        if !self.facade.project.contains_raw_file(def.file(db)) || def.file(db) != method.file(db) {
            return None;
        }
        let parsed = self.facade.load_module(def.file(db));
        let class = c.node(&parsed);
        let model = SemanticModel::new(db, def.program_file(db));
        if !inherits_stream(&model, class)
            || method.scope(db).node(db).as_class()?.node(&parsed).start() != class.start()
            || model
                .resolve_module(Some("botocore.httpchecksum"), 0)
                .and_then(|module| module.file(db))
                .is_some_and(|file| self.facade.project.contains_raw_file(file))
        {
            return None;
        }
        Some(())
    }

    pub(in crate::facade) fn chunked_read(
        &mut self,
        call: &ast::ExprCall,
        attr: &ast::ExprAttribute,
    ) {
        let [size] = call.arguments.args.as_ref() else {
            return;
        };
        if attr.attr.as_str() != "read" || !call.arguments.keywords.is_empty() {
            return;
        }
        let Some(raw) = attr.value.as_attribute_expr() else {
            return;
        };
        let Some(size) = size.as_attribute_expr() else {
            return;
        };
        if raw.attr.as_str() != "_raw" || size.attr.as_str() != "_chunk_size" {
            return;
        }
        let Some(owner) = self.parameter_path(&raw.value) else {
            return;
        };
        if self.parameter_path(&size.value).as_ref() != Some(&owner) {
            return;
        }
        let Some(param) = self.local_definition(&raw.value) else {
            return;
        };
        let db = self.model.db();
        let module = self.facade.load_module(self.model.file());
        let Some(scope) = param.scope(db).scope(db).parent() else {
            return;
        };
        let Some(class) = scope
            .to_scope_id(db, self.model.program_file())
            .node(db)
            .as_class()
        else {
            return;
        };
        if !inherits_stream(self.model, class.node(&module)) {
            return;
        }
        let edge = self.push(call.range(), external("io.BufferedReader.read".into()));
        edge.kind = AdapterCallKind::MethodCall;
        edge.conditions.push(predicates::evidence(
            &format!("{owner}._raw"),
            "chunked reader",
        ));
    }
}
