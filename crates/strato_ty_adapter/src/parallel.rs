//! Run read-only queries on snapshots sharing the same Salsa database.
use std::thread;

use crate::{facade::StratoTyFacade, targets::FileInfo};

impl StratoTyFacade {
    /// Run independent queries concurrently, collecting results in manifest order.
    ///
    /// Each worker owns a fresh database handle. A single handle cannot be
    /// shared between threads, and no database mutations occur during a run.
    pub fn map_files<T: Send>(&self, query: impl Fn(&Self, &FileInfo) -> T + Sync) -> Vec<T> {
        let files = self.files();
        let workers = (files.len() / 8)
            .min(16)
            .min(thread::available_parallelism().map_or(1, usize::from));
        if workers < 2 {
            return files.iter().map(|file| query(self, file)).collect();
        }
        let query = &query;
        let batch = |facade: &Self, files: &[FileInfo]| {
            files
                .iter()
                .map(|file| query(facade, file))
                .collect::<Vec<_>>()
        };
        thread::scope(|scope| {
            let mut tasks = Vec::with_capacity(workers);
            for chunk in files.chunks(files.len().div_ceil(workers)) {
                let facade = self.clone();
                // Deep Python expressions and inferred types can grow the stack.
                let task = thread::Builder::new()
                    .stack_size(16 * 1024 * 1024)
                    .spawn_scoped(scope, move || batch(&facade, chunk));
                tasks.push((chunk, task));
            }
            tasks
                .into_iter()
                .flat_map(|(chunk, task)| match task {
                    Ok(worker) => worker
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                    Err(_) => batch(self, chunk),
                })
                .collect()
        })
    }
}
