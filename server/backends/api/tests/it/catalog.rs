#![allow(clippy::unwrap_used, clippy::expect_used)]

use anthropic::Page;
use anthropic::transport::mock::MockHttpClient;
use anthropic::types::models::{ModelInfo, ModelListParams};
use h7_backend_api::{models_from_page, models_offered};
use h7_backend_contract::{EventBody, OptionKind, ProviderModel, codes};
use serde_json::Value;

fn fixture(name: &str) -> Value {
    let text = match name {
        "models_page1.json" => include_str!("../fixtures/models_page1.json"),
        "models_page2.json" => include_str!("../fixtures/models_page2.json"),
        "models_page_one.json" => include_str!("../fixtures/models_page_one.json"),
        other => panic!("no fixture {other}"),
    };
    serde_json::from_str(text).unwrap()
}

/// Every page of one listing, fetched as Plan 6B does: the first page,
/// then `next_page` while the API says there is more (mock client: no
/// network).
async fn listing(files: &[&str]) -> Vec<Page<ModelInfo>> {
    let api = MockHttpClient::new();
    for file in files {
        api.push_json(200, fixture(file));
    }
    let first = api
        .client()
        .models()
        .list(ModelListParams::new())
        .await
        .unwrap();
    let mut pages = vec![first];
    while let Some(next) = pages.last().unwrap().next_page() {
        pages.push(next.await.unwrap());
    }
    assert_eq!(api.remaining(), 0, "every page was read");
    pages
}

fn offered(pages: &[Page<ModelInfo>]) -> (Vec<ProviderModel>, Vec<String>) {
    let (event, warnings) = models_offered(pages);
    let models = match event {
        EventBody::ModelsOffered { models } => models,
        other => panic!("expected ModelsOffered, got {other:?}"),
    };
    let codes = warnings
        .into_iter()
        .map(|warning| match warning {
            EventBody::Notice { code, .. } => code.unwrap(),
            other => panic!("expected a notice, got {other:?}"),
        })
        .collect();
    (models, codes)
}

/// (pages, kept ids, warning codes, label of the first kept model)
type PagesCase = (
    &'static [&'static str],
    &'static [&'static str],
    &'static [&'static str],
    &'static str,
);

#[tokio::test]
async fn the_pages_of_a_listing_join_into_one_whole_list() {
    let cases: [PagesCase; 2] = [
        (
            &["models_page_one.json"],
            &["claude-test-e", "claude-test-f"],
            &[],
            "Test E",
        ),
        // claude-test-a is on both pages: the first entry is kept.
        (
            &["models_page1.json", "models_page2.json"],
            &[
                "claude-test-a",
                "claude-test-b",
                "claude-test-c",
                "claude-test-d",
            ],
            &[codes::CATALOG_DUPLICATE],
            "Test A",
        ),
    ];
    for (files, ids, warnings, first_label) in cases {
        let (models, codes) = offered(&listing(files).await);
        let got: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(got, ids, "{files:?}");
        assert_eq!(codes, warnings, "{files:?}");
        assert_eq!(
            models[0].label, first_label,
            "{files:?}: the first entry wins"
        );
    }
}

#[tokio::test]
async fn a_model_takes_its_label_and_size_from_the_api() {
    let pages = listing(&["models_page1.json", "models_page2.json"]).await;
    let models: Vec<ProviderModel> = pages.iter().flat_map(models_from_page).collect();
    // (id, label, hidden, takes images, context window)
    let cases = [
        ("claude-test-a", "Test A", false, true, Some(200_000)),
        // No capabilities: image input is unknown, so it is not offered.
        ("claude-test-b", "Test B", false, false, None),
        // The capabilities say no image input.
        ("claude-test-c", "Test C", false, false, Some(200_000)),
        // A retired model is hidden from pickers.
        ("claude-test-d", "Test D", true, true, Some(1_000_000)),
    ];
    for (id, label, hidden, images, context_window) in cases {
        let model = models.iter().find(|model| model.id == id).unwrap();
        assert_eq!(model.label, label, "{id}");
        assert_eq!(model.hidden, hidden, "{id}");
        assert_eq!(model.context_window, context_window, "{id}");
        assert_eq!(model.images, images, "{id}");
        assert!(!model.is_default, "{id}: the API names no default");
    }
}

#[tokio::test]
async fn a_model_offers_only_the_effort_levels_it_reports() {
    let mut pages = listing(&["models_page1.json", "models_page2.json"]).await;
    pages.extend(listing(&["models_page_one.json"]).await);
    let models: Vec<ProviderModel> = pages.iter().flat_map(models_from_page).collect();
    // (id, the effort choices in order; None = no effort option)
    let cases: [(&str, Option<&[&str]>); 6] = [
        ("claude-test-a", Some(&["low", "medium", "high"])),
        // No capabilities at all.
        ("claude-test-b", None),
        // Levels marked, but effort itself unsupported.
        ("claude-test-c", None),
        ("claude-test-d", Some(&["high", "xhigh", "max"])),
        // Lowest first, whatever order the API object has.
        (
            "claude-test-e",
            Some(&["low", "medium", "high", "xhigh", "max"]),
        ),
        // Effort supported, but no level marked.
        ("claude-test-f", None),
    ];
    for (id, efforts) in cases {
        let model = models.iter().find(|model| model.id == id).unwrap();
        let effort = model.options.iter().find(|option| option.id == "effort");
        let got = effort.map(|option| {
            assert_eq!(option.kind, OptionKind::Choice, "{id}");
            assert_eq!(option.default, None, "{id}: the API names no default");
            option
                .choices
                .iter()
                .map(|choice| choice.value.as_str())
                .collect::<Vec<_>>()
        });
        assert_eq!(got.as_deref(), efforts, "{id}");
        assert_eq!(model.options.len(), usize::from(efforts.is_some()), "{id}");
    }
}
