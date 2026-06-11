//! Browser-based tests for the async [`Harness`] run loop.
//!
//! These tests also paint the harness output onto a real `<canvas>` (via wgpu — WebGPU when the
//! browser supports it, WebGL otherwise) so you can *watch* the egui app while the test drives it.
//!
//! Run them in a visible Chrome, automatically (needs `chromedriver` on `PATH`):
//! ```sh
//! KITTEST_WASM_DELAY_MS=1500 cargo xtask test-web
//! ```
//! `KITTEST_WASM_DELAY_MS` pauses each test so the canvases stay on screen long enough to watch;
//! drop it for a quick run. Extra args are forwarded to `cargo test` (e.g. `cargo xtask test-web
//! checkbox` to filter).
//!
//! For a plain headless pass/fail run, use the stock runner instead:
//! ```sh
//! CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
//! cargo test -p egui_kittest --target wasm32-unknown-unknown --test wasm
//! ```
#![cfg(target_arch = "wasm32")]

use std::cell::RefCell;
use std::rc::Rc;

use egui_kittest::{Harness, TestRenderer};
use egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use kittest::Queryable as _;
use wasm_bindgen::JsCast as _;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_browser);

/// Sleep `KITTEST_WASM_DELAY_MS` milliseconds, yielding to the browser event loop.
/// No-op when the env var is unset or 0. Lets a non-headless window stay visible to watch.
async fn watch_pause() {
    let delay_ms: u32 = option_env!("KITTEST_WASM_DELAY_MS")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if delay_ms > 0 {
        gloo_timers::future::TimeoutFuture::new(delay_ms).await;
    }
}

/// Shared wgpu state behind the [`WgpuViewer`]. Lives in an `Rc<RefCell<_>>` so the harness can
/// keep uploading textures through [`TestRenderer::handle_delta`] while the test paints on demand.
struct WgpuState {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    renderer: Renderer,
    canvas: web_sys::HtmlCanvasElement,
}

/// A [`TestRenderer`] that uploads egui's texture deltas to an `egui-wgpu` renderer bound to a
/// visible canvas. We don't implement `render` (that's only required with the `wgpu`/`snapshot`
/// crate features); painting is driven explicitly by [`present`] so we control *when* the human
/// sees each step.
#[derive(Clone)]
struct WgpuViewer {
    state: Rc<RefCell<WgpuState>>,
}

impl WgpuViewer {
    /// Create a canvas of `width`x`height` physical pixels, append it (with a title) to the page,
    /// and set up a wgpu surface + `egui-wgpu` renderer for it.
    async fn new(title: &str, width: u32, height: u32) -> Self {
        let document = web_sys::window()
            .expect("no window")
            .document()
            .expect("no document");
        let body = document.body().expect("no body");

        let heading = document.create_element("h3").unwrap();
        heading.set_text_content(Some(title));
        body.append_child(&heading).unwrap();

        let canvas: web_sys::HtmlCanvasElement = document
            .create_element("canvas")
            .unwrap()
            .dyn_into()
            .unwrap();
        canvas.set_width(width);
        canvas.set_height(height);
        canvas
            .style()
            .set_property("border", "1px solid #888")
            .unwrap();
        body.append_child(&canvas).unwrap();

        // Prefer WebGPU, fall back to WebGL (the detection drops WEBGPU if unsupported).
        let instance = wgpu::util::new_instance_with_webgpu_detection(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        })
        .await;

        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
            .expect("failed to create wgpu surface");

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .expect("no suitable wgpu adapter");

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("egui_kittest viewer"),
                // WebGL has lower default limits than WebGPU; downlevel to be safe.
                required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                    .using_resolution(adapter.limits()),
                ..Default::default()
            })
            .await
            .expect("failed to request device");

        let mut config = surface
            .get_default_config(&adapter, width, height)
            .expect("surface unsupported by adapter");
        // egui wants a gamma-space (Unorm) target.
        let format = config.format.remove_srgb_suffix();
        config.format = format;
        config.view_formats = vec![format];
        surface.configure(&device, &config);

        let renderer = Renderer::new(&device, format, RendererOptions::default());

        Self {
            state: Rc::new(RefCell::new(WgpuState {
                device,
                queue,
                surface,
                renderer,
                canvas,
            })),
        }
    }
}

