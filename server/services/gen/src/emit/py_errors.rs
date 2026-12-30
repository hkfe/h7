//! `codes.py` (error codes spec 7.3, 16): every live code, the renamed and
//! retired names, and the exit status of each class, for `h7 update` and
//! `h7 plugin`. The two packages ship apart, so each gets the same file.

use std::fmt::Write as _;

use h7_errors_model::Class;

use crate::emit::HEADER_LINE;
use crate::emit::json_errors::{PYTHON, Row, codes, renamed, retired, table};
use crate::errlock::release;
use crate::ir::Ir;

/// Where the copies go, from the repository root.
pub const PATHS: &[&str] = &["packaging/h7up/codes.py", "packaging/h7pkg/codes.py"];

/// What a run the person stops exits with, and a run that ends in
/// `h7/cancelled` (spec 16).
pub const INTERRUPTED: u8 = 130;

/// The exit status of a run that ends in a code of `class` (spec 6.2): 1
/// for a bug in H7, 0 only for `info`.
pub const fn exit_status(class: Class) -> u8 {
    match class {
        Class::H7 => 1,
        Class::Input => 2,
        Class::Config => 3,
        Class::Grant => 4,
        Class::Setup => 5,
        Class::Network => 6,
        Class::Backend => 7,
        Class::Plugin => 8,
        Class::State => 9,
        Class::Limit => 10,
        Class::Transient => 11,
        Class::Info => 0,
    }
}

const EXIT_STATUS: &str = r#"

def exit_status(code: str) -> int:
    """The status a run that ends in ``code`` exits with: its class's (spec
    16), 130 for ``h7/cancelled``, and 1 for a code this table does not know.
    An old name counts as the code that took it over."""
    if code in RENAMED:
        code = RENAMED[code]["new"]
    if code == "h7/cancelled":
        return INTERRUPTED
    spec = CODES.get(code)
    if spec is None:
        return 1
    return EXIT[spec["class"]]
"#;

/// A dict of rows at the top level, named `name`.
fn dict(o: &mut String, name: &str, rows: &[Row<'_>]) {
    if rows.is_empty() {
        let _ = writeln!(o, "{name} = {{}}");
        return;
    }
    let _ = writeln!(o, "{name} = {{");
    table(o, rows, 4, 4, &PYTHON);
    o.push_str("}\n");
}

pub fn emit(ir: &Ir) -> String {
    let release = release();
    let mut o = format!(
        "# {HEADER_LINE}\n\"\"\"Every H7 error code (error codes spec 7.3), and the exit status of each\nclass (spec 16). h7up and h7pkg each ship a copy of this file.\"\"\"\n\n"
    );
    o.push_str("# Every live code, service codes included, sorted by code.\n");
    dict(&mut o, "CODES", &codes(ir, &release));
    o.push_str("\n# Every name another code took over, by the old name.\n");
    dict(&mut o, "RENAMED", &renamed(ir));
    o.push_str("\n# Every code that is gone. A name in it is never used again.\n");
    dict(&mut o, "RETIRED", &retired(ir));
    o.push_str("\n# The exit status of each class.\nEXIT = {\n");
    for class in Class::ALL {
        let _ = writeln!(o, "    \"{}\": {},", class.as_str(), exit_status(*class));
    }
    o.push_str("}\n");
    let _ = writeln!(
        o,
        "\n# A run the person stops with Ctrl+C, or that ends in h7/cancelled.\nINTERRUPTED = {INTERRUPTED}"
    );
    o.push_str(EXIT_STATUS);
    o
}
