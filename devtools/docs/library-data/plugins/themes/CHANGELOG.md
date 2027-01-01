# themes

## 0.7.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).

## 0.6.2

- ember's accent is `#ff6a1f` (was `#ff8f40`), H7's orange in every client.

## 0.6.1

- Its specs pass on the 0.6 harness (`expect(x).never`). No change in behaviour.

## 0.6.0

- Runs on H7 0.6: ember and ash are palette accents (`UI:Palette`). Each colours the tones a plugin UI uses (normal, dim, accent, ok, warn, error, bg, border); you pick one in your client, which keeps its own finer colours.
- The `palette` setting is gone: the choice is your client's, not the server's.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: StyLua formatting. No change in behaviour.

## 0.5.0

- Plugin API v2: the palettes go through `Theme:Register` and `Use`.
- Every token is defined, including the new `warn`.
- New: ash, a light palette, and the `palette` setting to pick it.

## 0.3.0 (unreleased build)

- The manifest moves to schema 2.
