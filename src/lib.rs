//! Winit's OpenHarmony backend, driven by
//! [`openharmony-ability`](https://docs.rs/openharmony-ability/).
//!
//! Create [`EventLoop`] via [`EventLoop::from_openharmony_app`] inside your
//! `#[ability]` initializer and plug it into upstream Winit via
//! `winit::event_loop::EventLoop::from_backend(Box::new(backend))`.
//!
//! # API Tier Features
//!
//! By default (or with the explicit `api-20` alias), this crate targets the
//! OpenHarmony **API 20** (`HarmonyOS 6.0.0(20)`) baseline so compiled libraries
//! load on API 20+ devices without referencing higher-version NDK symbols.
//! Cumulative Cargo features opt into native higher-API enhancements:
//!
//! - `api-20` (default baseline, [`MIN_API`] `= 20`): full window lifecycle,
//!   multi-window, VSync, display, keyboard/mouse/touch/stylus/drag, base IME,
//!   clipboard, and ArkTS cursor bridge.
//! - `api-23` ([`MIN_API`] `= 23`): adds native cursor grab (`lock_cursor` /
//!   `unlock_cursor`), native multimodal pointer style/visibility fast paths
//!   with ArkTS fallback, and native ArkUI axis existence queries.
//! - `api-26` ([`MIN_API`] `= 26`): implies `api-23` and adds native IME
//!   hardware-key consumption configuration (`OH_TextConfig_SetConsumeKeyEvents`).
//!
//! Call [`api_capabilities`] at runtime to inspect the compiled tier
//! intersected with the running device's SDK API level.
//!
#![cfg(target_env = "ohos")]

mod clipboard;
mod cursor;
pub mod drag_drop;
mod event_loop;
pub mod events;
mod features;
pub mod file_access;
mod frame;
mod frame_request;
mod geometry;
mod ime_text;
mod keycodes;
mod main_wake;
mod monitor;
mod placement;
pub mod plugins;
mod pointer;
mod resize_settle;
mod safe_area;
pub mod task;
mod timer;
mod transfer;

use std::{future::Future, pin::Pin};
use winit_core::error::OsError;
use winit_core::event_loop::{
    ActiveEventLoop as CoreActiveEventLoop, EventLoopProvider as CoreEventLoopProvider,
};
use winit_core::window::Window as CoreWindow;

use self::ability::{Configuration, OpenHarmonyApp, Rect};
pub use crate::event_loop::{
    ActiveEventLoop, EventLoop, EventLoopProxy, PlatformSpecificEventLoopAttributes,
    PlatformSpecificWindowAttributes, Window,
};
pub use crate::features::{api_capabilities, ApiCapabilities, MIN_API};
pub use crate::transfer::DataTransferType;

/// OpenHarmony-specific window creation attributes.
pub type WindowAttributesOpenHarmony = PlatformSpecificWindowAttributes;

/// Additional methods on [`winit_core::window::WindowAttributes`] that are specific to
/// OpenHarmony.
pub trait WindowAttributesExtOpenHarmony {
    /// Overrides whether a non-root top-level `WindowType::Window` requests an independent
    /// OS-level `UIAbility` window (`NativeWindowAbility`) instead of a `WindowStage` sub-window.
    ///
    /// By default, non-modal parentless `WindowType::Window` windows automatically request an
    /// independent desktop window in PC/`2in1` mode and fall back to a `WindowStage` sub-window
    /// in Phone mode. Pass `false` to explicitly request an owned child sub-window in PC mode;
    /// pass `true` to require an independent top-level window (rejecting modal, parented, or
    /// non-`WindowType::Window` attributes with `CreateWindowError::InvalidAttribute`).
    fn with_independent_window(self, independent: bool) -> Self;

    /// Sets the initial window background color in `0xAARRGGBB` format.
    ///
    /// Ignored while `transparent` is `true`, and restored when transparency is disabled.
    fn with_background_color(self, color: Option<u32>) -> Self;
}

impl WindowAttributesExtOpenHarmony for winit_core::window::WindowAttributes {
    fn with_independent_window(self, independent: bool) -> Self {
        let attrs = self
            .platform
            .as_deref()
            .and_then(|p| p.cast_ref::<PlatformSpecificWindowAttributes>())
            .copied()
            .unwrap_or_default()
            .with_independent(independent);
        self.with_platform_attributes(Box::new(attrs))
    }

