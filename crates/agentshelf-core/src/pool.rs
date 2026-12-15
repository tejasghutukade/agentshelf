//! A small pool of engines, each with its own SQLite connection.
//!
//! SQLite in WAL mode lets many connections read while one writes, but a
//! single connection serves one call at a time. Sharing one engine behind a
//! mutex made a slow call (a semantic query starting the embedding server, a
//! quote check across many documents, deleting a large library) hold up every
//! other caller: the desktop UI and agents connected over MCP. With a pool,
//! callers run side by side and only wait when every connection is busy.
//!
//! Models are shared: attaching a model to any checked-out engine (e.g. with
//! `models::attach`) is passed on to the whole pool when it is returned.

use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::engine::Engine;
use crate::error::Result;
use crate::inference::{Embedder, Reranker};
use crate::paths::AppPaths;

#[derive(Clone, Default)]
struct Models {
    embedder: Option<Arc<dyn Embedder>>,
    reranker: Option<Arc<dyn Reranker>>,
    rerank_depth: usize,
}

impl Models {
    fn of(engine: &Engine) -> Self {
        Self {
            embedder: engine.embedder().cloned(),
            reranker: engine.reranker().cloned(),
            rerank_depth: engine.rerank_depth(),
        }
    }

    fn same(&self, other: &Self) -> bool {
        fn eq<T: ?Sized>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        }
        eq(&self.embedder, &other.embedder)
            && eq(&self.reranker, &other.reranker)
            && self.rerank_depth == other.rerank_depth
    }
}

pub struct EnginePool {
    idle: Mutex<Vec<Engine>>,
    returned: Condvar,
    models: Mutex<Models>,
}

/// Default number of connections for interactive use.
pub const DEFAULT_SIZE: usize = 4;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding the lock leaves plain data behind; keep going.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl EnginePool {
    /// Open `size` engines on the data folder.
    pub fn open(paths: &AppPaths, size: usize) -> Result<Arc<Self>> {
        let engines = (0..size.max(1))
            .map(|_| Engine::open(paths))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self::from_engines(engines))
    }

    /// A pool of one, around an existing engine (tests, embedding).
    pub fn from_engine(engine: Engine) -> Arc<Self> {
        Self::from_engines(vec![engine])
    }

    fn from_engines(engines: Vec<Engine>) -> Arc<Self> {
        let models = engines.first().map(Models::of).unwrap_or_default();
        Arc::new(Self {
            idle: Mutex::new(engines),
            returned: Condvar::new(),
            models: Mutex::new(models),
        })
    }

    /// Check out an engine, waiting while all are busy.
    pub fn get(&self) -> PooledEngine<'_> {
        let mut idle = lock(&self.idle);
        let mut engine = loop {
            match idle.pop() {
                Some(e) => break e,
                None => idle = self.returned.wait(idle).unwrap_or_else(|e| e.into_inner()),
            }
        };
        drop(idle);
        let models = lock(&self.models).clone();
        if !Models::of(&engine).same(&models) {
            engine.set_models(models.embedder.clone(), models.reranker.clone(), models.rerank_depth);
        }
        PooledEngine {
            pool: self,
            engine: Some(engine),
            models,
        }
    }

    /// Use these models on every engine of the pool.
    pub fn set_models(
        &self,
        embedder: Option<Arc<dyn Embedder>>,
        reranker: Option<Arc<dyn Reranker>>,
        rerank_depth: usize,
    ) {
        *lock(&self.models) = Models {
            embedder,
            reranker,
            rerank_depth: rerank_depth.max(1),
        };
    }

    pub fn embedder(&self) -> Option<Arc<dyn Embedder>> {
        lock(&self.models).embedder.clone()
    }
}

/// An engine on loan from a pool; returned when dropped.
pub struct PooledEngine<'a> {
    pool: &'a EnginePool,
    engine: Option<Engine>,
    /// The pool's models when this engine was checked out.
    models: Models,
}

impl Deref for PooledEngine<'_> {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        self.engine.as_ref().expect("engine present until drop")
    }
}

impl DerefMut for PooledEngine<'_> {
    fn deref_mut(&mut self) -> &mut Engine {
        self.engine.as_mut().expect("engine present until drop")
    }
}

impl Drop for PooledEngine<'_> {
    fn drop(&mut self) {
        let Some(engine) = self.engine.take() else { return };
        let now = Models::of(&engine);
        if !now.same(&self.models) {
            // Models were attached through this engine: share them.
            *lock(&self.pool.models) = now;
        }
        lock(&self.pool.idle).push(engine);
        self.pool.returned.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct Fake;
    impl Embedder for Fake {
        fn model_id(&self) -> &str {
            "fake"
        }
        fn dim(&self) -> usize {
            2
        }
        fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
        }
        fn embed_query(&self, _: &str) -> Result<Vec<f32>> {
            Ok(vec![1.0, 0.0])
        }
    }

    #[test]
    fn engines_are_used_side_by_side() {
        let dir = tempfile::tempdir().unwrap();
        let pool = EnginePool::open(&AppPaths::at(dir.path()), 2).unwrap();
        let a = pool.get();
        let b = pool.get(); // a second caller is not blocked by the first
        a.ensure_collection("one").unwrap();
        assert_eq!(b.collections().unwrap().len(), 1, "same database");
        // A third waits until one is returned.
        let waiter = {
            let pool = pool.clone();
            std::thread::spawn(move || pool.get().collections().unwrap().len())
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(!waiter.is_finished());
        drop(a);
        assert_eq!(waiter.join().unwrap(), 1);
        drop(b);
    }

    #[test]
    fn models_attached_to_one_engine_reach_all() {
        let dir = tempfile::tempdir().unwrap();
        let pool = EnginePool::open(&AppPaths::at(dir.path()), 2).unwrap();
        {
            let mut e = pool.get();
            e.set_models(Some(Arc::new(Fake)), None, 10);
        }
        let a = pool.get();
        let b = pool.get();
        assert!(a.embedder().is_some() && b.embedder().is_some());
        assert!(pool.embedder().is_some());
    }
}
