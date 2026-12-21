// The demo the mock gateway serves in `npm run dev`.

import type { MockScript } from "./gateway.ts"

export const DEMO: MockScript = {
  cwd: "/home/you/project",
  ui: [{ kind: "theme", name: "ember", colors: {} }],
  threads: [
    {
      session: {
        session_id: "s1",
        rev: 1,
        chat_id: "c1",
        title: "Fix the flaky reconnect test",
        pinned: false,
        cwd: "/home/you/project",
        model: "opus",
        mode: "default",
        busy: false,
        waiting: false,
        attached_clients: 0,
      },
      transcript: [
        { kind: "user", text: "Why does reconnect.test.ts fail on Windows?" },
        { kind: "text", text: "The pipe closes before the server writes its last line. Let me look." },
        { kind: "tool_call", id: "t0", name: "Read", input: { file_path: "test/reconnect.test.ts" } },
        { kind: "tool_result", id: "t0", output: "...", is_error: false },
        { kind: "text", text: "The test waits 100 ms; the server can take longer to start. I'll wait for its hello instead." },
      ],
    },
  ],
}
