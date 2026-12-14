//! Identical simultaneous requests share one background task.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;

use futures::FutureExt;
use futures::future::{BoxFuture, Shared};

/// The result of a shared task; `None` when the task panicked.
pub type SharedTask<T> = Shared<BoxFuture<'static, Option<T>>>;

pub struct Inflight<T> {
    tasks: Mutex<HashMap<String, SharedTask<T>>>,
}

impl<T: Clone + Send + Sync + 'static> Inflight<T> {
    pub fn new() -> Self {
        Self { tasks: Mutex::new(HashMap::new()) }
    }

    pub fn is_running(&self, key: &str) -> bool {
        let tasks = self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        tasks.get(key).is_some_and(|task| task.peek().is_none())
    }

    /// The task running for the key, or a new task from `start`; true when this call started it.
    /// The task runs to the end even when nobody waits for it any more.
    pub fn join_or_start<F>(&self, key: &str, start: impl FnOnce() -> F) -> (SharedTask<T>, bool)
    where
        F: Future<Output = T> + Send + 'static,
    {
        let mut tasks = self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        tasks.retain(|_, task| task.peek().is_none());
        if let Some(task) = tasks.get(key) {
            return (task.clone(), false);
        }
        let handle = tokio::spawn(start());
        let task = async move { handle.await.ok() }.boxed().shared();
        tasks.insert(key.to_owned(), task.clone());
        (task, true)
    }
}
