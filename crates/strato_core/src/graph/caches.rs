//! A cache hit depends on the caller. Keep the original graph for SCCs
//! and carry only proven completed fills while explaining paths.
use super::{CallEdge, CallGraph, NodeId};
use crate::types::SemanticFacts;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Caches {
    keys: BTreeMap<NodeId, u64>,
    completed: BTreeMap<NodeId, Vec<(u32, u64)>>,
    entries: BTreeMap<NodeId, u64>,
}

impl Caches {
    pub(crate) fn entry(&self, node: NodeId) -> u64 {
        self.entries.get(&node).copied().unwrap_or_default()
    }

    pub(crate) fn enter(&self, mut warm: u64, edge: &CallEdge) -> Option<u64> {
        if let Some(events) = self.completed.get(&edge.from) {
            for &(end, keys) in events {
                if end <= edge.location.start {
                    warm |= keys;
                }
            }
        }
        if warm != 0 && self.keys.get(&edge.to).is_some_and(|bit| warm & bit != 0) {
            return None;
        }
        Some(warm)
    }
}

impl CallGraph {
    // A direct await can be shorter by one hop than a preceding await
    // forwarding to that same method. Restrict the preference to first-use
    // initializers and their immediate wrappers on the same receiver.
    fn index_repeats(&mut self, facts: &SemanticFacts) {
        let files = &facts.caches;
        let setup: BTreeSet<_> = files.values().flat_map(|f| &f.initializers).collect();
        if setup.is_empty() {
            return;
        }
        let forwards: BTreeSet<_> = files
            .values()
            .flat_map(|f| &f.forwards)
            .map(|(a, b)| (a, b))
            .collect();
        let wrappers: BTreeSet<_> = forwards
            .iter()
            .filter_map(|&(a, b)| setup.contains(b).then_some(a))
            .collect();
        for (owner, previous, start, target) in files.values().flat_map(|f| &f.repeats) {
            if (setup.contains(target) || wrappers.contains(target))
                && forwards.contains(&(previous, target))
                && let Some(from) = self.node_id(owner.as_str())
                && let Some(to) = self.node_id(target.as_str())
            {
                self.repeats.insert((from, *start, to));
            }
        }
    }

    pub(crate) fn index_caches(&mut self, facts: &SemanticFacts) {
        self.index_repeats(facts);
        self.primed = facts
            .caches
            .values()
            .flat_map(|file| &file.primed)
            .filter_map(|key| self.node_id(key.as_str()))
            .collect();
        let files = &facts.caches;
        let mut eligible = BTreeSet::new();
        for file in files.values() {
            if file.unknown_clear {
                return;
            }
            eligible.extend(file.cached.iter().filter_map(|k| self.node_id(k.as_str())));
        }
        if eligible.is_empty() {
            return;
        }
        for key in files.values().flat_map(|f| &f.cleared) {
            if let Some(id) = self.node_id(key.as_str()) {
                eligible.remove(&id);
            }
        }
        // Limit the state carried per trace. Excess caches remain cold.
        // Only assign bits to caches with actual evidence of a fill.
        let mut effects = BTreeMap::<NodeId, u64>::new();
        let mut calls = Vec::new();
        let mut caches = Caches::default();
        for (owner, end, target, guaranteed) in files.values().flat_map(|f| &f.completed) {
            let (Some(source), Some(destination)) =
                (self.node_id(owner.as_str()), self.node_id(target.as_str()))
            else {
                continue;
            };
            if eligible.contains(&destination) {
                let count = caches.keys.len();
                if count < 64 {
                    caches.keys.entry(destination).or_insert(1 << count);
                }
                if *guaranteed && let Some(bit) = caches.keys.get(&destination) {
                    *effects.entry(source).or_default() |= bit;
                }
            }
            calls.push((source, *end, destination));
        }
        if caches.keys.is_empty() {
            return;
        }
        for (source, end, destination) in calls {
            if let Some(&bits) = caches
                .keys
                .get(&destination)
                .or_else(|| effects.get(&destination))
            {
                caches
                    .completed
                    .entry(source)
                    .or_default()
                    .push((end, bits));
            }
        }
        if !self.home_assistant_entries.is_empty() {
            self.framework_caches(facts, &effects, &mut caches);
        }
        self.caches = caches;
    }

    fn framework_caches(
        &self,
        facts: &SemanticFacts,
        effects: &BTreeMap<NodeId, u64>,
        caches: &mut Caches,
    ) {
        let Some(file) = facts.caches.values().find(|f| f.bootstrap.is_some()) else {
            return;
        };
        let Some((config, end, worker, executor)) = &file.bootstrap else {
            return;
        };
        if !facts
            .caches
            .values()
            .any(|f| f.executor.as_ref() == Some(executor))
        {
            return;
        }
        let (Some(config), Some(worker)) =
            (self.node_id(config.as_str()), self.node_id(worker.as_str()))
        else {
            return;
        };
        let Some(&warm) = effects.get(&worker) else {
            return;
        };
        caches
            .completed
            .entry(config)
            .or_default()
            .push((*end, warm));
        let scripts = facts
            .caches
            .values()
            .find_map(|f| self.node_id(f.script_init.as_ref()?.as_str()))
            .and_then(|id| effects.get(&id))
            .copied()
            .unwrap_or_default();

        // Walk the startup prefix, including siblings of the worker. Public
        // helpers shared by setup and later integrations must stay cold as
        // independent entries, even when a particular caller is already warm.
        let mut early = file
            .concurrent
            .iter()
            .filter_map(|k| self.node_id(k.as_str()))
            .collect::<Vec<_>>();
        let mut integrations = Vec::new();
        let mut cli = Vec::new();
        for &id in &self.home_assistant_entries {
            let node = &self.nodes()[id.0];
            let Some((path, _)) = node.identity.rsplit_once(':') else {
                continue;
            };
            let Some(module) = facts.module_names.get(camino::Utf8Path::new(path)) else {
                continue;
            };
            match module.as_str() {
                "homeassistant.bootstrap" | "homeassistant.runner" => early.push(id),
                // The framework also dispatches config flows, auth providers
                // and helper callbacks dynamically after base initialization.
                "homeassistant.config_entries" => integrations.push(id),
                m if [
                    "homeassistant.components.",
                    "homeassistant.auth.",
                    "homeassistant.helpers.",
                ]
                .iter()
                .any(|prefix| m.starts_with(prefix)) =>
                {
                    integrations.push(id);
                }
                m if m.starts_with("homeassistant.scripts.") => cli.push(id),
                _ => {}
            }
        }
        let mut outgoing = vec![vec![]; self.nodes().len()];
        for edge in self.edges() {
            if edge.from == config && edge.location.start >= *end {
                integrations.push(edge.to);
            } else {
                outgoing[edge.from.0].push(edge.to);
            }
        }
        // A public helper can have multiple lifecycle roles. Intersect
        // completed fills across them. Unclassified entries remain cold.
        let reachable = |mut stack: Vec<NodeId>| {
            let mut seen = vec![false; self.nodes().len()];
            while let Some(node) = stack.pop() {
                if !std::mem::replace(&mut seen[node.0], true) {
                    stack.extend(&outgoing[node.0]);
                }
            }
            seen
        };
        let cold = reachable(early);
        let after = reachable(integrations);
        let script = reachable(cli);
        for &id in &self.home_assistant_entries {
            let known = match (cold[id.0], after[id.0], script[id.0]) {
                (false, true, false) => warm,
                (false, false, true) => scripts,
                (false, true, true) => scripts & warm,
                _ => continue,
            };
            caches.entries.insert(id, known);
        }
    }
}
