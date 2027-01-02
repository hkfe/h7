# chats

## 0.8.1

- Deprecated: H7 0.6.2 has `/rename`, `/pin` and `/unpin` built in, so this plugin is no longer a default and H7 0.6.2 or newer does not install it. A copy you already have is hidden behind the built-ins (its commands still run as `/chats:rename` and the like); `h7 plugin remove chats` removes it.

## 0.8.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).
- Lists the `thread` scope `edit`, which renaming and pinning need. H7 0.6 grants `thread` no scope a plugin does not list.

## 0.7.0

- `/rename`, `/pin` and `/unpin` answer in the window that ran them, as the command's reply, instead of a toast in every window.
- A name typed in the `/rename` field is confirmed with a note in that window.

## 0.6.0

- Runs on H7 0.6: rename and pin are calls to the thread (`Thread:At(thread)`).
- `/clear` and `/resume` are gone: plugins cannot drive a window on 0.6.
- An empty name no longer removes the name: H7 0.6 refuses an empty one.
- `/rename` alone shows its field as a card on the thread.

## 0.5.0

- Plugin API v2: the commands go through Input, Chat and Windows.
- `/clear` starts the new chat in the folder of the thread the window
  shows, not the folder the window started in.
- `/rename` alone opens a field to type the name; an empty one removes it.
