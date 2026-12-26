//! The Warden: the one security gate. Every envelope's grant is verified
//! (cached per sender and link), its isolation level enforced (I0, I1 in
//! 0.6.0), budgets charged, taint marked and an audit entry written.
//! Refusals are coded. Also the vault: secrets that only ever reach a
//! child process environment.

mod action;
mod budgets;
mod cache;
mod coded;
mod jail;
mod refusal;
mod taint;
mod vault;

pub use action::{Action, ActorKind, PathAccess, Paths};
pub use budgets::{BudgetCaps, BudgetKey, BudgetLevel, Budgets, Charge, MemoryBudgets};
pub use cache::SenderCache;
pub use coded::CODES;
pub use jail::{Jail, JailError};
pub use refusal::Refusal;
pub use taint::Taint;
pub use vault::{
    MAX_VAULT_BYTES, RedactedCommand, SecretName, SecretSink, SecretValue, Vault, VaultError,
};

// PROBE ONLY (not for merge): #1372's Classify trait, same signature.
pub trait Classify<P>: Send + Sync {
    fn action(&self, env: &h7_kernel::Envelope<P>) -> Action;
}
