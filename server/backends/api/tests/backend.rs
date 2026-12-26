#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_api::{ApiBackend, Effort};
use h7_backend_contract::*;

#[test]
fn the_manifest_lists_models_with_prices_and_a_secret_key() {
    let backend = ApiBackend::new().unwrap();
    let m = backend.manifest();
    assert_eq!(backend.id(), "api");
    assert_eq!(m.backend.kind, BackendKind::Api);
    assert_eq!(m.default_model().unwrap().id, "claude-opus-5-6");
    for model in &m.models {
        assert!(
            model.price_input_per_mtok.is_some() && model.price_output_per_mtok.is_some(),
            "{}",
            model.id
        );
        // Cache hits are priced too, or cost is wrong whenever caching works.
        assert!(
            model.price_cache_read_per_mtok.is_some() && model.price_cache_write_per_mtok.is_some(),
            "{}",
            model.id
        );
        assert_eq!(model.context, 1_000_000);
        assert!(
            u64::from(backend.default_max_tokens()) <= model.max_output,
            "{}",
            model.id
        );
    }
    assert!(m.settings["api_key"].secret && m.settings["api_key"].default.is_none());
    assert_eq!(
        m.settings_schema()["properties"]["api_key"]["writeOnly"],
        true
    );
    assert_eq!(backend.default_effort(), Effort::Medium);
    assert_eq!(backend.default_max_tokens(), 64_000);
    assert!(backend.parser(&ParserOptions::default()).is_none());
}
