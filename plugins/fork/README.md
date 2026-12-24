# fork

`/fork [name]` branches this thread into a new chat and opens it in your
window. The new thread has this thread's transcript; its first message
starts a chat of its own, and the thread you forked from is left as it was.

- The new chat is named `name`, or `fork: <this chat's name>`.
- In transcript mode, `/fork` forks at the focused row: the new chat ends
  at that message.

A thread gets its chat with its first message: `/fork` waits for it.

Screenshot: `assets/fork.png`.
