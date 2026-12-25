//! spike-bench (stub: the red step of Task 7).

mod stats;

fn main() -> std::process::ExitCode {
    let _ = stats::median(vec![1]);
    eprintln!("spike-bench: not implemented");
    std::process::ExitCode::FAILURE
}
