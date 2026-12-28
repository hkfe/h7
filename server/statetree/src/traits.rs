//! Small shared traits.

use std::future::Future;
use std::pin::Pin;

use h7_kernel::Address;

use crate::value::Value;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Read access to the tree for derivers.
pub trait TreeRead {
    fn get(&self, addr: &Address, prop: &str) -> Option<&Value>;
    fn exists(&self, addr: &Address) -> bool;
}
