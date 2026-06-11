//! Helpers for writing a single test that runs on both native and web (wasm).
//!
//! egui's `Harness` steps synchronously on every target, so the *body* of a test — building the
//! harness, querying widgets, clicking, asserting — is already identical everywhere. Only the
//! plumbing differs: native uses `#[test]` and can block the thread, while web uses
//! `#[wasm_bindgen_test]` and must never block the event loop (so it `.await`s instead).
//!
//! The [`macro@crate::test`] attribute hides that plumbing: you write one `async fn` using the
//! async run API ([`crate::Harness::run_async`] etc.), and it expands to a native `#[test]`
//! (driven by [`block_on`]) and a web `#[wasm_bindgen_test]`.

/// Minimal blocking executor used to run an `async` test body on native targets.
///
/// The async harness API only ever awaits futures that are already complete on native (the native
/// [`crate::Harness`] sleep is a blocking `std::thread::sleep`), but this is a fully correct
/// `block_on` regardless: it parks the thread on `Poll::Pending` and is woken via a real `Waker`.
#[cfg(not(target_arch = "wasm32"))]
pub fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};

    struct ThreadWaker(std::thread::Thread);
    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }

    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut fut = std::pin::pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::park(),
        }
    }
}
