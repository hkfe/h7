//! `install_hook` sets a process-global hook, so it gets its own test
//! binary.

use h7_errors::{Code, H7Error, install_hook};

#[test]
fn the_hook_installs_once_and_reports_print_the_h7_form() {
    assert!(install_hook().is_ok());
    assert!(install_hook().is_err());
    let e = H7Error::new(Code::new("h7/internal"), "boom").with_next("retry");
    let report = miette::Report::new(e);
    assert_eq!(format!("{report:?}"), "boom: h7/internal\n  next:   retry");
}
