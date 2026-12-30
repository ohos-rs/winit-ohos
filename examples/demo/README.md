# winit-ohos OpenHarmony Demo

Standalone OpenHarmony Stage application demonstrating upstream `winit` (`default-features = false`) paired with `winit-ohos` via `EventLoop::from_backend`.

## What It Exercises

- **External `EventLoopProvider` contract**: `EventLoop::from_backend`, `backend().openharmony_app()`, `display_handle()`, `run_on_demand_ext().is_none()`, `pump_events_ext().is_none()`, `into_never_return()` returning `Err(self)`, and `create_proxy()`.
- **API tier capabilities**: verifies `winit_ohos::api_capabilities()` against `winit_ohos::MIN_API` and checks that `set_cursor_grab` returns `RequestError::NotSupported` when `api-23` support is inactive.
- **Window & monitor APIs**: root window creation, rejection of `WindowType::Popup` and `WindowType::Dialog` without a parent, custom cursor creation, `set_title`, `set_content_protected`, `available_monitors`, `primary_monitor`, `current_monitor`, `safe_area`, `theme`, `content_rect`, and `real_window_id()`.
- **Frame scheduler & timers**: 120-frame VSync-paced EGL/GLES3 animation burst, idle stability (`ControlFlow::Wait`), cross-thread `EventLoopProxy::wake_up()`, and timed wakeup (`ControlFlow::WaitUntil`).
- **IME & child sub-window**: `request_ime_update` (`Enable -> Update -> Disable`), child window lifecycle (`create_window`, EGL surface creation, render, drop, and `WindowEvent::Destroyed`), and interactive touch/pointer/keyboard EGL feedback.

## Prerequisites

- Rust target: `rustup target add aarch64-unknown-linux-ohos`
- DevEco Studio (or standalone HarmonyOS SDK / `ohpm` / `hvigorw` / `hdc`)

## Building

Compile the Rust `cdylib` (`libwinit_ohos_demo.so`) for the default API 20 baseline, or opt into `api-23` / `api-26`:

```sh
./build-ohos.sh
./build-ohos.sh --features api-23
./build-ohos.sh --features api-26
```

Stage and assemble an unsigned HAP inside `../../target/winit-demo-hap` (keeps `examples/demo/ohos/` clean; forwarded `--features api-23` / `--features api-26` automatically adjust `compatibleSdkVersion` in the staged `build-profile.json5`):

```sh
./build-hap.sh
./build-hap.sh --features api-23
./build-hap.sh --features api-26
```

To build a signed HAP for a real device without modifying tracked files, pass your DevEco `build-profile.json5` (containing `app.signingConfigs`) and matching `--bundle-name`:

```sh
./build-hap.sh \
  --signing-profile /path/to/build-profile.json5 \
  --bundle-name com.example.your_bundle
```

## Running & Checking Logs

Install and launch on a connected device via `hdc`:

```sh
hdc install -r ../../target/winit-demo-hap/entry/build/default/outputs/default/entry-default-signed.hap
hdc shell aa start -b <bundleName> -a EntryAbility
hdc shell hilog -x | grep WINIT_OHOS
```

A successful run logs `WINIT_OHOS_PROBE summary=PASS ...` and turns the top EGL banner green while remaining interactive for touch/drag/key events.
The probe rejects window events before root creation, idle redraws, missing root
window IDs, failed child creation, and child timeouts. It creates a hidden child,
sets it non-resizable before its first surface, shows it, and requires ten EGL
frames at 420×320 with the requested 16×16 resize increments and a final
`Destroyed` event. The IME step checks request acceptance. Composing text with
a real keyboard and measuring physical display latency require separate tests.
