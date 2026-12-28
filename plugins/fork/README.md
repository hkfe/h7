# fork

`/fork [name]` branches this thread into a new thread. The new thread has
this thread's conversation; its first message forks the agent's session,
and the thread you forked from is left as it was.

- The new thread is named `name`, or `fork: <this chat's name>`.
- Pick it in the chat list: on H7 0.6 a plugin cannot open it in your window.
- The agent must be able to fork its session, and the thread must have one
  (send a message first).
