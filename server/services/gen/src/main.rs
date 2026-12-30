//! `h7-services-gen`: generate every output from the schema, or `--check`
//! that committed outputs are current. `--errors-page <file>` writes, or
//! checks, only the errors page. The format is in
//! `server/services/schema/README.md`.

use std::process::ExitCode;

use h7_services_gen::generate::{self, Outcome};

fn main() -> ExitCode {
    let opts = match generate::parse_args(std::env::args().skip(1)) {
        Ok(o) => o,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    match generate::run(&opts) {
        Ok(Outcome::Written(n)) => {
            match &opts.errors_page {
                Some(page) => println!("wrote {}", page.display()),
                None => println!("wrote {n} files under {}", opts.out.display()),
            }
            ExitCode::SUCCESS
        }
        Ok(Outcome::Current(n)) => {
            match &opts.errors_page {
                Some(page) => println!("{} is current", page.display()),
                None => println!("{n} generated files are current"),
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{}", generate::render_error(&e));
            ExitCode::FAILURE
        }
    }
}
