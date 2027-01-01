//! Grants for clients (decision 9). A client links with its own key; the
//! gateway mints its root grant with the node key from a template, and
//! the server's wire adapter stamps it on client envelopes that carry
//! none before the Warden check.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use h7_identity::{Keypair, Level, Limits, Tools, mint};
use h7_kernel::{Address, Envelope, Grant, Kind};

use crate::GatewayError;

/// A client's default limits: I1, no workspace, no budgets. The expiry
/// is set when the grant is minted.
pub fn client_limits(owner: &str, tools: Tools) -> Limits {
    Limits {
        owner: owner.to_owned(),
        tools,
        workspace: None,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        // Not I0: a client is a person's tool, not the server itself.
        // A paired client may be given I0 explicitly (Task 19, owner question 10).
        isolation: Level::I1,
        expires_at: 0,
    }
}

/// The gateway's own grant: only `prompt:reply`, at I0.
pub fn gateway_limits(owner: &str) -> Limits {
    Limits {
        isolation: Level::I0,
        ..client_limits(owner, Tools::only(["prompt:reply"]))
    }
}

type TokenMap = HashMap<Address, (Bytes, u64)>;

/// Mints and caches one root grant per client address.
pub struct ClientGrants {
    issuer: Arc<Keypair>,
    template: Limits,
    ttl: Duration,
    /// Token and its expiry in unix seconds, per holder.
    tokens: Mutex<TokenMap>,
    /// Per-client limits set at pairing; others use `template`.
    templates: Mutex<HashMap<Address, Limits>>,
}

impl ClientGrants {
    /// Grants signed by `issuer` from `template`, each valid for `ttl`.
    pub fn new(issuer: Arc<Keypair>, template: Limits, ttl: Duration) -> ClientGrants {
        ClientGrants {
            issuer,
            template,
            ttl,
            tokens: Mutex::new(HashMap::new()),
            templates: Mutex::new(HashMap::new()),
        }
    }

    fn tokens(&self) -> MutexGuard<'_, TokenMap> {
        self.tokens.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ttl_s(&self) -> u64 {
        self.ttl.as_secs().max(2)
    }

    /// Gives `holder` its own limits (a paired client) and drops its
    /// cached token so the next one uses them.
    pub fn set_template(&self, holder: &Address, limits: Limits) {
        // Not nested: `templates` is released before `tokens` is taken.
        self.templates
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(holder.clone(), limits);
        self.tokens().remove(holder);
    }

    /// Takes `holder`'s own limits away (its pairing is gone) and drops its
    /// cached token: its next token is minted from the default template.
    pub fn drop_template(&self, holder: &Address) {
        self.templates
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(holder);
        self.tokens().remove(holder);
    }

    /// Mints a fresh token for `holder`. Callers hold the `tokens` guard
    /// across this call and the insert, so a `set_template` or `forget`
    /// that runs meanwhile waits and then removes what was minted from
    /// the old template. Lock order is `tokens` then `templates`;
    /// `set_template` takes them one after the other, never nested.
    fn mint_for(&self, holder: &Address, now_s: u64) -> Result<(Bytes, u64), GatewayError> {
        let mut limits = self
            .templates
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(holder)
            .cloned()
            .unwrap_or_else(|| self.template.clone());
        limits.expires_at = now_s.saturating_add(self.ttl_s());
        let tok = mint(&self.issuer, &limits).map_err(|e| GatewayError::Grant(e.to_string()))?;
        Ok((Bytes::from(tok.into_bytes()), limits.expires_at))
    }

    /// The cached token while more than half its life is left, else a
    /// fresh one. Expiry in unix milliseconds.
    pub fn token_with_expiry(
        &self,
        holder: &Address,
        now_ms: u64,
    ) -> Result<(Bytes, u64), GatewayError> {
        let now_s = now_ms / 1000;
        let fresh_until = now_s.saturating_add(self.ttl_s() / 2);
        let mut tokens = self.tokens();
        if let Some((tok, expires)) = tokens.get(holder)
            && *expires > fresh_until
        {
            return Ok((tok.clone(), expires.saturating_mul(1000)));
        }
        let (bytes, expires) = self.mint_for(holder, now_s)?;
        tokens.insert(holder.clone(), (bytes.clone(), expires));
        Ok((bytes, expires.saturating_mul(1000)))
    }

    /// `token_with_expiry` without the expiry.
    pub fn token(&self, holder: &Address, now_ms: u64) -> Result<Bytes, GatewayError> {
        self.token_with_expiry(holder, now_ms).map(|(t, _)| t)
    }

    /// Always mints a fresh token and caches it. Expiry in unix milliseconds.
    pub fn renew(&self, holder: &Address, now_ms: u64) -> Result<(Bytes, u64), GatewayError> {
        let mut tokens = self.tokens();
        let (bytes, expires) = self.mint_for(holder, now_ms / 1000)?;
        tokens.insert(holder.clone(), (bytes.clone(), expires));
        Ok((bytes, expires.saturating_mul(1000)))
    }

    /// Adds the client's token to a client call or stream open that has
    /// no grant. Every other envelope passes through unchanged.
    pub fn stamp(&self, env: Envelope, now_ms: u64) -> Result<Envelope, GatewayError> {
        let wants = matches!(env.kind, Kind::Call | Kind::StreamOpen);
        if !wants || !matches!(env.grant, Grant::None) || env.from.kind() != Some("client") {
            return Ok(env);
        }
        let tok = self.token(&env.from, now_ms)?;
        Ok(env.with_grant(Grant::Token(tok)))
    }

    /// Drops `holder`'s cached token (its connection is gone). Its paired
    /// template stays.
    pub fn forget(&self, holder: &Address) {
        self.tokens().remove(holder);
    }
}
