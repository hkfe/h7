# signed-index

What `tools/sign_plugin.py publish` writes, made with test keys (seeds of
32 bytes of 1 for `release-test` and 2 for `ci-test`). Python's tests
(`tools/test_sign_plugin.py`) check it is up to date, and H7's Rust tests
(`pkg::engine::tests`) verify `published/` with `keys.toml`.

- Inputs: `packed/` (as `h7-server plugin publish --dry-run` writes each
  plugin), `plugins/` (the folders packed: each build must hold exactly
  their files), `registry.toml`, `stable-apis/`.
- Outputs: `signatures.toml` (the offline counter-signature of `hello`)
  and `published/` (`notes` signed by CI, `later` held for a later H7).

Remake it with `python tools/test_sign_plugin.py regen`. The files are
compared byte for byte (`-text` in `.gitattributes`).
