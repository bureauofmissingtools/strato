//! Dependency admission is ordered. Parallelize the independent ty questions
//! inside large admitted files, leaving the stateful visitor in source order.
use ruff_db::files::File;
use ruff_python_ast::{
    Expr,
    visitor::source_order::{SourceOrderVisitor, walk_expr},
};
use ruff_text_size::{Ranged, TextRange};
use std::collections::{HashMap, HashSet};
use ty_python_semantic::{Db as _, SemanticModel};

use super::{ResolvedTarget, StratoTyFacade, recover, unreachable_ranges};
use crate::targets::FileId;

pub(super) type References = HashMap<TextRange, ResolvedTarget>;

#[derive(Default)]
struct Callees<'a>(Vec<&'a Expr>);

impl<'a> SourceOrderVisitor<'a> for Callees<'a> {
    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Call(call) = expr {
            self.0.push(&call.func);
        }
        walk_expr(self, expr);
    }
}

impl StratoTyFacade {
    // Look up expressions afresh inside the tracked query. Never capture AST
    // nodes from a different revision, even when revalidating just one part.
    pub(super) fn reference_part(
        &self,
        id: FileId,
        part: usize,
        parts: usize,
    ) -> (References, HashSet<File>) {
        let file = self.project.project_file(id).expect("admitted file");
        let parsed = self.load_module(file.raw);
        let mut calls = Callees::default();
        calls.visit_body(parsed.suite());
        let db = self.project.db();
        let program = db.program_file(file.raw);
        if part == 0 {
            unreachable_ranges(db, program);
        }
        let model = SemanticModel::new(db, program);
        self.project.track_external(|| {
            calls
                .0
                .iter()
                .skip(part)
                .step_by(parts)
                .map(|expr| (expr.range(), self.reference(&model, expr)))
                .collect()
        })
    }

    pub(super) fn dependency_references(&self, id: FileId) -> (References, HashSet<File>) {
        let Some(file) = self.project.project_file(id) else {
            return Default::default();
        };
        let parsed = self.load_module(file.raw);
        let mut callees = Callees::default();
        callees.visit_body(parsed.suite());
        let workers = (callees.0.len() / 16).min(8);
        if workers < 2 || !std::thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
            return Default::default();
        }
        // Each batch shares one semantic model. Query reachability alongside
        // the callees to populate Salsa before the ordered walk.
        let batches = callees.0.chunks(8).collect::<Vec<_>>();
        let order = (0..=batches.len()).collect::<Vec<_>>();
        let results = self.map_ordered(&order, workers, |facade, i| {
            facade.project.track_external(|| {
                recover(|| {
                    let db = facade.project.db();
                    let program = db.program_file(file.raw);
                    if i == 0 {
                        unreachable_ranges(db, program);
                        return Vec::new();
                    }
                    let model = SemanticModel::new(db, program);
                    batches[i - 1]
                        .iter()
                        .map(|expr| (expr.range(), facade.reference(&model, expr)))
                        .collect()
                })
            })
        });
        let mut references = References::new();
        let mut external = HashSet::new();
        for (batch, consulted) in results {
            // The ordinary visitor retries missing queries and handles any
            // actual failure at the same facade boundary as a serial scan.
            if let Ok(batch) = batch {
                references.extend(batch);
                external.extend(consulted);
            }
        }
        (references, external)
    }
}
