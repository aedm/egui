//! Cross-platform async sleep used by the async run loop of the [`crate::Harness`].
//!
//! On native, [`crate::Harness::try_run`] and friends block the current thread with
//! [`std::thread::sleep`]. That can't work in a browser, where blocking the main thread would
//! freeze the event loop and never let timers, image loads or `requestAnimationFrame` fire.
//! The `*_async` variants of the run methods `.await` [`sleep`] instead.

/// Sleep for `dt` seconds, yielding to the executor.
///
/// On native this blocks the current thread (the async run methods are expected to be polled to
/// completion by a simple blocking executor there). On wasm32 it awaits a `setTimeout`-backed
/// timer, yielding control back to the browser event loop.
#[cfg(not(target_arch = "wasm32"))]
#[expect(clippy::unused_async, reason = "wasm sibling is genuinely async; keep one signature")]
pub(crate) async fn sleep(dt: f32) {
    std::thread::sleep(std::time::Duration::from_secs_f32(dt));
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn sleep(dt: f32) {
    let millis = (dt * 1000.0).round().max(0.0) as u32;
    gloo_timers::future::TimeoutFuture::new(millis).await;
}
