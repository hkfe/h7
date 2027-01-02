# fork

## 0.8.1

- Deprecated: H7 0.6.2 has `/fork` built in, so this plugin is no longer a default and H7 0.6.2 or newer does not install it. A copy you already have is hidden behind the built-in (its command still runs as `/fork:fork`); `h7 plugin remove fork` removes it.

## 0.8.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).
- Lists the `thread` scope `fork`. H7 0.6 grants `thread` no scope a plugin does not list.

## 0.7.0

- `/fork` answers in the window that ran it, as the command's reply, instead of a toast in every window.

## 0.6.0

- Runs on H7 0.6: the copy is the thread's own fork call (`Thread:At(thread):Fork`).
- The new thread is not opened in the window: plugins cannot drive a window on 0.6. Pick it in the chat list.
- The fork takes the whole conversation; forking at the focused transcript row is not on 0.6.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: the spec's transcript and thread are typed. No change in behaviour.

## 0.5.0

- Plugin API v2: `/fork` goes through Input, Chat and Windows.
- In transcript mode, `/fork` forks at the focused row.
