#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_api::ApiBackend;
use h7_backend_contract::*;

#[test]
fn every_model_has_input_output_and_cache_prices() {
    let backend = ApiBackend::new().unwrap();
    let m = backend.manifest();
    assert!(!m.models.is_empty());
    for model in &m.models {
        // Cache hits are priced too, or cost is wrong whenever caching works.
        let prices = [
            model.price_input_per_mtok,
            model.price_output_per_mtok,
            model.price_cache_read_per_mtok,
            model.price_cache_write_per_mtok,
        ];
        assert!(prices.iter().all(Option::is_some), "{}", model.id);
    }
}

#[test]
fn the_api_key_is_a_secret_with_no_default_and_write_only() {
    let backend = ApiBackend::new().unwrap();
    let m = backend.manifest();
    assert!(m.settings["api_key"].secret);
    assert!(m.settings["api_key"].default.is_none());
    assert_eq!(
        m.settings_schema()["properties"]["api_key"]["writeOnly"],
        true
    );
}

#[test]
fn the_api_backend_has_no_stream_parser() {
    let backend = ApiBackend::new().unwrap();
    assert!(backend.parser(&ParserOptions::default()).is_none());
}
