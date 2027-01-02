//! Log entry kinds the thread system writes or reads. Its own follow Plan
//! 5's "<key>.<event>" rule (`thread.toml`, `limits.toml`); backend records
//! keep Plan 6B's `mirror::kinds` names (Task 17 checks they match).

pub mod thread {
    pub const CREATED: &str = "thread.created";
    pub const TITLED: &str = "thread.titled";
    pub const TIER: &str = "thread.tier";
    pub const RULE_ADDED: &str = "thread.rule_added";
    pub const CHILD_SPAWNED: &str = "thread.child_spawned";
    pub const CHILD_DONE: &str = "thread.child_done";
    pub const IMAGES: &str = "thread.images";
    pub const RENAMED: &str = "thread.renamed";
    pub const PINNED: &str = "thread.pinned";
    pub const QUEUE: &str = "thread.queue";
    /// `thread.close` (its session ended). Not in [`ALL`]: no deriver
    /// reads it, and the state needs nothing from it (a later message
    /// continues the thread).
    pub const CLOSED: &str = "thread.closed";
    /// The reasoning effort a thread runs with (`set_effort`); no backend
    /// reports it, so only the thread actor writes it.
    pub const EFFORT_CHANGED: &str = "thread.effort_changed";
    /// The thread moved to another backend (`swap_backend`).
    pub const BACKEND_SWAPPED: &str = "thread.backend_swapped";
    /// What the next message brings to the backend the thread moved to, or
    /// that the last one was refused.
    /// Not in [`ALL`]: no deriver reads it.
    pub const HANDOFF: &str = "thread.handoff";
    /// A context chip was added (`attach_context`).
    pub const CONTEXT_ATTACHED: &str = "thread.context_attached";
    /// A context chip was removed or sent.
    pub const CONTEXT_REMOVED: &str = "thread.context_removed";
    /// A route asked for while the thread was busy, or a waiting one
    /// cleared (routes spec 6.2).
    pub const ROUTE_REQUESTED: &str = "thread.route_requested";
    /// The thread runs on another route from its next turn.
    pub const ROUTE_CHANGED: &str = "thread.route_changed";
    /// A summary of the history that does not fit a seed. Not in [`ALL`]:
    /// no deriver reads it.
    pub const CONTEXT_SUMMARY: &str = "thread.context_summary";
    /// The history the next message carried to its route. Not in [`ALL`]:
    /// no deriver reads it.
    pub const SEED_SENT: &str = "thread.seed_sent";
    /// A plugin's hook answered other than pass, faulted or was lost
    /// (plugin API v3 8.3). Not in [`ALL`]: no deriver reads it.
    pub const HOOKED: &str = "thread.hooked";
    /// An item the agent fetched through H7's context tools, tainted as
    /// a plugin's output (plugin API v3 23.3). Not in [`ALL`]: no deriver
    /// reads it.
    pub const CONTEXT_PULLED: &str = "thread.context_pulled";
    pub const ALL: [&str; 16] = [
        CREATED,
        TITLED,
        TIER,
        RULE_ADDED,
        CHILD_SPAWNED,
        CHILD_DONE,
        IMAGES,
        RENAMED,
        PINNED,
        QUEUE,
        EFFORT_CHANGED,
        BACKEND_SWAPPED,
        CONTEXT_ATTACHED,
        CONTEXT_REMOVED,
        ROUTE_REQUESTED,
        ROUTE_CHANGED,
    ];
}

pub mod limits {
    pub const CHANGED: &str = "limits.changed";
}

pub mod tree {
    pub const PROMPT_OPEN: &str = "tree.prompt_open";
    pub const PROMPT_CLOSED: &str = "tree.prompt_closed";
    pub const NOTICE: &str = "tree.notice";
    pub const NOTICE_CLEARED: &str = "tree.notice_cleared";
}