    fn with_background_color(self, color: Option<u32>) -> Self {
        let attrs = self
            .platform
            .as_deref()
            .and_then(|p| p.cast_ref::<PlatformSpecificWindowAttributes>())
            .copied()
            .unwrap_or_default()
            .with_background_color(color);
        self.with_platform_attributes(Box::new(attrs))
    }
}

/// Additional methods on [`EventLoop`] and `winit::event_loop::EventLoop::backend()`
/// that are specific to OpenHarmony.
pub trait EventLoopExtOpenHarmony {
    /// Get the [`OpenHarmonyApp`] which was used to create this event loop.
    fn openharmony_app(&self) -> &OpenHarmonyApp;
}

impl EventLoopExtOpenHarmony for dyn CoreEventLoopProvider + '_ {
    fn openharmony_app(&self) -> &OpenHarmonyApp {
        let event_loop = self
            .cast_ref::<EventLoop>()
            .expect("EventLoopProvider is not backed by winit-ohos");
        &event_loop.openharmony_app
    }
}

/// Additional methods on [`ActiveEventLoop`] that are specific to OpenHarmony.
pub trait ActiveEventLoopExtOpenHarmony {
    /// Requests one OHOS runtime permission for an explicit user action.
    ///
    /// Pass the full permission name, such as `ohos.permission.READ_PASTEBOARD`.
    /// The host must register `PermissionPlugin`, declare the permission in
    /// `module.json5` and satisfy any signing requirements.
    ///
    /// Returns `Ok(true)` on grant, `Ok(false)` when access was not granted,
    /// and an error for an invalid request or a bridge failure.
    /// The future owns the request and may run on [`task::spawn`]. This method
    /// neither caches the grant nor accesses the protected resource.
    fn request_permission(
        &self,
        permission: &str,
    ) -> Pin<Box<dyn Future<Output = Result<bool, OsError>> + Send>> {
        use plugins::permission::PermissionExt;
        let request = self.openharmony_app().request_permission(permission);
        Box::pin(async move {
            let results = request
                .await
                .map_err(|error| OsError::new(line!(), file!(), error.reason.clone()))?;
            let [result] = results.as_slice() else {
                return Err(OsError::new(
                    line!(),
                    file!(),
                    "Expected one OHOS permission result",
                ));
            };
            let name = &result.permission;
            match result.code {
                0 => Ok(true),
                -1 => Ok(false),
                2 => Err(OsError::new(
                    line!(),
                    file!(),
                    format!(
                        "Invalid request for {name}. Check the permission name, module.json5 and signing requirements"
                    ),
                )),
                code => Err(OsError::new(
                    line!(),
                    file!(),
                    format!("Unexpected OHOS permission result {code} for {name}"),
                )),
            }
        })
    }

    /// Get the [`OpenHarmonyApp`] which was used to create this event loop.
    fn openharmony_app(&self) -> &OpenHarmonyApp;
}

impl ActiveEventLoopExtOpenHarmony for ActiveEventLoop {
    fn openharmony_app(&self) -> &OpenHarmonyApp {
        &self.app
    }
}

impl ActiveEventLoopExtOpenHarmony for dyn CoreActiveEventLoop + '_ {
    fn openharmony_app(&self) -> &OpenHarmonyApp {
        let event_loop = self
            .cast_ref::<ActiveEventLoop>()
            .expect("ActiveEventLoop is not backed by winit-ohos");
        &event_loop.app
    }
}

/// Additional methods on [`Window`] that are specific to OpenHarmony.
pub trait WindowExtOpenHarmony {
    /// Get the Ability handle that owns this window.
    ///
    /// This can be used with the `plugins::window` facade or plugins owned by the app.
    fn openharmony_app(&self) -> &OpenHarmonyApp;

    /// Consume native IME edits announced by a `WindowEvent::Ime` notification.
    /// Selection and deletion offsets use UTF-16, as required by the OHOS IME.
    ///
    /// The first call opts this window into native edits. Afterwards, OHOS selection
    /// changes and deletions are queued here, and the announcing event is
    /// `Ime::DeleteSurrounding` when the byte counts are known or `Ime::Enabled`
    /// otherwise, so call this on every IME event. Until then, selection changes are
    /// ignored and deletions arrive as `Ime::DeleteSurrounding` (when surrounding text
    /// was reported) or as Backspace/Delete key presses.
    fn take_ime_edits(&self) -> Vec<ImeEdit>;

