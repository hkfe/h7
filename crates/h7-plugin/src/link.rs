//! How a plugin thread reaches the server runtime.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use h7_server::plugins::SessionActions;

#[derive(Clone)]
pub struct SessionLink {
    pub runtime: tokio::runtime::Handle,
    pub actions: Arc<dyn SessionActions>,
}

#[allow(dead_code)] // used by `ctx.send`; see `api::ctx`
/// A task on the server runtime, aborted when this is dropped.
pub(crate) struct AbortOnDrop<T>(pub tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl<T> Future for AbortOnDrop<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0).poll(cx) // JoinHandle is Unpin
    }
}
