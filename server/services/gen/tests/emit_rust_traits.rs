#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use h7_services_gen::emit::rust_traits;
use h7_services_gen::fmt::format_rust;
use h7_services_gen::{ir, load};

#[test]
fn traits_match_golden() {
    let src = rust_traits::emit(&common::sample_ir());
    common::golden("golden/rust-parts/traits.rs", &format_rust(&src).unwrap());
}

#[test]
fn one_trait_and_dispatch_per_service_with_calls() {
    let src = rust_traits::emit(&common::sample_ir());
    assert!(src.contains("pub mod sample {\n"));
    assert!(!src.contains("pub mod other"));
    assert!(src.contains("    pub trait SampleService<Ctx: ?Sized + Sync>: Send + Sync {\n"));
    assert!(src.contains("        fn get<'a>(&'a self, ctx: &'a Ctx, req: pb::sample::GetRequest) -> rt::BoxFuture<'a, Result<pb::sample::GetReply, SampleError>>;\n"));
    assert!(src.contains("        fn watch<'a>(&'a self, ctx: &'a Ctx, req: pb::sample::WatchRequest) -> rt::BoxStream<'a, Result<pb::sample::WatchReply, SampleError>>;\n"));
    assert!(src.contains("    pub fn dispatch<'a, Ctx: ?Sized + Sync>(svc: &'a dyn SampleService<Ctx>, ctx: &'a Ctx, method: &str, payload: &[u8]) -> Result<rt::Dispatched<'a>, rt::ServiceError> {\n"));
    assert!(src.contains("                let req = <pb::sample::GetRequest as prost::Message>::decode(payload).map_err(rt::ServiceError::bad_request)?;\n"));
    assert!(src.contains(
        "                Ok(rt::Dispatched::Stream(rt::encode_stream(svc.watch(ctx, req))))\n"
    ));
    assert!(
        src.contains(
            "            _ => Err(rt::ServiceError::unknown_method(\"sample\", method)),\n"
        )
    );
    assert!(src.contains("`Ctx` is what the service host passes with each call"));
    assert!(!src.contains("kernel"));
}

#[test]
fn remotes_get_a_trait_a_dispatch_and_senders() {
    let src = rust_traits::emit(&common::sample_ir());
    assert!(src.contains("    pub trait SampleRemotes<Ctx: ?Sized + Sync>: Send + Sync {\n"));
    assert!(src.contains("        fn measure<'a>(&'a self, ctx: &'a Ctx, args: pb::sample::MeasureRemote) -> rt::BoxFuture<'a, Result<pb::sample::MeasureRemoteReply, rt::ServiceError>>;\n"));
    assert!(src.contains("        fn typing<'a>(&'a self, ctx: &'a Ctx, args: pb::sample::TypingRemote) -> rt::BoxFuture<'a, ()>;\n"));
    assert!(src.contains("        fn ping<'a>("));
    assert!(
        !src.contains("        fn flash<'a>("),
        "flash only goes to clients"
    );
    assert!(src.contains("    pub fn dispatch_remote<'a, Ctx: ?Sized + Sync>(svc: &'a dyn SampleRemotes<Ctx>, ctx: &'a Ctx, remote: &str, payload: &[u8]) -> Result<rt::Dispatched<'a>, rt::ServiceError> {\n"));
    assert!(src.contains("                Ok(rt::Dispatched::OneWay(svc.typing(ctx, args)))\n"));
    assert!(
        src.contains(
            "            _ => Err(rt::ServiceError::unknown_remote(\"sample\", remote)),\n"
        )
    );
    assert!(src.contains(
        "    pub fn send_flash(args: &pb::sample::FlashRemote) -> pb::common::Event {\n"
    ));
    assert!(src.contains("        pb::common::Event { name: Some(pb::common::event::Name::Remote(\"flash\".to_string())), body: prost::Message::encode_to_vec(args) }\n"));
    assert!(
        src.contains("    pub fn send_ping(")
            && !src.contains("send_typing")
            && !src.contains("send_measure")
    );
}

#[test]
fn a_service_with_only_remotes_gets_no_service_trait() {
    let f = load::parse_str(
        "t.toml",
        "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\ndoc = \"t\"\n[remotes.hi]\nkind = \"event\"\ndirection = \"client-to-server\"\nrate = \"1/s\"\n",
    )
    .unwrap();
    let src = rust_traits::emit(&ir::lower(&[f]).unwrap());
    assert!(src.contains("pub mod t {\n"));
    assert!(!src.contains("pub trait TService"));
    assert!(src.contains("pub trait TRemotes<Ctx"));
    format_rust(&src).unwrap();
}

#[test]
fn keyword_call_names_become_raw_identifiers() {
    let f = load::parse_str(
        "t.toml",
        "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\ndoc = \"t\"\n[calls.move]\n",
    )
    .unwrap();
    let src = rust_traits::emit(&ir::lower(&[f]).unwrap());
    assert!(src.contains("fn r#move<'a>("));
    assert!(src.contains("\"move\" => {"));
    assert!(src.contains("svc.r#move(ctx, req)"));
    format_rust(&src).unwrap();
}

#[test]
fn an_empty_doc_leaves_no_stray_doc_line() {
    let mut ir = common::sample_ir();
    let s = ir.services.iter_mut().find(|s| s.key == "sample").unwrap();
    s.doc = String::new();
    s.remotes
        .iter_mut()
        .find(|r| r.name == "flash")
        .unwrap()
        .doc = "  ".into();
    let src = rust_traits::emit(&ir);
    assert!(src.contains("    //! Sample 1.0.0\n"), "no trailing `: `");
    assert!(src.contains("    use super::{pb, rt};\n\n    /// `Ctx` is what"));
    assert!(src.contains("\n\n    /// Frames it as the `KIND_EVENT` payload the gateway sends to clients.\n    pub fn send_flash("));
    format_rust(&src).unwrap();
}

#[test]
fn a_lone_carriage_return_in_a_doc_ends_the_line() {
    let mut ir = common::sample_ir();
    let s = ir.services.iter_mut().find(|s| s.key == "sample").unwrap();
    s.doc = "first\rsecond".into();
    s.calls[0].doc = "one\r\ntwo\rthree".into();
    let src = rust_traits::emit(&ir);
    assert!(!src.contains('\r'));
    assert!(src.contains("    //! Sample 1.0.0: first\n"));
    assert!(src.contains("    /// first\n    /// second\n    ///\n"));
    assert!(src.contains("        /// one\n        /// two\n        /// three\n"));
    format_rust(&src).unwrap();
}

#[test]
fn unreliable_senders_say_they_may_drop() {
    let f = load::parse_str(
        "t.toml",
        "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\ndoc = \"t\"\n[remotes.blink]\nkind = \"unreliable\"\ndirection = \"server-to-client\"\nrate = \"20/s\"\ncoalesce = \"latest\"\n[remotes.shout]\nkind = \"event\"\ndirection = \"server-to-client\"\nrate = \"1/s\"\n",
    )
    .unwrap();
    let src = rust_traits::emit(&ir::lower(&[f]).unwrap());
    let note = "    /// Unreliable: the gateway may drop or coalesce it, per `registry::remote`.\n";
    assert!(src.contains(&format!("{note}    pub fn send_blink(")));
    assert_eq!(src.matches(note).count(), 1, "only the unreliable one");
    format_rust(&src).unwrap();
}

#[test]
fn dispatch_remote_doc_says_the_frame_must_match_the_kind() {
    let src = rust_traits::emit(&common::sample_ir());
    assert!(
        src.contains("the remote's kind there: a `Call` for a function, an `Event` otherwise.\n")
    );
}
