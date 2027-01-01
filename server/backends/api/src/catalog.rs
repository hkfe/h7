//! The models the Claude API offers, as the backend's catalog report
//! (client parity design, section 2). The list comes from the Models API
//! (`GET /v1/models`) through the SDK, never from a list kept here.
//! Plan 6B fetches the pages (the SDK follows `has_more` and `last_id`
//! with `Page::next_page`) and emits what [`models_offered`] returns.

use anthropic::pagination::Page;
use anthropic::types::messages::EffortLevel;
use anthropic::types::models::{ModelCapabilities, ModelInfo, ModelInfoLifecycle};
use h7_backend_contract::catalog::tidy;
use h7_backend_contract::{EventBody, ModelOption, OptionChoice, OptionKind, ProviderModel};
use serde_json::Value;

use crate::Effort;

/// The models on one page of the Models API list, in the API's order
/// (newest first). Not tidied: [`models_offered`] tidies the joined list.
pub fn models_from_page(page: &Page<ModelInfo>) -> Vec<ProviderModel> {
    page.data.iter().map(model).collect()
}

/// The whole model list from every page of one listing, in page order,
/// as one `ModelsOffered`, plus a coded warning for each entry `tidy`
/// dropped or fixed (a model listed twice keeps its first entry). Emit
/// the warnings, then the event; the event is the WHOLE list.
/// Call it only with a complete listing: when a page fails to load,
/// emit nothing, so that the previous whole list stays.
pub fn models_offered<'a>(
    pages: impl IntoIterator<Item = &'a Page<ModelInfo>>,
) -> (EventBody, Vec<EventBody>) {
    let models = pages.into_iter().flat_map(models_from_page).collect();
    let (models, warnings) = tidy(models);
    (EventBody::ModelsOffered { models }, warnings)
}

fn model(info: &ModelInfo) -> ProviderModel {
    ProviderModel {
        id: info.id.clone(),
        label: info.display_name.clone(),
        help: String::new(),
        // A retired model fails every request; it stays selectable by id.
        hidden: info.lifecycle == ModelInfoLifecycle::Retired,
        // Unknown counts as no: the API reports image input per model.
        images: info
            .capabilities
            .as_ref()
            .is_some_and(|capabilities| capabilities.image_input.supported),
        // The API names no default model.
        is_default: false,
        context_window: info
            .max_input_tokens
            .and_then(|tokens| u64::try_from(tokens).ok()),
        options: info
            .capabilities
            .as_ref()
            .and_then(effort_option)
            .into_iter()
            .collect(),
    }
}

/// The effort option of a model, from the levels its capabilities mark
/// as supported. None when the model reports no effort support, or no
/// supported level this SDK can send. The API names no default level.
fn effort_option(capabilities: &ModelCapabilities) -> Option<ModelOption> {
    if !capabilities.effort.supported {
        return None;
    }
    // Each level is a field of the SDK's capability object; read them
    // from its JSON form so that no level name is written here.
    let Ok(Value::Object(levels)) = serde_json::to_value(&capabilities.effort) else {
        return None;
    };
    let mut supported: Vec<(usize, String)> = levels
        .iter()
        .filter(|(_, support)| support.get("supported") == Some(&Value::Bool(true)))
        .filter_map(|(name, _)| {
            let effort = Effort::parse(name)?;
            Some((sdk_order(effort.level()), name.clone()))
        })
        .collect();
    if supported.is_empty() {
        return None;
    }
    supported.sort();
    Some(ModelOption {
        id: "effort".to_owned(),
        label: "Effort".to_owned(),
        help: "How hard the model thinks before it answers.".to_owned(),
        kind: OptionKind::Choice,
        choices: supported
            .into_iter()
            .map(|(_, value)| OptionChoice {
                label: value.clone(),
                value,
                help: String::new(),
                risk: None,
            })
            .collect(),
        default: None,
    })
}

/// Where the SDK lists `level` among the values it knows (lowest first).
fn sdk_order(level: EffortLevel) -> usize {
    EffortLevel::values()
        .iter()
        .position(|known| *known == level.as_str())
        .unwrap_or(usize::MAX)
}
