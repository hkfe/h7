Synthetic: written from the app-server JSON schema of codex-cli 0.178.0, not recorded from a real run.

`collab.jsonl`: also synthetic, hand-built for H7 0.6 from the app-server
v2 `collabAgentToolCall` item: a spawned agent on thread `c1` that answers
one turn and is closed. Not confirmed against a real run. Two cases it
cannot show, to check against a recording: a child's `thread/started`
carries no `threadId`, so the parser takes it as its own thread's (harmless
once the thread is known: `thread/started` maps to nothing); and child
notifications that arrive before the `spawnAgent` `item/completed` names
the child are dropped.

`model_list.json`: also synthetic, hand-built for H7 0.6 from the
`ModelListResponse` and `Model` types of codex-cli 0.178.0
(`codex-rs/app-server-protocol/src/protocol/v2/model.rs` at tag
`rust-v0.178.0`). Each key holds the `result` of each `model/list` reply in
turn (ids are the parser's own, so the tests add them):

| key | what it shows |
| --- | --- |
| `one_page` | one page; `model` names an entry over `id`; an empty `displayName` falls back to it; `inputModalities` left out means images; a second preset of a model is dropped; a model with no `supportedReasoningEfforts` gets no effort option |
| `two_pages` | a `nextCursor` of `c1` and a last page; the model repeated on page two is dropped |
| `repeated_cursor` | page two gives the cursor `c1` again: the list is abandoned |
| `after_change` | the list after an account change, reported whole |

The relisting trigger: the 0.178.0 protocol has no notification for the
model list itself (no `model/list/changed`; see
`server_notification_definitions!` in
`codex-rs/app-server-protocol/src/protocol/common.rs`). The models follow
the account and its provider, and Codex sends `account/updated` after a
login, logout, workspace switch, or once routing is ready at startup
(`codex-rs/app-server/README.md`, which tells clients to reread then). The
parser lists again on `account/updated`.
