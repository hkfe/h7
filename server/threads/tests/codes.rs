#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 9 Task 1: every thread code is in the registry the server installs
//! (`BUILTIN` plus the schema's `SPECS`) with the next step
//! `h7_threads::codes::next_step` shows.

use h7_errors::{BUILTIN, Registry};
use h7_services_api::error_specs::SPECS;
use h7_threads::codes;

#[test]
fn every_thread_code_is_registered_with_its_next_step() {
    let reg = Registry::from_parts(&[BUILTIN, SPECS]).unwrap();
    for code in codes::ALL {
        let spec = reg
            .by_text(code)
            .unwrap_or_else(|| panic!("{code} is not registered"));
        assert_eq!(spec.next, codes::next_step(code), "{code}");
        assert!(!spec.title.is_empty() && !spec.doc.is_empty(), "{code}");
        assert_eq!(codes::coded(code), code, "{code} is a valid Code");
    }
}

#[test]
fn only_thread_exists_comes_from_the_schema() {
    let builtin = Registry::builtin();
    for code in codes::ALL {
        let in_builtin = builtin.by_text(code).is_some();
        assert_eq!(in_builtin, code != codes::THREAD_EXISTS, "{code}");
    }
}

#[test]
fn thread_errors_become_h7_errors_with_code_and_next_step() {
    let addr: h7_kernel::Address = "h7://t/n/thread/1".parse().unwrap();
    let e = h7_threads::ThreadError::Wider {
        addr,
        why: "token budget",
    };
    assert_eq!(h7_errors::Coded::code(&e), codes::GRANT_WIDER);
    let h: h7_errors::H7Error = e.into();
    assert_eq!(h.code(), codes::GRANT_WIDER);
    assert_eq!(h.next_step(), Some(codes::next_step(codes::GRANT_WIDER)));
}
