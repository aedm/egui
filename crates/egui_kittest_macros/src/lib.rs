//! Proc-macros for [`egui_kittest`](https://docs.rs/egui_kittest).
//!
//! The [`macro@test`] attribute lets you write a single test that runs on both native and web.

use proc_macro::TokenStream;
use quote::quote;
use syn::{ItemFn, parse_macro_input};

/// Define a test that runs on both native (`cargo test`) and web (`wasm-bindgen-test`).
///
/// Write one `async fn` using the async run API ([`egui_kittest::Harness::run_async`] etc.). On
/// native it expands to a `#[test]` driven by a tiny blocking executor; on wasm it expands to a
/// `#[wasm_bindgen_test]`. The body — building the harness, querying, clicking, asserting — is
/// identical on every target.
///
/// Requirements:
/// - The test crate must depend on `egui_kittest`.
/// - For the web target, it must depend on `wasm-bindgen-test` and configure it once, e.g.
///   `#[cfg(target_arch = "wasm32")] wasm_bindgen_test::wasm_bindgen_test_configure!(run_in_browser);`
///
/// # Example
/// ```ignore
/// use egui_kittest::{Harness, kittest::Queryable as _};
///
/// #[egui_kittest::test]
/// async fn checkbox_toggles() {
///     let mut harness = Harness::builder().build_ui_state(
///         |ui, checked| { ui.checkbox(checked, "Check me!"); },
///         false,
///     );
///     harness.get_by_label("Check me!").click();
///     harness.run_async().await;
///     assert!(*harness.state());
/// }
/// ```
#[proc_macro_attribute]
pub fn test(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let func = parse_macro_input!(item as ItemFn);

    let sig = &func.sig;
    if sig.asyncness.is_none() {
        return syn::Error::new_spanned(
            sig.fn_token,
            "#[egui_kittest::test] requires an `async fn` (use the async run API, e.g. `harness.run_async().await`)",
        )
        .to_compile_error()
        .into();
    }
    if !sig.inputs.is_empty() {
        return syn::Error::new_spanned(
            &sig.inputs,
            "#[egui_kittest::test] functions take no arguments",
        )
        .to_compile_error()
        .into();
    }

    let attrs = &func.attrs;
    let vis = &func.vis;
    let name = &sig.ident;
    let output = &sig.output;
    let block = &func.block;

    quote! {
        // Native: a normal `#[test]`, driving the async body to completion on the current thread.
        #[cfg(not(target_arch = "wasm32"))]
        #(#attrs)*
        #[test]
        #vis fn #name() #output {
            ::egui_kittest::block_on(async move #block)
        }

        // Web: a `#[wasm_bindgen_test]`, which is async-native.
        #[cfg(target_arch = "wasm32")]
        #(#attrs)*
        #[::wasm_bindgen_test::wasm_bindgen_test]
        #vis async fn #name() #output #block
    }
    .into()
}