    fn content_rect(&self) -> Rect;

    fn config(&self) -> Configuration;

    /// Returns the OpenHarmony WindowManager window ID once resolved.
    fn real_window_id(&self) -> Option<i32>;

    /// Sets the window background color in `0xAARRGGBB` format.
    fn set_background_color(&self, color: u32);
}

impl WindowExtOpenHarmony for Window {
    fn openharmony_app(&self) -> &OpenHarmonyApp {
        Window::openharmony_app(self)
    }

    fn take_ime_edits(&self) -> Vec<ImeEdit> {
        Window::take_ime_edits(self)
    }

    fn content_rect(&self) -> Rect {
        Window::content_rect(self)
    }

    fn config(&self) -> Configuration {
        Window::config(self)
    }

    fn real_window_id(&self) -> Option<i32> {
        Window::real_window_id(self)
    }

    fn set_background_color(&self, color: u32) {
        Window::set_background_color(self, color);
    }
}

impl WindowExtOpenHarmony for dyn CoreWindow + '_ {
    fn openharmony_app(&self) -> &OpenHarmonyApp {
        let window = self
            .cast_ref::<Window>()
            .expect("Window is not backed by winit-ohos");
        window.openharmony_app()
    }

    fn take_ime_edits(&self) -> Vec<ImeEdit> {
        self.cast_ref::<Window>()
            .expect("OHOS window")
            .take_ime_edits()
    }

    fn content_rect(&self) -> Rect {
        let window = self
            .cast_ref::<Window>()
            .expect("Window is not backed by winit-ohos");
        window.content_rect()
    }

    fn config(&self) -> Configuration {
        let window = self
            .cast_ref::<Window>()
            .expect("Window is not backed by winit-ohos");
        window.config()
    }

    fn real_window_id(&self) -> Option<i32> {
        let window = self
            .cast_ref::<Window>()
            .expect("Window is not backed by winit-ohos");
        window.real_window_id()
    }

    fn set_background_color(&self, color: u32) {
        let window = self
            .cast_ref::<Window>()
            .expect("Window is not backed by winit-ohos");
        window.set_background_color(color);
    }
}

impl EventLoopExtOpenHarmony for EventLoop {
    fn openharmony_app(&self) -> &OpenHarmonyApp {
        &self.openharmony_app
    }
}

pub trait EventLoopBuilderExtOpenHarmony {
    /// Associates the [`OpenHarmonyApp`] that was passed to `openharmony-ability::ability` with the event loop
    ///
    /// This must be called on OpenHarmony since the [`OpenHarmonyApp`] is not global state.
    fn with_openharmony_app(&mut self, app: OpenHarmonyApp) -> &mut Self;
}

impl EventLoopBuilderExtOpenHarmony for PlatformSpecificEventLoopAttributes {
    fn with_openharmony_app(&mut self, app: OpenHarmonyApp) -> &mut Self {
        self.openharmony_app = Some(app);
        self
    }
}

/// Re-export of the `openharmony-ability` API
///
/// `winit-ohos` re-exports the `openharmony-ability` API for convenient, version-aligned
/// imports. Native module crates must still include the standard direct Ability and N-API
/// dependencies required by the `#[ability]` macro expansion.
///
/// Applications can import both the Ability handle and derive macro from this module:
/// ```rust
/// use winit_ohos::ability::{ability, OpenHarmonyApp};
///
/// #[ability]
/// fn init(app: OpenHarmonyApp) {
///     // ...
/// }
/// ```
pub mod ability {
    #[doc(no_inline)]
    pub use openharmony_ability::*;

    #[doc(no_inline)]
    pub use openharmony_ability_derive::*;
}

/// Edits absent from winit's cross-platform IME event vocabulary.
#[derive(Debug, Clone)]
pub enum ImeEdit {
    Selection { start: usize, end: usize },
    DeleteSurrounding { before: usize, after: usize },
}

mod stylus;
