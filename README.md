# winit-ohos

Winit's OpenHarmony backend, driven by `openharmony-ability` lifecycle callbacks.

## Setup

Requires Rust 1.88 or newer and the OpenHarmony SDK. Applications use the upstream
Winit facade (`default-features = false` on OpenHarmony so Winit does not pull
desktop X11/Wayland dependencies) and plug `winit-ohos` in as an external
`EventLoopProvider` via `EventLoop::from_backend` — no Winit fork or `[patch]`
overrides are required. Native module crates also declare the Ability and N-API
dependencies required by `#[ability]`. Keep Ability, its derive crate and plugins
aligned at `=1.0.0-beta.5`.

This branch targets upstream Winit `0.31.0-beta.4` mainline at revision
`733d415cc3501435f889ba47f91ca2e341a41635`, which includes `EventLoop::from_backend`
and `dyn`-compatible `EventLoopProvider`.

```toml
[dependencies]
log = "0.4"
napi-ohos = "1.2"
napi-derive-ohos = "1.2"
openharmony-ability = "=1.0.0-beta.5"
winit = { git = "https://github.com/rust-windowing/winit.git", rev = "733d415cc3501435f889ba47f91ca2e341a41635", default-features = false }

[target.'cfg(target_env = "ohos")'.dependencies]
winit-ohos = { git = "https://github.com/ohos-rs/winit-ohos.git" }

[build-dependencies]
napi-build-ohos = "1.2"
```

## Ability entry

Create the `winit_ohos::EventLoop` backend inside the `#[ability]` initializer and
wrap it with `winit::event_loop::EventLoop::from_backend`. `run_app` (or
`into_register` -> `register_app`) registers callbacks and returns; it must not
block the Ability main thread.

```rust,no_run
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    window::WindowId,
};
use winit_ohos::{
    EventLoop as OhosEventLoop,
    EventLoopExtOpenHarmony,
    ability::{OpenHarmonyApp, ability},
};

#[derive(Default)]
struct App;

impl ApplicationHandler for App {
    fn can_create_surfaces(&mut self, _event_loop: &dyn ActiveEventLoop) {}

    fn window_event(
        &mut self,
        _event_loop: &dyn ActiveEventLoop,
        _window_id: WindowId,
        _event: WindowEvent,
    ) {
    }
}

#[ability]
fn openharmony_app(app: OpenHarmonyApp) {
    let backend = OhosEventLoop::from_openharmony_app(app).expect("create OHOS event loop");
    let event_loop = EventLoop::from_backend(Box::new(backend));
    let _app_handle = event_loop.backend().openharmony_app();
    event_loop
        .run_app(Box::new(App))
        .expect("register OHOS event loop");
}
```

The platform owns the event loop; `run_on_demand_ext` and `pump_events_ext` return
`None` (`into_register` returns `Ok(...)`, and `into_never_return` returns `Err(self)`).
`EventLoopExtOpenHarmony` is implemented for `dyn EventLoopProvider`, so
`event_loop.backend().openharmony_app()` accesses the `OpenHarmonyApp` handle directly.
`ControlFlow::Poll` follows display refreshes and waits when no window is presentable.
Recreate rendering surfaces when `can_create_surfaces` is called after surface recreation;
the previous native window handle is no longer valid.

## Features

- NativeVSync (API 20+, with XComponent fallback) is enabled by default for frame
  callbacks; callbacks stay on the Ability UI thread and delivery stops when idle or
  hidden. `native-vsync` is retained as a backward-compatible no-op feature.
- `extended-plugins`: add menus, notifications, process control, system state and accessibility.

Enable optional backend features directly on the `winit-ohos` dependency:

```toml
[target.'cfg(target_env = "ohos")'.dependencies]
winit-ohos = { git = "https://github.com/ohos-rs/winit-ohos.git", features = ["extended-plugins"] }
```

## Platform plugins

Install the matching ArkTS HAR factories in `NativeAbility.bridgePlugins`, using the
same Ability release as the Rust dependencies. The event loop registers the enabled
Rust plugin facades automatically.

Window commands, clipboard reads and file pickers are asynchronous. Use `task::spawn`
and request a repaint when a result arrives; keep the Ability UI thread free of blocking
bridge calls. `events::subscribe` exposes platform events without a Winit equivalent.

## Example

See [`examples/demo`](./examples/demo/README.md) for a complete standalone
OpenHarmony Stage application using upstream `winit` + `EventLoop::from_backend`
with EGL/GLES3 rendering and capability probes.

## Development

Set `OHOS_NDK_HOME` to the OpenHarmony SDK, then run:

```sh
cargo check --all-targets --all-features --target aarch64-unknown-linux-ohos
cargo clippy --all-targets --all-features --target aarch64-unknown-linux-ohos -- -D warnings
cargo fmt --check
```

Run frame scheduler tests on the host without OHOS libraries:

```sh
rustc --edition=2021 --test tests/frame_scheduler.rs -o /tmp/winit-ohos-frames
/tmp/winit-ohos-frames
```

## License

[Apache-2.0](./LICENSE-APACHE)/[MIT](./LICENSE-MIT)
