//! Run read-only queries on snapshots sharing the same Salsa database.
use std::{
    cmp::Reverse,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use crate::{facade::StratoTyFacade, targets::FileInfo};

impl StratoTyFacade {
    /// Schedule large sources first and return results in manifest order.
    pub fn map_files<T: Send>(&self, query: impl Fn(&Self, &FileInfo) -> T + Sync) -> Vec<T> {
        let files = self.files();
        // Some packages put most of their code in a handful of large files.
        // Size the queue by both module count and the available source bytes.
        let bytes: usize = files
            .iter()
            .map(|file| self.project().source_size(file.id()))
            .sum();
        let workers = (files.len() / 6).max(bytes / (12 * 1024)).min(files.len());
        let mut order: Vec<_> = (0..files.len()).collect();
        if workers >= 2 {
            order.sort_by_key(|&i| Reverse(self.project().source_size(files[i].id())));
        }
        self.map_ordered(&order, workers, |facade, i| query(facade, &files[i]))
    }

    /// The order is a permutation of 0..len. Each worker owns a frozen
    /// database handle. The counter assigns work, joins publish the results.
    pub(crate) fn map_ordered<T: Send>(
        &self,
        order: &[usize],
        workers: usize,
        query: impl Fn(&Self, usize) -> T + Sync,
    ) -> Vec<T> {
        let workers = workers
            .min(16)
            .min(thread::available_parallelism().map_or(1, usize::from));
        if workers < 2 {
            return (0..order.len()).map(|i| query(self, i)).collect();
        }
        let next = AtomicUsize::new(0);
        let drain = |facade: &Self| {
            let mut batch = Vec::new();
            while let Some(&i) = order.get(next.fetch_add(1, Ordering::Relaxed)) {
                batch.push((i, query(facade, i)));
            }
            batch
        };
        thread::scope(|scope| {
            let mut tasks = Vec::with_capacity(workers);
            for _ in 0..workers {
                let facade = self.clone();
                // Deep Python expressions and inferred types can grow the stack.
                let Ok(task) = thread::Builder::new()
                    .stack_size(16 * 1024 * 1024)
                    .spawn_scoped(scope, move || drain(&facade))
                else {
                    // Any workers already started will drain the entire queue.
                    break;
                };
                tasks.push(task);
            }
            if tasks.is_empty() {
                return (0..order.len()).map(|i| query(self, i)).collect();
            }
            let mut results: Vec<_> = (0..order.len()).map(|_| None).collect();
            for task in tasks {
                for (i, value) in task
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                {
                    results[i] = Some(value);
                }
            }
            results
                .into_iter()
                .map(|value| value.expect("each index scheduled once"))
                .collect()
        })
    }
}
