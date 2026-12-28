#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Plan 1B Task 2: the kernel's notice codes are in the registry, with the
//! next steps `h7_kernel::notice::next_step` shows.

use h7_errors::Registry;

const KERNEL: [(&str, &str); 4] = [
    (
        "h7/actor_restarted",
        "nothing to do: it rebuilt its state from its log and kept its queue",
    ),
    (
        "h7/actor_failed",
        "it starts again on the next message; h7 log shows the cause",
    ),
    (
        "h7/actor_undelivered",
        "the senders saw their replies drop; send them again",
    ),
    (
        "h7/actor_cold",
        "messages to it answer busy until the hold ends; h7 log shows the cause",
    ),
];

#[test]
fn every_kernel_code_is_registered_with_its_next_step() {
    let reg = Registry::builtin();
    for (code, next) in KERNEL {
        let spec = reg
            .by_text(code)
            .unwrap_or_else(|| panic!("{code} is not in BUILTIN"));
        assert_eq!(spec.next, next, "{code}");
        assert!(!spec.title.is_empty() && !spec.doc.is_empty(), "{code}");
    }
}
