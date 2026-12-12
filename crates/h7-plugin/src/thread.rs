//! Plugin threads: the only threads plugin Luau ever runs on.

use std::future::Future;

/// Recursion between Rust and Luau (a `pcall` chain, a metamethod, a sort
/// comparator) uses native stack: 1 and 2 MiB threads were killed by it, 8 MiB
/// is safe with room to spare.
pub const PLUGIN_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Runs `main()` to completion on a new thread named `h7-plugin-<name>` with an 8 MiB stack, inside a
/// current-thread tokio runtime (time enabled) and a `LocalSet`. Everything `!Send` is created inside `main`.
pub fn spawn_plugin_thread<F, Fut>(
    name: &str,
    main: F,
) -> std::io::Result<std::thread::JoinHandle<()>>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + 'static,
{
    // Built here, not on the new thread, so that a failure is the caller's
    // `Err` instead of a thread that silently never ran `main`.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    std::thread::Builder::new()
        .name(format!("h7-plugin-{name}"))
        .stack_size(PLUGIN_STACK_BYTES)
        .spawn(move || {
            let local = tokio::task::LocalSet::new();
            // `main` itself is called inside the runtime, so it may spawn.
            local.block_on(&runtime, async move { main().await });
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn runs_on_a_named_thread_with_a_local_runtime() {
        let (tx, rx) = mpsc::channel();
        let handle = spawn_plugin_thread("x", move || async move {
            let name = std::thread::current().name().map(str::to_owned);
            // `!Send` state crossing an await: only a LocalSet can run this.
            let local = std::rc::Rc::new(41);
            let task = tokio::task::spawn_local(async move {
                tokio::time::sleep(Duration::from_millis(5)).await;
                *local + 1
            });
            let answer = task.await.expect("the local task finishes");
            tx.send((name, answer)).expect("the test is still waiting");
        })
        .expect("spawn the plugin thread");

        let (name, answer) = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the closure ran and reported");
        assert_eq!(name.as_deref(), Some("h7-plugin-x"));
        assert_eq!(answer, 42);

        // The JoinHandle finishes.
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_tx.send(handle.join().is_ok());
        });
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok(true));
    }
}
