#![allow(clippy::unwrap_used)]

//! API levels (plugin API v3 spec 16.5): a `proposed` call works only for
//! a dev plugin, an `internal` one only for the plugins its schema lists,
//! and a call newer than the plugin API of `[h7] min` is refused by check.

use h7_plugins_host::host::{
    API_RELEASES, PLUGIN_API, api_of, h7_of, level_refusal, release, since_refusal,
};
use h7_services_api::registry::METHODS;
use h7_services_api::rt::{Level, MethodInfo};
use semver::Version;

/// A real call at `level`, for the plugins `internal_for`.
fn at(level: Level, internal_for: &'static [&'static str]) -> MethodInfo {
    MethodInfo {
        level,
        internal_for,
        ..*METHODS[0]
    }
}

fn name(info: &MethodInfo) -> String {
    format!("{}.{}", info.service, info.method)
}

fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

#[test]
fn a_stable_call_works_from_every_origin() {
    let info = at(Level::Stable, &[]);
    for dev in [true, false] {
        assert_eq!(level_refusal(&info, "hello", dev), None);
    }
}

#[test]
fn a_proposed_call_works_only_from_a_dev_folder() {
    let info = at(Level::Proposed, &[]);
    assert_eq!(level_refusal(&info, "hello", true), None);
    assert_eq!(
        level_refusal(&info, "hello", false),
        Some(format!(
            "{} is proposed: only a plugin run from a dev folder may call it",
            name(&info)
        ))
    );
}

#[test]
fn an_internal_call_works_only_for_the_plugins_it_lists_from_any_origin() {
    let info = at(Level::Internal, &["chats", "git"]);
    for dev in [true, false] {
        assert_eq!(level_refusal(&info, "chats", dev), None);
        assert_eq!(level_refusal(&info, "git", dev), None);
        assert_eq!(
            level_refusal(&info, "hello", dev),
            Some(format!(
                "{} is internal: only chats, git may call it",
                name(&info)
            ))
        );
    }
}

#[test]
fn every_schema_call_is_stable_for_a_registry_plugin_or_says_why() {
    // The schema's own levels go through the same rule.
    for info in METHODS {
        let refused = level_refusal(info, "hello", false);
        assert_eq!(
            refused.is_some(),
            info.level != Level::Stable,
            "{}",
            name(info)
        );
    }
}

#[test]
fn the_last_release_serves_this_hosts_plugin_api() {
    assert_eq!(API_RELEASES.last().map(|(_, api)| api), Some(&PLUGIN_API));
    let mut releases = API_RELEASES.windows(2);
    assert!(releases.all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1));
}

#[test]
fn an_h7_release_serves_the_api_of_the_last_release_not_newer() {
    assert_eq!(api_of(&v("0.6.0")), v("3.0.0"));
    assert_eq!(api_of(&v("0.6.0-dev")), v("3.0.0"));
    assert_eq!(api_of(&v("0.6.7")), v("3.0.0"));
    assert_eq!(api_of(&v("0.5.0")), v("3.0.0"));
    assert_eq!(h7_of(&v("3.0.0")), Some(v("0.6.0")));
    assert_eq!(h7_of(&v("99.0.0")), None);
}

#[test]
fn a_release_is_major_minor_and_an_optional_patch() {
    assert_eq!(release("3.2"), Some(v("3.2.0")));
    assert_eq!(release("3.2.1"), Some(v("3.2.1")));
    for bad in ["3", "3.x", "", "3.2.1.0", "v3.2"] {
        assert_eq!(release(bad), None, "{bad}");
    }
}

#[test]
fn a_call_no_newer_than_the_api_of_h7_min_passes() {
    for since in ["2.0", "3.0", "3.0.0"] {
        assert_eq!(since_refusal("Git:Status", since, Some(&v("0.6.0"))), None);
        assert_eq!(since_refusal("Git:Status", since, None), None);
    }
    // Not a release: the generator refuses it, so check lets it be.
    assert_eq!(since_refusal("Git:Status", "soon", None), None);
}

#[test]
fn a_call_newer_than_the_api_of_h7_min_is_refused() {
    assert_eq!(
        since_refusal("Git:Status", "3.2", Some(&v("0.6.0"))),
        Some(
            "Git:Status is new in plugin API 3.2, but [h7] min = \"0.6.0\" also loads on an H7 \
             with plugin API 3.0: set [h7] min to the first H7 with plugin API 3.2"
                .to_string()
        )
    );
    assert_eq!(
        since_refusal("Git:Status", "3.1", None),
        Some(
            "Git:Status is new in plugin API 3.1, but a plugin without [h7] min also loads on an \
             H7 with plugin API 3.0: set [h7] min to the first H7 with plugin API 3.1"
                .to_string()
        )
    );
}

#[test]
fn only_telemetry_may_read_the_plugin_reports() {
    // plugin API v3 17.6: the daily report is internal to telemetry.
    let info = METHODS
        .iter()
        .find(|m| m.service == "plugins" && m.method == "reports")
        .unwrap();
    assert_eq!(info.level, Level::Internal);
    for dev in [true, false] {
        assert_eq!(level_refusal(info, "telemetry", dev), None);
        assert_eq!(
            level_refusal(info, "git", dev),
            Some("plugins.reports is internal: only telemetry may call it".to_string())
        );
    }
}
