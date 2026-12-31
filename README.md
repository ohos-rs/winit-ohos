# winit-ohos

Winit's OpenHarmony backend, driven by `openharmony-ability` lifecycle callbacks.

## Setup

Requires Rust 1.88 or newer and the OpenHarmony SDK. Applications use the upstream
Winit facade (`default-features = false` on OpenHarmony so Winit does not pull
desktop X11/Wayland dependencies) and plug `winit-ohos` in as an external
`EventLoopProvider` via `EventLoop::from_backend` — no Winit fork or `[patch]`
overrides are required. Native module crates also declare the Ability and N-API
dependencies required by `#[ability]`. Keep `openharmony-ability` at `=1.0.0-beta.11`
(with `openharmony-ability-derive = "=1.0.0-beta.7"`) and the ArkTS `@ohos-rs/ability`
HAR at `1.0.0-beta.13` with the matching base plugin HARs.

The [HarmonyOS demo](examples/demo/ohos/entry/src/main/ets/entryability/EntryAbility.ets)
uses `@ohos-rs/ability-plugin-files-hms` `1.0.0-beta.12` for trash and file icons.
For OpenHarmony, omit that package and its import. Use `new FilesPlugin()` for
the standard file operations or pass a custom `FilesPlatformProvider`.

This release targets upstream Winit `0.31.0-beta.5` from crates.io, which includes
`EventLoop::from_backend` and `dyn`-compatible `EventLoopProvider`.

```toml
[dependencies]
log = "0.4"
napi-ohos = "1.2"
napi-derive-ohos = "1.2"
openharmony-ability = "=1.0.0-beta.11"
winit = { version = "=0.31.0-beta.5", default-features = false }

[target.'cfg(target_env = "ohos")'.dependencies]
winit-ohos = "=0.31.0-beta.5"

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

## Window and input behavior

- The Ability supplies the root window. Dropping its Rust owner ends delivery to
  that owner. The next root owner starts with fresh window attributes.
- Child creation is asynchronous. You can set attributes, show a hidden window,
  or drop it before its first surface. The latest requested content size is
  applied once the decoration dimensions are known. Use `SurfaceResized` to
  observe the resulting size.
- A child title-bar close button sends `CloseRequested`. Keep the window to
  cancel, or drop it to close. A confirmed system closure sends `Destroyed`.
- Stop rendering on `destroy_surfaces`. A child surface can be replaced while
  its window stays open. Re-query each live window handle on `can_create_surfaces`.
  The host can report a handle as unavailable until that surface is ready.
- `listen_device_events` controls physical key, mouse button, wheel and raw mouse
  motion callbacks. The default is `WhenFocused`. `Always` covers input OHOS
  routes to the app. It does not install a system-wide input monitor.
- Animated cursors accept OHOS image frames and a nonzero cycle duration. They
  share the event-loop timer and pause while hidden or outside the window.
- The root window's preferred theme and `set_theme` affect the whole Ability.
  A child's initial theme cannot override the root. The host controls initial
  root visibility and activation (`with_visible(false)` on the root window does
  not minimize the freshly launched Ability, while non-root windows defer
  creation until shown). Hiding a previously shown window at runtime uses
  minimization.
- Monitor snapshots include native display positions when available. Logical
  sizes use the window display's density. A new unparented sub-window can
  target a display with `Fullscreen::Borderless(Some(monitor))`. An existing
  window enters borderless fullscreen on its current display. The host does
  not switch video modes.
- File drags accept file URI lists with Copy or Move. Cursor warping and URL
  cursors are unsupported. Explicit event-loop exit requests process termination
  through the host plugin.

## Dialogs and popups

Pass the current main window's OHOS handle to `with_parent_window`. Obtain it
after the main surface is ready and keep the parent alive while the child exists.
WindowStage creates children of its main window. A missing parent or a handle
from another child is rejected for these roles.

```rust,ignore
use winit::dpi::PhysicalPosition;
use winit::raw_window_handle::HasWindowHandle;
use winit::window::{WindowAttributes, WindowType};

