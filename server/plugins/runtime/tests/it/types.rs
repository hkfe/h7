#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_plugins_runtime::bridge::ADDRESSED;
use h7_plugins_runtime::types::{
    CORE_D_LUAU, GLOBAL_D_LUAU, LOG_D_LUAU, NET_D_LUAU, NOTICES_D_LUAU, SECRETS_D_LUAU,
};

#[test]
fn core_declares_stream_and_the_error_next_step() {
    assert!(CORE_D_LUAU.contains("export type Stream<T>"));
    assert!(CORE_D_LUAU.contains("next: string?"));
}

/// H7Error's class names are the registry's (Errors.d.luau's ErrorClass).
#[test]
fn core_error_class_has_every_class() {
    for class in h7_errors::Class::ALL {
        assert!(
            CORE_D_LUAU.contains(&format!("\"{}\"", class.as_str())),
            "{}",
            class.as_str()
        );
    }
}

/// The plugin's Notices keeps the generated calls, and its Raise takes
/// the generated arguments or an H7Error.
#[test]
fn the_plugin_notices_is_the_generated_one_with_an_error_raise() {
    let generated = generated("Notices");
    for line in generated.lines().map(str::trim) {
        if line.starts_with("function ") && !line.starts_with("function Raise(") {
            assert!(
                NOTICES_D_LUAU.lines().any(|l| l.trim() == line),
                "types/Notices.d.luau must declare:\n{line}"
            );
        }
    }
    let raise = (generated.lines().map(str::trim))
        .find(|l| l.starts_with("function Raise("))
        .unwrap();
    assert_eq!(
        raise,
        "function Raise(self, level: string, code: string, message: string, next: string, problem: ProblemsProblem?): Future<string>"
    );
    assert!(NOTICES_D_LUAU.contains(
        "((self: Notices, level: string, code: string, message: string, next: string, problem: ProblemsProblem?) -> Future<string>)"
    ));
    assert!(NOTICES_D_LUAU.contains("((self: Notices, err: H7Error) -> Future<string>)"));
}

#[test]
fn global_has_every_generated_get_service_overload() {
    let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../services/schema");
    let ir = h7_services_gen::build::load_checked(&schema, &schema.join("fields.lock")).unwrap();
    let files = h7_services_gen::emit::dluau::emit(&ir);
    let global = files
        .iter()
        .find(|f| f.path == "luau/Global.d.luau")
        .unwrap();
    let missing: Vec<String> = global
        .contents
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("function GetService(") && !l.contains("\"Plugin\""))
        .map(addressed)
        .filter(|l| !GLOBAL_D_LUAU.contains(l.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "copy these into server/plugins/runtime/types/Global.d.luau:\n{}",
        missing.join("\n")
    );
}

/// The overload as Global.d.luau writes it: a service reached at one
/// actor's address (`bridge::ADDRESSED`) gives `<Name>At`, whose `At`
/// returns the generated table.
fn addressed(line: &str) -> String {
    for (name, _) in ADDRESSED {
        let generated = format!("function GetService(self, name: \"{name}\"): {name}");
        if line == generated {
            return format!("{generated}At");
        }
    }
    line.to_string()
}

#[test]
fn an_addressed_service_has_its_at_type() {
    for (name, _) in ADDRESSED {
        assert!(
            GLOBAL_D_LUAU.contains(&format!("declare extern type {name}At with")),
            "{name}"
        );
        assert!(
            GLOBAL_D_LUAU.contains(&format!("function At(self, address: string): {name}")),
            "{name}"
        );
    }
}

/// The author reference says how to get each service, so it keeps its
/// own copy of `bridge::ADDRESSED`; the two must match.
#[test]
fn the_reference_knows_the_addressed_services() {
    let names: Vec<&str> = ADDRESSED.iter().map(|(n, _)| *n).collect();
    assert_eq!(h7_services_gen::emit::docs::ADDRESSED, names.as_slice());
}

/// Each runtime types file the author reference names declares the
/// service's table.
#[test]
fn the_reference_names_runtime_types_that_declare_the_service() {
    let types = Path::new(env!("CARGO_MANIFEST_DIR")).join("types");
    for (name, file) in h7_services_gen::emit::docs::RUNTIME_TYPES {
        let text = std::fs::read_to_string(types.join(format!("{file}.d.luau"))).unwrap();
        assert!(
            text.contains(&format!("declare extern type {name} with")),
            "{file}.d.luau does not declare {name}"
        );
    }
}

fn generated(name: &str) -> String {
    let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../services/schema");
    let ir = h7_services_gen::build::load_checked(&schema, &schema.join("fields.lock")).unwrap();
    h7_services_gen::emit::dluau::emit(&ir)
        .into_iter()
        .find(|f| f.path == format!("luau/{name}.d.luau"))
        .unwrap()
        .contents
}

#[test]
fn the_plugin_net_request_is_the_generated_one_without_secret_headers() {
    let generated = generated("Net");
    let line = generated
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("function Request("))
        .unwrap();
    assert!(
        line.contains(", secret_headers: { NetSecretHeader })"),
        "{line}"
    );
    let plugin = line
        .replace(", secret_headers: { NetSecretHeader })", ")")
        .replace("headers: { NetHeader }", "headers: { NetHeaderIn }");
    assert!(
        NET_D_LUAU.lines().any(|l| l.trim() == plugin),
        "types/Net.d.luau must declare:\n{plugin}"
    );
    assert!(NET_D_LUAU.contains("Value: string | Secret,"));
    // 0.5's forms beside it.
    for line in [
        "function Request(self, req: NetRequestTable): Future<NetResponse>",
        "function Get(self, url: string, headers: { read [string]: string | Secret }?): Future<NetResponse>",
    ] {
        assert!(NET_D_LUAU.lines().any(|l| l.trim() == line), "{line}");
    }
    // The generated reply type it names is still there.
    assert!(generated.contains("export type NetRequestReply = {"));
}

#[test]
fn the_plugin_secrets_declares_get_redact_and_names_in_and_core_declares_secret() {
    assert!(SECRETS_D_LUAU.contains("function Get(self, key: string): Secret?"));
    // The redaction the runtime puts on every plugin's Secrets (scrub.rs).
    assert!(
        SECRETS_D_LUAU
            .contains("function Redact(self, text: string, extraNames: { string }?): string")
    );
    assert!(SECRETS_D_LUAU.contains("function NamesIn(self, text: string): { string }"));
    assert!(CORE_D_LUAU.contains("declare extern type Secret with"));
    assert!(CORE_D_LUAU.contains("function Format(self, pattern: string): Secret"));
    // The plugin's h7:GetService gives these tables.
    for name in ["Net", "Secrets"] {
        assert!(
            GLOBAL_D_LUAU.contains(&format!(
                "function GetService(self, name: \"{name}\"): {name}"
            )),
            "{name}"
        );
    }
}

#[test]
fn the_plugin_log_declares_info_warn_and_error() {
    assert!(GLOBAL_D_LUAU.contains("function GetService(self, name: \"Log\"): Log"));
    for method in ["Info", "Warn", "Error"] {
        let line =
            format!("function {method}(self, message: string | H7Error, fields: JsonObject?): ()");
        assert!(LOG_D_LUAU.lines().any(|l| l.trim() == line), "{line}");
    }
}
