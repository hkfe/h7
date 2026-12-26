Synthetic: written from the app-server JSON schema of codex-cli 0.178.0, not recorded from a real run.

`collab.jsonl`: also synthetic, hand-built for H7 0.6 from the app-server
v2 `collabAgentToolCall` item: a spawned agent on thread `c1` that answers
one turn and is closed. Not confirmed against a real run. Two cases it
cannot show, to check against a recording: a child's `thread/started`
carries no `threadId`, so the parser takes it as its own thread's (harmless
once the thread is known: `thread/started` maps to nothing); and child
notifications that arrive before the `spawnAgent` `item/completed` names
the child are dropped.
