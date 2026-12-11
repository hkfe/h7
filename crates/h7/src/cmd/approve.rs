//! `h7 approve`: answer a session's pending approval from a script.

use std::process::ExitCode;

use clap::Args;
use h7_client::ClientError;
use h7_protocol::methods::{Empty, SessionApproveParams, method};
use h7_protocol::rpc::code;

use super::connect;

#[derive(Debug, Args)]
pub struct ApproveArgs {
    /// Session that asked for approval.
    session_id: String,
    /// The approval's id, as printed in `[approval <id>] ...`.
    approval_id: String,
    /// Deny instead of approving.
    #[arg(long)]
    deny: bool,
}

/// Exits 0 once the answer is recorded; fails (exit 1) if the approval is not
/// pending (unknown, or already answered) or the session does not exist.
pub fn run(args: ApproveArgs) -> anyhow::Result<ExitCode> {
    super::runtime()?.block_on(async {
        let client = connect(false).await?;
        let params = SessionApproveParams {
            session_id: args.session_id.clone(),
            approval_id: args.approval_id.clone(),
            approved: !args.deny,
        };
        let answered: Result<Empty, ClientError> =
            client.request(method::SESSION_APPROVE, params).await;
        answered.map_err(|error| explain(error, &args.session_id, &args.approval_id))?;
        Ok(ExitCode::SUCCESS)
    })
}

/// A message naming the session and approval for the errors a script
/// is expected to meet; other errors pass through unchanged.
fn explain(error: ClientError, session_id: &str, approval_id: &str) -> anyhow::Error {
    match &error {
        ClientError::Rpc(rpc) if rpc.code == code::APPROVAL_NOT_PENDING => anyhow::anyhow!(
            "approval {approval_id} is not pending in session {session_id}: \
             it is unknown or was already answered"
        ),
        ClientError::Rpc(rpc) if rpc.code == code::SESSION_NOT_FOUND => {
            anyhow::anyhow!("session {session_id} not found")
        }
        _ => error.into(),
    }
}

#[cfg(test)]
mod tests {
    use h7_protocol::rpc::RpcError;

    use super::*;

    #[test]
    fn expected_errors_name_the_session_and_approval() {
        let rpc = |c| ClientError::Rpc(RpcError::new(c, "server text"));
        assert_eq!(
            explain(rpc(code::APPROVAL_NOT_PENDING), "s1", "a1").to_string(),
            "approval a1 is not pending in session s1: it is unknown or was already answered"
        );
        assert_eq!(
            explain(rpc(code::SESSION_NOT_FOUND), "s1", "a1").to_string(),
            "session s1 not found"
        );
        let other = explain(rpc(code::BACKEND_FAILED), "s1", "a1").to_string();
        assert!(other.contains("server text"), "{other}");
    }
}