let parent = root.window_handle()?;
// SAFETY: the host keeps the root and its surface alive for this dialog.
let attrs = unsafe {
    WindowAttributes::default().with_parent_window(Some(parent.as_raw()))
};
let dialog = event_loop.create_window(
    attrs.with_window_type(WindowType::Dialog)
        .with_modal(true)
        .with_position(PhysicalPosition::new(110, 90)),
)?;
```

A dialog is non-modal by default. A modal dialog blocks input to its parent
while visible. A popup is borderless. Use `with_active(false)` to leave
keyboard focus on the parent. Positions and `Moved` events for these roles
are relative to the parent's content origin. Popups follow parent moves.
`with_positioner` takes precedence over `with_position` and supports anchor,
gravity, offset and display-edge adjustments. Use `set_positioner` to move an
open popup to another anchor.

## Runtime permissions

Use `ActiveEventLoopExtOpenHarmony::request_permission` for a single
user-granted permission. Register the `PermissionPlugin` HAR and declare the
permission in `module.json5`. Start the request when the user invokes the
feature. The future owns the permission name and can run on `task::spawn`.
It returns `Ok(true)` for a grant, `Ok(false)` for no grant and `Err` for an
invalid request or bridge error. The backend does not cache the result.

If a feature needs several permissions together, use the re-exported
Ability plugin to retain each permission's name and result code in input
order. Only code `0` indicates a grant. See the [OHOS authorization results](https://developer.huawei.com/consumer/cn/doc/harmonyOS-references/js-apis-permissionrequestresult/).
A video recording action with audio can request both permissions in one call.

```rust
use winit::event_loop::ActiveEventLoop;
use winit_ohos::{plugins::permission::PermissionExt, task, ActiveEventLoopExtOpenHarmony};

fn request_recording(event_loop: &dyn ActiveEventLoop) {
    let request = event_loop.openharmony_app().request_permission(vec![
        "ohos.permission.CAMERA",
        "ohos.permission.MICROPHONE",
    ]);
    task::spawn(async move {
        match request.await {
            Ok(results) => {
                for result in results {
                    log::info!("{} granted = {}", result.permission, result.code == 0);
                }
            }
            Err(error) => log::warn!("Permission request failed {error}"),
        }
    });
}
```

## Clipboard

The backend does not request permission, inspect formats or read clipboard
contents on startup, focus changes or ordinary key events. Initiate paste from
an explicit user action. `ActiveEventLoop::clipboard()` queries the available
formats and the pasteboard revision. Only `fetch_data_transfer` reads a payload.
It delivers `WindowEvent::DataTransferReceived` to the window focused when the
request was made. Match both the transfer ID and request serial. An ID expires
when the pasteboard changes.

For a single paste, an ArkUI `PasteButton` can provide temporary authorization.
For an application-managed request, check the signing profile's ACL and
add the following entry to `requestPermissions` in the application's
`module.json5`. Supply a localized `paste_reason` string.

```json
{
  "name": "ohos.permission.READ_PASTEBOARD",
  "reason": "$string:paste_reason",
  "usedScene": { "abilities": ["EntryAbility"], "when": "inuse" }
}
```

On a paste action, use `ActiveEventLoopExtOpenHarmony` to start the asynchronous
request. Its future owns the request. The caller can send the result to the
application and wake the loop using an `EventLoopProxy`.

```rust
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit_ohos::{task, ActiveEventLoopExtOpenHarmony};

fn request_paste(
    event_loop: &dyn ActiveEventLoop,
    proxy: EventLoopProxy,
    granted: std::sync::mpsc::Sender<bool>,
) {
    let request = event_loop.request_permission("ohos.permission.READ_PASTEBOARD");
    task::spawn(async move {
        let allowed = match request.await {
            Ok(allowed) => allowed,
            Err(error) => {
                log::warn!("Paste permission request failed {error}");
                false
            }
        };
        if granted.send(allowed).is_ok() {
            proxy.wake_up();
        }
    });
}
```

In `proxy_wake_up`, consume the result once. Continue only if access was
granted and the intended editor still has focus. The OS can revoke access
at any time. Handle failure without automatically retrying.

```rust
use winit::data_transfer::TypeHint;

