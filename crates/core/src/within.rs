//! Work on a thread of its own with a time limit, for a mount that may not answer (a stuck network share, a pulled
//! stick). A thread that is out of time is left behind, never joined. Moved out of `trash.rs` (WBS 9.4) with no
//! change in what it does.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::sync::mpsc;
use std::time::Duration;

/// Runs `look` and then `then` on a thread of its own. `None` if either takes longer than its limit; the thread is
/// then left to itself.
pub fn within<A: 'static, B: Send + 'static>(
    name: &str,
    look_limit: Duration,
    rest_limit: Duration,
    look: impl FnOnce() -> A + Send + 'static,
    then: impl FnOnce(A) -> B + Send + 'static,
) -> Option<B> {
    let (looked, look_done) = mpsc::channel();
    let (finished, result) = mpsc::channel();
    // The handle is dropped: the thread is never joined, so a stuck one holds nothing up, not even the app's exit.
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            let found = look();
            // Nobody listens any more once a limit has passed.
            let _ = looked.send(());
            let _ = finished.send(then(found));
        })
        .ok()?;
    look_done.recv_timeout(look_limit).ok()?;
    result.recv_timeout(rest_limit).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_that_does_not_answer_is_given_up_on() {
        let second = Duration::from_secs(1);
        assert_eq!(within("test", second, second, || 2, |a| a * 3), Some(6));
        // The sender stays here, so the look never answers.
        let (never, waiting) = mpsc::channel::<()>();
        let short = Duration::from_millis(50);
        let stuck = within("test", short, second, move || waiting.recv().is_ok(), |a| a);
        assert_eq!(stuck, None);
        drop(never);
        let (never, waiting) = mpsc::channel::<()>();
        let stuck = within(
            "test",
            second,
            short,
            || (),
            move |()| waiting.recv().is_ok(),
        );
        assert_eq!(stuck, None);
        drop(never);
    }
}
