/// The codes as text, for the kernel's seams that take `&'static str`.
pub mod codes {
    use h7_errors::codes as c;

    pub const UNKNOWN_NODE: &str = c::PLACEMENT_UNKNOWN_NODE.as_str();
    pub const NO_BACKEND: &str = c::PLACEMENT_NO_BACKEND.as_str();
    pub const STALE: &str = c::PLACEMENT_STALE.as_str();
    pub const REMOTE: &str = c::PLACEMENT_REMOTE.as_str();
    pub const OWNER: &str = c::PLACEMENT_OWNER.as_str();
    pub const BAD_MESSAGE: &str = c::PLACEMENT_BAD_MESSAGE.as_str();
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
        <Self as h7_errors::Coded>::code(self).as_str()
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
/// The kernel's seams take `&'static str`, so the inherent `code()` is
/// this code's text.
impl h7_errors::Coded for PlacementError {
    fn code(&self) -> h7_errors::Code {
        use h7_errors::codes as c;
        match self {
            PlacementError::UnknownNode { .. } => c::PLACEMENT_UNKNOWN_NODE,
            PlacementError::NoBackend { .. } => c::PLACEMENT_NO_BACKEND,
            PlacementError::Stale { .. } => c::PLACEMENT_STALE,
            PlacementError::Remote { .. } => c::PLACEMENT_REMOTE,
            PlacementError::Owner { .. } => c::PLACEMENT_OWNER,
        }
    }

    fn next_step(&self) -> Option<String> {
        Some(PlacementError::next_step(self).to_string())
    }
}
