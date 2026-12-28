//! `h7-server`: see the crate docs (`h7_server_06`).

use std::process::ExitCode;

use h7_errors::H7Error;
use h7_server_06::error::ServerError;

fn main() -> ExitCode {
    let cmd = match h7_server_06::args::parse(std::env::args().skip(1)) {
        Ok(cmd) => cmd,
        Err(e) => return fail(e),
    };
    match h7_server_06::run(cmd) {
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
    eprintln!("{}", h7_server_06::term::Term::stderr().error(&e.render()));
    ExitCode::FAILURE
}
