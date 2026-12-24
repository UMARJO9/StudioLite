//! Where a running task reports to.

use std::sync::Arc;

/// Cheap to clone, may be called from any thread.
pub struct Channel<T>(Arc<dyn Fn(T) + Send + Sync>);

impl<T> Clone for Channel<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Channel<T> {
    pub fn new(receive: impl Fn(T) + Send + Sync + 'static) -> Self {
        Self(Arc::new(receive))
    }

    pub fn send(&self, event: T) {
        (self.0)(event);
    }
}
