# discord

Discord Rich Presence: what you do in H7 shows on your Discord profile,
as "Working", "Running Bash" or "Edit lib.rs". It needs the Discord
desktop app running on the same machine; without it nothing is shown.

## Settings

All of them are off by default except `show_model`, so a card says
little until you allow more.

- `show_title`: show the chat's name (the one you or autotitle gave it;
  never its first message).
- `show_folder`: show the folder's name.
- `show_action`: show the program or file ("Running cargo", "Edit
  lib.rs") instead of only the tool ("Running Bash"); never arguments,
  URLs or searches.
- `show_model`: show the model (Opus, Sonnet or Haiku) in the logo's
  tooltip.
- `model_images`: the models your own Discord app has art for, shown as
  the small image.
- `client_id`: your own Discord app's Application ID instead of
  h7.dev's. Leave it empty for H7's.