pub mod backend {
    pub const SESSION_STARTED: &str = "session_started";
    pub const TURN_STARTED: &str = "turn_started";
    pub const TURN_ENDED: &str = "turn_ended";
    pub const USAGE: &str = "usage";
    pub const APPROVAL_NEEDED: &str = "approval_needed";
    pub const QUESTION: &str = "question";
    pub const APPROVAL_CANCELLED: &str = "approval_cancelled";
    pub const APPROVAL: &str = "approval";
    pub const ANSWER: &str = "answer";
    pub const MODEL_CHANGED: &str = "model_changed";
    pub const AGENT_STARTED: &str = "agent_started";
    pub const AGENT_REOPENED: &str = "agent_reopened";
    pub const AGENT_ENDED: &str = "agent_ended";
    pub const AGENT_PROGRESS: &str = "agent_progress";
    pub const AGENT_USAGE: &str = "agent_usage";
    pub const USER_MESSAGE: &str = "user_message";
    pub const MODE_CHANGED: &str = "mode_changed";
    /// Not in [`ALL`]: only the agent node counts it.
    pub const TOOL_CALL: &str = "tool_call";
    pub const ALL: [&str; 17] = [
        SESSION_STARTED,
        TURN_STARTED,
        TURN_ENDED,
        USAGE,
        APPROVAL_NEEDED,
        QUESTION,
        APPROVAL_CANCELLED,
        APPROVAL,
        ANSWER,
        MODEL_CHANGED,
        AGENT_STARTED,
        AGENT_REOPENED,
        AGENT_ENDED,
        AGENT_PROGRESS,
        AGENT_USAGE,
        USER_MESSAGE,
        MODE_CHANGED,
    ];

    /// The same records as the server stores them: the schema codec
    /// (`h7_backend_services::SchemaCodec`) writes kind `thread.<record>`
    /// with the `pb::thread::<Record>Event` payload. Same order as [`ALL`].
    pub mod stored {
        pub const SESSION_STARTED: &str = "thread.session_started";
        pub const TURN_STARTED: &str = "thread.turn_started";
        pub const TURN_ENDED: &str = "thread.turn_ended";
        pub const USAGE: &str = "thread.usage";
        pub const APPROVAL_NEEDED: &str = "thread.approval_needed";
        pub const QUESTION: &str = "thread.question";
        pub const APPROVAL_CANCELLED: &str = "thread.approval_cancelled";
        pub const APPROVAL: &str = "thread.approval";
        pub const ANSWER: &str = "thread.answer";
        pub const MODEL_CHANGED: &str = "thread.model_changed";
        pub const AGENT_STARTED: &str = "thread.agent_started";
        pub const AGENT_REOPENED: &str = "thread.agent_reopened";
        pub const AGENT_ENDED: &str = "thread.agent_ended";
        pub const AGENT_PROGRESS: &str = "thread.agent_progress";
        pub const AGENT_USAGE: &str = "thread.agent_usage";
        pub const USER_MESSAGE: &str = "thread.user_message";
        /// The agent's text (no fact: read by the seed and `history_tokens`).
        pub const TEXT: &str = "thread.text";
        /// A notice in the conversation (no fact: clients show it).
        pub const NOTICE: &str = "thread.notice";
        pub const MODE_CHANGED: &str = "thread.mode_changed";
        /// Not in [`ALL`]: only the agent node counts it.
        pub const TOOL_CALL: &str = "thread.tool_call";
        /// Not in [`ALL`]: read by the seed and `history_tokens`.
        pub const TOOL_RESULT: &str = "thread.tool_result";
        pub const ALL: [&str; 17] = [
            SESSION_STARTED,
            TURN_STARTED,
            TURN_ENDED,
            USAGE,
            APPROVAL_NEEDED,
            QUESTION,
            APPROVAL_CANCELLED,
            APPROVAL,
            ANSWER,
            MODEL_CHANGED,
            AGENT_STARTED,
            AGENT_REOPENED,
            AGENT_ENDED,
            AGENT_PROGRESS,
            AGENT_USAGE,
            USER_MESSAGE,
            MODE_CHANGED,
        ];
    }
}
