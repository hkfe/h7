pub mod codes {
    pub const UNKNOWN_NODE: &str = "h7/placement_unknown_node";
    pub const NO_BACKEND: &str = "h7/placement_no_backend";
    pub const STALE: &str = "h7/placement_stale";
    pub const REMOTE: &str = "h7/placement_remote";
    pub const OWNER: &str = "h7/placement_owner";
    pub const BAD_MESSAGE: &str = "h7/placement_bad_message";
    pub const ALL: [&str; 6] = [UNKNOWN_NODE, NO_BACKEND, STALE, REMOTE, OWNER, BAD_MESSAGE];
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlacementError {
    #[error("no node named {node} has advertised itself")]
    UnknownNode { node: String },
    #[error("node {node} does not run backend {backend}")]
    NoBackend { node: String, backend: String },
    #[error("node {node} last advertised {age_ms} ms ago")]
    Stale { node: String, age_ms: u64 },
    #[error("{node} is another node; running threads elsewhere is not built in 0.6.0")]
    Remote { node: String },
    #[error("an advert for owner {got} reached a node of {want}")]
    Owner { want: String, got: String },
}

impl PlacementError {
    pub fn code(&self) -> &'static str {
        match self {
            PlacementError::UnknownNode { .. } => codes::UNKNOWN_NODE,
            PlacementError::NoBackend { .. } => codes::NO_BACKEND,
            PlacementError::Stale { .. } => codes::STALE,
            PlacementError::Remote { .. } => codes::REMOTE,
            PlacementError::Owner { .. } => codes::OWNER,
        }
    }

    pub fn next_step(&self) -> &'static str {
        match self {
            PlacementError::UnknownNode { .. } => {
                "leave the node out to run at home, or start H7 on that node"
            }
            PlacementError::NoBackend { .. } => {
                "install the backend on that node, or pick another node"
            }
            PlacementError::Stale { .. } => "check that node is up; it advertises every 10 s",
            PlacementError::Remote { .. } => {
                "leave the node out: 0.6.0 runs threads on the home node"
            }
            PlacementError::Owner { .. } => "pair the node with this owner first",
        }
    }
}

/// Joins placement errors to `h7-errors` (spec 10.2, Plan 11a Task 10).
/// The kernel's seams take `&'static str`, so the inherent `code()` stays
/// text; every text above is a valid code (the rule test checks `ALL`).
impl h7_errors::Coded for PlacementError {
    fn code(&self) -> h7_errors::Code {
        const FALLBACK: h7_errors::Code = h7_errors::Code::new(codes::BAD_MESSAGE);
        h7_errors::Code::parse(PlacementError::code(self)).unwrap_or(FALLBACK)
    }

    fn next_step(&self) -> Option<String> {
        Some(PlacementError::next_step(self).to_string())
    }
}
