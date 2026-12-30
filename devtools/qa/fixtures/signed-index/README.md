# signed-index

What `devtools/plugins/sign_plugin.py publish` writes, made with test keys (seeds of
32 bytes of 1 for `release-test` and 2 for `ci-test`). Python's tests
(`devtools/plugins/tests/test_sign_plugin.py`) check it is up to date, and H7's Rust tests
(`pkg::engine::tests`) verify `published/` with `keys.toml`.

- Inputs: `packed/` (as `h7-server plugin publish --dry-run` writes each
  plugin), `plugins/` (the folders packed: each build must hold exactly
  their files), `registry.toml`, `stable-apis/`.
- Outputs: `signatures.toml` (the offline counter-signature of `hello`)
  and `published/` (`notes` signed by CI, `later` held for a later H7).

`packed/*/builds/` are what h7-server's packer makes of `plugins/`
(`plugin_cmd::pack::tests` checks it). After a change to `plugins/` or
to the packer, run that test with `H7_REGEN_SIGNED_INDEX=1` to rewrite
them, then remake the rest with `python devtools/plugins/tests/test_sign_plugin.py regen`.
The files are compared byte for byte (`-text` in `.gitattributes`).