if granted_rx.try_recv() == Ok(true) && window.has_focus() {
    if let Ok(Some(id)) = event_loop.clipboard() {
        if let Ok(serial) = event_loop.fetch_data_transfer(id, &TypeHint::Plaintext) {
            self.pending_paste = Some((id, serial));
        }
    }
}
```

`set_clipboard` submits the supported representations immediately. It does
not read back the clipboard or prompt for read access. Supported types include
UTF-8 text, HTML, RTF, file URI lists, encoded images and encoded audio with
known formats. Send multiple files as a standalone URI list. An empty or
unsupported offer fails without clearing the existing contents. Native
pasteboard calls are synchronous. For heavy transfers the clipboard plugin
can run on a worker.

## Features

### API tier features

By default, `winit-ohos` targets the **API 20** (`HarmonyOS 6.0.0(20)`) baseline so
compiled native libraries load on API 20+ devices and emulators without referencing
higher-version NDK symbols. Cumulative Cargo features opt into native enhancements
that raise the minimum supported runtime API level (`winit_ohos::MIN_API`):

- `api-20` (default baseline, `MIN_API = 20`, `compatibleSdkVersion = "6.0.0(20)"`):
  explicit alias for the default API 20 baseline covering window lifecycle,
  multi-window, NativeVSync, multi-monitor layout, keyboard/mouse/touch/stylus/drag,
  base IME, clipboard, and ArkTS cursor bridge.
- `api-23` (`MIN_API = 23`, `compatibleSdkVersion = "6.1.0(23)"`): implies `api-20`
  and enables native cursor grab (`Window::set_cursor_grab` via
  `OH_WindowManager_LockCursor` / `UnlockCursor`), native multimodal cursor style
  and visibility fast paths (`OH_Input_SetPointerStyle` /
  `OH_Input_SetPointerVisible`, with automatic ArkTS bridge fallback), and native
  ArkUI scroll/touchpad axis queries (`OH_ArkUI_AxisEvent_HasAxis`).
- `api-26` (`MIN_API = 26`, `compatibleSdkVersion = "26.0.0"`): implies `api-23`
  and enables native IME hardware-key consumption configuration
  (`OH_TextConfig_SetConsumeKeyEvents`).

Call `winit_ohos::api_capabilities()` at runtime to inspect the compiled tier
intersected with the running device's `OH_GetSdkApiVersion()` level (`ApiCapabilities`).

### Other features

- NativeVSync (API 20+, with XComponent fallback) is enabled by default for frame
  callbacks; callbacks stay on the Ability UI thread and delivery stops when idle or
  hidden. `native-vsync` is retained as a backward-compatible no-op feature.
- `extended-plugins`: add menus, notifications, process control, system state and accessibility.

Enable optional backend features directly on the `winit-ohos` dependency:

```toml
[target.'cfg(target_env = "ohos")'.dependencies]
winit-ohos = { version = "=0.31.0-beta.5", features = ["api-23", "extended-plugins"] }
```

## Platform plugins

Install the matching ArkTS HAR factories in `NativeAbility.bridgePlugins`, using the
same Ability release as the Rust dependencies. The event loop registers the enabled
Rust plugin facades automatically.

Window commands, permission requests and file pickers use the asynchronous
bridge. Use `task::spawn` and request a repaint when a result arrives. Keep the
Ability UI thread free of blocking bridge calls. `events::subscribe` exposes platform events without a Winit equivalent.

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

Run the host tests without OHOS libraries using
`cargo test --locked --all-features`, or compile the scheduler tests directly:

```sh
rustc --edition=2021 --test tests/frame_scheduler.rs -o /tmp/winit-ohos-frames
/tmp/winit-ohos-frames
```

## License

[Apache-2.0](./LICENSE-APACHE)/[MIT](./LICENSE-MIT)
