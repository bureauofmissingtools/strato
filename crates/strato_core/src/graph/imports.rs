//! Track guaranteed imports separately from possible execution edges. Two
//! async entries can reach the same helper with different modules loaded.

use super::{CallEdge, CallGraph, EdgeKind, NodeId};
use crate::types::SemanticFacts;
use std::cell::OnceCell;
use std::collections::HashMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Imports {
    // Both lookup tables follow graph node order. The module's position in
    // `modules` addresses both its dependency list and its bit in a traversal.
    modules: Vec<NodeId>,
    owners: Vec<(NodeId, usize)>,
    dependencies: Vec<Vec<usize>>,
}

pub(crate) struct Initialized<'a> {
    imports: &'a Imports,
    group: &'a [NodeId],
    known: OnceCell<Vec<u64>>,
}

impl Initialized<'_> {
    pub(crate) fn skips(&self, edge: &CallEdge) -> bool {
        // Most paths never encounter a potentially blocking import.
        if edge.kind != EdgeKind::ModuleImport {
            return false;
        }
        let Ok(module) = self.imports.modules.binary_search(&edge.to) else {
            return false;
        };
        let known = self.known.get_or_init(|| {
            // Async cycles can have several entry functions. Suppress an
            // import only when every member requires its initialization.
            let mut entries = self.group.iter().map(|&id| self.imports.loaded(id));
            let mut known = entries.next().unwrap_or_default();
            for other in entries {
                for (word, mask) in known.iter_mut().zip(other) {
                    *word &= mask;
                }
            }
            known
        });
        known
            .get(module / 64)
            .is_some_and(|word| word & (1 << (module % 64)) != 0)
    }
}

impl Imports {
    fn loaded(&self, entry: NodeId) -> Vec<u64> {
        let mut seen = vec![0; self.modules.len().div_ceil(64)];
        let Ok(index) = self.owners.binary_search_by_key(&entry, |&(id, _)| id) else {
            return seen;
        };
        let mut stack = vec![self.owners[index].1];
        while let Some(module) = stack.pop() {
            let word = &mut seen[module / 64];
            let bit = 1 << (module % 64);
            if *word & bit == 0 {
                *word |= bit;
                stack.extend(&self.dependencies[module]);
            }
        }
        seen
    }
}

impl CallGraph {
    pub(crate) fn index_imports(&mut self, facts: &SemanticFacts) {
        if !self
            .edges
            .iter()
            .any(|edge| edge.kind == EdgeKind::ModuleImport)
        {
            return;
        }
        let mut modules = Vec::new();
        let mut by_path = HashMap::new();
        for node in self.nodes() {
            if let Some(path) = node.identity.strip_suffix(":<module>@0") {
                by_path.insert(path, modules.len());
                modules.push(node.id);
            }
        }
        let mut dependencies = vec![Vec::new(); modules.len()];
        for (path, deps) in &facts.startup_imports {
            if let Some(&id) = by_path.get(path.as_str()) {
                dependencies[id] = deps
                    .iter()
                    .filter_map(|dep| by_path.get(dep.as_str()).copied())
                    .collect();
            }
        }
        let mut owners = Vec::new();
        for node in self.nodes() {
            if node.is_async
                && let Some((path, _)) = node.identity.rsplit_once(':')
                && let Some(&owner) = by_path.get(path)
            {
                owners.push((node.id, owner));
            }
        }
        self.imports = Imports {
            modules,
            owners,
            dependencies,
        };
    }

    pub(crate) fn initialized_before<'a>(&'a self, group: &'a [NodeId]) -> Initialized<'a> {
        Initialized {
            imports: &self.imports,
            group,
            known: OnceCell::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CallEdge, CallGraph, EdgeKind, SemanticFacts};
    use crate::{
        graph::{BlockingStatus, CallableKind},
        types::SourceLocation,
    };

    #[test]
    fn only_shared_initializers_are_known_across_word_boundaries_and_cycles() {
        let mut graph = CallGraph::default();
        let mut add = |name: String, asynchronous| {
            graph.add_node(
                name,
                CallableKind::Function,
                asynchronous,
                None,
                BlockingStatus::Unknown,
            )
        };
        // Interleave async nodes and modules so graph IDs differ from bit indices.
        let first = add("0.py:first@1".into(), true);
        let second = add("1.py:second@1".into(), true);
        let unknown = add("missing.py:unknown@1".into(), true);
        let modules = (0..130)
            .map(|i| add(format!("{i}.py:<module>@0"), false))
            .collect::<Vec<_>>();
        let import = |to| CallEdge {
            from: first,
            to,
            kind: EdgeKind::ModuleImport,
            location: SourceLocation { start: 0, end: 1 },
            in_executor: false,
            via: None,
            via_location: None,
            protected: false,
            conditions: vec![],
            bindings: vec![],
            forwarded: vec![],
        };
        graph.add_edge(import(modules[63]));
        let mut facts = SemanticFacts::default();
        for (from, to) in [(0, 63), (0, 129), (1, 64), (63, 64), (64, 128), (128, 63)] {
            facts
                .startup_imports
                .entry(format!("{from}.py").into())
                .or_default()
                .insert(format!("{to}.py").into());
        }
        graph.index_imports(&facts);
        let group = [first, second];
        let shared = graph.initialized_before(&group);
        assert!(!shared.skips(&CallEdge {
            kind: EdgeKind::DirectCall,
            ..import(modules[63])
        }));
        assert!(shared.known.get().is_none());
        for (index, &module) in modules.iter().enumerate() {
            assert_eq!(
                shared.skips(&import(module)),
                matches!(index, 63 | 64 | 128)
            );
        }
        assert!(
            graph
                .initialized_before(&[first])
                .skips(&import(modules[129]))
        );
        assert!(
            !graph
                .initialized_before(&[first, unknown])
                .skips(&import(modules[63]))
        );
        assert!(!shared.skips(&import(first)));
    }
}
