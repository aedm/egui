//! A single test source that runs on **both** native (`cargo test`) and web (wasm-bindgen-test).
//!
//! Native:
//! ```sh
//! cargo test -p egui_kittest --test shared_example
//! ```
//! Web (headless):
//! ```sh
//! CHROMEDRIVER="$(which chromedriver)" \
//! CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
//! cargo test -p egui_kittest --target wasm32-unknown-unknown --test shared_example
//! ```
//!
//! The test bodies below are target-agnostic: same `Harness`, same queries, same async run API.

use egui_kittest::{kittest::Queryable as _, Harness};

#[cfg(target_arch = "wasm32")]
wasm_bindgen_test::wasm_bindgen_test_configure!(run_in_browser);

#[egui_kittest::test]
async fn checkbox_toggles() {
    let mut harness = Harness::builder().build_ui_state(
        |ui, checked| {
            ui.checkbox(checked, "Check me!");
        },
        false,
    );

    harness.get_by_label("Check me!").click();
    harness.run_async().await;

    assert!(*harness.state(), "checkbox should be checked after clicking");
}

#[egui_kittest::test]
async fn button_counts_clicks() {
    let mut harness = Harness::builder().build_ui_state(
        |ui, count: &mut u32| {
            if ui.button("Increment").clicked() {
                *count += 1;
            }
        },
        0u32,
    );

    for _ in 0..3 {
        harness.get_by_label("Increment").click();
        harness.run_async().await;
    }

    assert_eq!(*harness.state(), 3);
}
