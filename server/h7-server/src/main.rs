//! `h7-server`: see the crate docs (`h7_server`).

use std::process::ExitCode;

use h7_errors::{H7Error, codes};
use h7_server::error::ServerError;

fn main() -> ExitCode {
    let cmd = match h7_server::args::parse(std::env::args().skip(1)) {
        Ok(cmd) => cmd,
        Err(e) => return fail(e),
    };
    match h7_server::run(cmd) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

fn fail(e: ServerError) -> ExitCode {
    // An error that is already an `H7Error` is reported as it is, not wrapped
    // a second time (that would repeat its code and flatten its causes).
    let e = match e {
        ServerError::Coded(h) => h,
        other => H7Error::from(other),
    };
    h7_trace::report(&e);
    // A red cross and "Error" first on a terminal; plain text otherwise.
    eprintln!("{}", h7_server::term::Term::stderr().error(&e.render()));
    // `explain` of a code nobody knows exits 2, as an input error does
    // (error codes spec 12); every other failure still exits 1.
    if e.code() == codes::PROBLEMS_UNKNOWN_CODE {
        return ExitCode::from(2);
    }
    ExitCode::FAILURE
}
