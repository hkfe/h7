//! What a service needs from the Warden after the router's gate admitted a
//! call (Plan 7 decision 5): the caller's verified grant, the level it runs
//! at, and its paths resolved through the same folder jail as the gate.

use std::path::PathBuf;
use std::sync::Arc;

use h7_identity::{Enforce, Level, VerifiedGrant};
use h7_kernel::{Address, Grant};

use crate::{Origin, PathAccess, Refusal, Taint, Warden};

impl Warden {
    /// The verified grant of an envelope the gate already admitted. The gate
    /// cached it under (origin, from); if it has been evicted it is verified
    /// again. Expiry and owner are checked on every call, as `check` does.
    ///
    /// The sender is not bound to its link here: the gate did that before it
    /// admitted the envelope, and every 0.6.0 host call is `Origin::Local`.
    /// A future caller that passes `Origin::Remote` without going through
    /// the gate first must bind the sender itself.
    pub fn caller(
        &self,
        origin: Origin,
        from: &Address,
        to: &Address,
        grant: &Grant,
        now_ms: u64,
    ) -> Result<Arc<VerifiedGrant>, Refusal> {
        let now_secs = now_ms / 1000;
        let verified = self.grant_of(&(origin, from.clone()), grant, now_secs)?;
        if now_secs > verified.effective.expires_at {
            return Err(Refusal::GrantExpired);
        }
        if verified.effective.owner != to.owner() {
            return Err(Refusal::GrantOwnerMismatch(
                verified.effective.owner.clone(),
            ));
        }
        Ok(verified)
    }

    /// The level a grant runs at in 0.6.0: I0 and I1 as asked, I2 as I1,
    /// I3 and I4 refused (Plan 4 decision 3).
    pub fn runs_as(grant: &VerifiedGrant) -> Result<Level, Refusal> {
        let level = grant.effective.isolation;
        level
            .enforce(Enforce::V0_6)
            .map(|effective| effective.runs_as)
            .ok_or_else(|| Refusal::IsolationUnavailable(level.to_string()))
    }

    /// Resolves paths exactly as `check` resolves an `Action::Tool`'s listed
    /// paths: at I1 inside `<root>/<subdir>` or refused, writes refused under
    /// a read-only grant; at I0 a path outside the jail is returned as given
    /// and marks `OUTSIDE_WORKSPACE`. No paths need no workspace.
    pub fn resolve_paths(
        &self,
        grant: &VerifiedGrant,
        wanted: &[PathAccess],
    ) -> Result<(Vec<PathBuf>, Taint), Refusal> {
        let runs_as = Warden::runs_as(grant)?;
        let mut taint = Taint::NONE;
        let paths = self.paths(grant, runs_as, wanted, &mut taint)?;
        Ok((paths, taint))
    }
}