impl TestRenderer for WgpuViewer {
    fn handle_delta(&mut self, delta: &egui::TexturesDelta) {
        let mut state = self.state.borrow_mut();
        let WgpuState {
            device,
            queue,
            renderer,
            ..
        } = &mut *state;
        for (id, image_delta) in &delta.set {
            renderer.update_texture(device, queue, *id, image_delta);
        }
        for id in &delta.free {
            renderer.free_texture(id);
        }
    }

    // Only required when the crate is built with the `wgpu`/`snapshot` features. This viewer is
    // display-only (it paints to a canvas, it doesn't read pixels back), so snapshotting isn't
    // supported here.
    #[cfg(any(feature = "wgpu", feature = "snapshot"))]
    fn render(
        &mut self,
        _ctx: &egui::Context,
        _output: &egui::FullOutput,
    ) -> Result<image::RgbaImage, String> {
        Err("WgpuViewer is display-only and does not support snapshot rendering".to_owned())
    }
}

/// Paint the harness's latest frame onto the canvas. Textures were already uploaded by
/// [`WgpuViewer::handle_delta`] on every step, so we only tessellate, update buffers and draw.
fn present<State>(viewer: &WgpuViewer, harness: &Harness<'_, State>) {
    let mut state = viewer.state.borrow_mut();
    let output = harness.output();
    let primitives = harness
        .ctx
        .tessellate(output.shapes.clone(), output.pixels_per_point);
    let screen = ScreenDescriptor {
        size_in_pixels: [state.canvas.width(), state.canvas.height()],
        pixels_per_point: output.pixels_per_point,
    };

    let WgpuState {
        device,
        queue,
        surface,
        renderer,
        ..
    } = &mut *state;

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("egui_kittest viewer encoder"),
    });
    let user_buffers = renderer.update_buffers(device, queue, &mut encoder, &primitives, &screen);

    let frame = match surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(frame)
        | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
        other => panic!("failed to acquire surface texture: {other:?}"),
    };
    let view = frame
        .texture
        .create_view(&wgpu::TextureViewDescriptor::default());

    {
        let render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("egui_kittest viewer pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.05,
                        g: 0.05,
                        b: 0.08,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        renderer.render(&mut render_pass.forget_lifetime(), &primitives, &screen);
    }

    queue.submit(user_buffers.into_iter().chain([encoder.finish()]));
    frame.present();
}

#[wasm_bindgen_test]
async fn checkbox_toggles() {
    let renderer = WgpuViewer::new("checkbox_toggles", 300, 120).await;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(300.0, 120.0))
        .renderer(renderer.clone())
        .build_ui_state(
            |ui, checked| {
                ui.heading("Browser kittest");
                ui.checkbox(checked, "Check me!");
            },
            false,
        );

    present(&renderer, &harness);
    watch_pause().await;

    harness.get_by_label("Check me!").click();
    harness.run_async().await;
    present(&renderer, &harness);

    assert!(*harness.state(), "checkbox should be checked after clicking");
    watch_pause().await;
}

#[wasm_bindgen_test]
async fn button_counts_clicks() {
    let renderer = WgpuViewer::new("button_counts_clicks", 300, 120).await;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(300.0, 120.0))
        .renderer(renderer.clone())
        .build_ui_state(
            |ui, count: &mut u32| {
                ui.heading(format!("Clicks: {count}"));
                if ui.button("Increment").clicked() {
                    *count += 1;
                }
            },
            0u32,
        );

    present(&renderer, &harness);
    watch_pause().await;

    for _ in 0..3 {
        harness.get_by_label("Increment").click();
        harness.run_async().await;
        present(&renderer, &harness);
        watch_pause().await;
    }

    assert_eq!(*harness.state(), 3);
}

#[wasm_bindgen_test]
async fn realtime_run_yields() {
    // try_run_realtime_async sleeps between frames; make sure it actually yields and returns
    // on the browser event loop without hanging.
    let renderer = WgpuViewer::new("realtime_run_yields", 300, 80).await;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(300.0, 80.0))
        .with_max_steps(2)
        .renderer(renderer.clone())
        .build_ui(|ui| {
            ui.label("Hello, browser!");
        });

    let steps = harness.try_run_realtime_async().await;
    assert!(steps.is_ok(), "realtime run should finish: {steps:?}");

    present(&renderer, &harness);
    watch_pause().await;
}
