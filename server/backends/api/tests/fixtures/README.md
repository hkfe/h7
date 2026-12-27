# api backend test fixtures

`models_page*.json` are synthetic Models API list pages (`GET /v1/models`),
written for these tests, not recorded. Their shape follows the `ModelInfo`
and `ModelCapabilities` types of the `anthropic` 0.5.0 SDK (every field
the SDK requires is present). The model ids are made up.

- `models_page1.json` + `models_page2.json`: one listing over two pages
  (`has_more`, `last_id`); `claude-test-a` is listed on both.
- `models_page_one.json`: a one-page listing.
