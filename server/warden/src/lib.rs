//! The Warden: the one security gate. Every envelope's grant is verified
//! (cached per sender and link), its isolation level enforced (I0, I1 in
//! 0.6.0), budgets charged, taint marked and an audit entry written.
//! Refusals are coded. Also the vault: secrets that only ever reach a
//! child process environment.

mod action;
mod audit;
mod budgets;
mod cache;
mod coded;
mod envelope;
mod jail;
mod refusal;
mod service;
mod taint;
mod vault;
mod warden;

pub use action::{Action, ActorKind, PathAccess, Paths};
pub use audit::{
    AuditEntry, AuditSink, Decision, GrantSeen, MemoryAudit, NullAudit, TOOL_LABEL_MAX_CHARS,
    action_label,
};
pub use budgets::{BudgetCaps, BudgetKey, BudgetLevel, Budgets, Charge, MemoryBudgets};
pub use cache::SenderCache;
pub use coded::CODES;
pub use envelope::{Checked, Classify, WardenGate};
pub use jail::{Jail, JailError};
pub use refusal::Refusal;
pub use taint::Taint;
pub use vault::{
    MAX_VAULT_BYTES, RedactedCommand, SecretName, SecretSink, SecretValue, Vault, VaultError,
};
pub use warden::{
    Admitted, Origin, Request, StaticWorkspaces, Warden, WardenConfig, Workspaces, budget_chain,
};
