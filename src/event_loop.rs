use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use openharmony_ability::xcomponent::{
    Action, KeyCode as Keycode, MouseAction as OhosMouseAction, MouseButton as OhosMouseButton,
    TouchEvent, TouchPointData,
};
use tracing::{trace, warn};

use openharmony_ability::{
    arkui::arkui_input_binding::{UIInputAction, UIInputSourceType, UIInputToolType},
    ime::{EnterKey, InputType, KeyboardStatus},
    ArkUiInputEvent, AvoidAreaType, ColorMode, Configuration, Event as MainEvent, GestureEvent,
    GesturePhase as OhosGesturePhase, ImeEvent, InputEvent, KeyboardEventData,
    KeyboardInputDelivery, MouseInputData, OpenHarmonyApp, Rect, TouchInputData,
    XComponentInputEvent,
};

use dpi::{PhysicalInsets, PhysicalPosition, PhysicalSize, Position, Size};
use winit_core::application::ApplicationHandler;
use winit_core::cursor::{Cursor, CustomCursor, CustomCursorSource};
use winit_core::data_transfer::{DataTransfer, DataTransferId, DataTransferSend, TransferType};
use winit_core::error::{
    CreateWindowError, CustomCursorError, EventLoopError, FetchError, NotSupportedError, OsError,
    RequestError, TransferError, UnknownTransfer,
};
use winit_core::event::{
    self, ButtonSource, DeviceId, ElementState, FingerId, Force, Ime, Modifiers, MouseButton,
    MouseScrollDelta, PointerKind, PointerSource, ScrollSource, StartCause, SurfaceSizeWriter,
    TouchPhase,
};
use winit_core::event_loop::never_return::EventLoopExtNeverReturn;
use winit_core::event_loop::register::EventLoopExtRegister;
use winit_core::event_loop::{
    ActiveEventLoop as RootActiveEventLoop, AsyncRequestSerial, ControlFlow, DeviceEvents,
    EventLoopProvider, EventLoopProxy as CoreEventLoopProxy, EventLoopProxyProvider,
    OwnedDisplayHandle as CoreOwnedDisplayHandle,
};
use winit_core::keyboard::{Key, ModifiersKeys, ModifiersState};
use winit_core::monitor::{Fullscreen, MonitorHandle as CoreMonitorHandle};
use winit_core::window::{
    self, CursorGrabMode, ImeCapabilities, ImePurpose, ImeRequest, ImeRequestError,
    ResizeDirection, Theme, Window as CoreWindow, WindowAttributes, WindowButtons, WindowId,
    WindowLevel, WindowPositioner, WindowType,
};

use crate::{keycodes, placement};

const GLOBAL_WINDOW: WindowId = WindowId::from_raw(0);
static EVENT_LOOP_CREATED: AtomicBool = AtomicBool::new(false);

#[derive(Debug)]
pub struct EventLoop {
    pub openharmony_app: OpenHarmonyApp,
    window_target: ActiveEventLoop,
    loop_running: bool,
    surface_available: bool,
    timer: crate::timer::Timer,
    qos: crate::frame::UiThreadQos,
    resumed: bool,
    current_window: WindowId,
    input: InputState,
    input_states: HashMap<WindowId, InputState>,
    wait_started: Instant,
}

#[derive(Debug, Clone, Copy)]
struct ActiveFinger {
    device_id: Option<DeviceId>,
    position: PhysicalPosition<f64>,
}

/// Pointer contacts cleared without their native release (focus loss, surface destruction).
#[derive(Debug, Default)]
struct ReleasedPointers {
    primary_pointer: Option<FingerId>,
    fingers: Vec<(i32, ActiveFinger)>,
    mouse_buttons: Vec<OhosMouseButton>,
    mouse_device_id: Option<DeviceId>,
    mouse_position: PhysicalPosition<f64>,
}

impl ReleasedPointers {
    fn take_from(input: &mut InputState) -> Self {
        let mut fingers: Vec<_> = input.pressed_fingers.drain().collect();
        fingers.sort_by_key(|(id, _)| *id);
        Self {
            primary_pointer: input.primary_pointer.take(),
            fingers,
            mouse_buttons: std::mem::take(&mut input.pressed_mouse_buttons),
            mouse_device_id: input.mouse_device_id,
            mouse_position: input.last_mouse_position,
        }
    }
}

#[derive(Debug)]
struct InputState {
    primary_pointer: Option<FingerId>,
    /// Active touch contacts with their last reported position, so they can be cancelled.
    pressed_fingers: HashMap<i32, ActiveFinger>,
    mouse_device_id: Option<DeviceId>,
    last_mouse_position: PhysicalPosition<f64>,
    mouse_inside: bool,
    pressed_mouse_buttons: Vec<OhosMouseButton>,
    modifiers: ModifiersState,
    modifier_keys: ModifiersKeys,
    caps_lock: bool,
    num_lock: bool,
    pressed_keys: Vec<Keycode>,
    delivered_keys: Vec<(Keycode, Key)>,
    axis_pinch_scale: Option<f64>,
}

impl Default for InputState {
    fn default() -> Self {
        Self {
            primary_pointer: None,
            pressed_fingers: HashMap::new(),
            mouse_device_id: None,
            last_mouse_position: PhysicalPosition::default(),
            mouse_inside: false,
            pressed_mouse_buttons: Vec::new(),
            modifiers: ModifiersState::empty(),
            modifier_keys: ModifiersKeys::empty(),
            caps_lock: false,
            num_lock: true,
            pressed_keys: Vec::new(),
            delivered_keys: Vec::new(),
            axis_pinch_scale: None,
        }
    }
}

#[derive(Debug)]
struct SharedWindowState {
    commands: crate::task::CommandQueue,
    inner: Mutex<WindowState>,
    frame: crate::frame::FrameScheduler,
    geometry: crate::geometry::Geometry<GeometryTarget>,
}

#[derive(Debug, Clone, Copy)]
struct GeometryTarget {
    position: PhysicalPosition<i32>,
    size: Option<PhysicalSize<u32>>,
}

#[derive(Debug, Clone, Copy)]
struct WindowDrag {
    direction: Option<ResizeDirection>,
    pointer: PhysicalPosition<f64>,
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    moved: bool,
}

#[derive(Debug)]
struct Popup {
    offset: PhysicalPosition<i32>,
    active: bool,
}

#[derive(Debug, Default)]
struct WindowLifecycle {
    surface_available: bool,
    dropped_by_app: bool,
    closed: bool,
}

type DeferredTask = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

struct WindowState {
    popup: Option<Popup>,
    // WindowStage can only parent native sub-windows to its main window.
    parent: Option<std::sync::Weak<SharedWindowState>>,
    positioner: WindowPositioner,
    lifecycle: WindowLifecycle,
    close_requested: bool,
    clipboard_events: Vec<event::WindowEvent>,
    cursor: Option<Cursor>,
    cursor_pending: bool,
    cursor_animation: Option<(CustomCursor, Instant)>,
    cursor_visible: bool,
    surface_size: PhysicalSize<u32>,
    pending_surface_size: Option<PhysicalSize<u32>>,
    surface_position: PhysicalPosition<i32>,
    outer_size: PhysicalSize<u32>,
    position: PhysicalPosition<i32>,
    scale_factor: f64,
    focused: bool,
    focus_emitted: bool,
    visible: bool,
    shown: bool,
    independent: bool,
    privacy_pending: bool,
    deferred_tasks: Option<Vec<DeferredTask>>,
    deferred_dropped: bool,
    deferred_minimized: bool,
    host_materialized: bool,
    theme: Option<Theme>,
    ime_capabilities: Option<ImeCapabilities>,
    ime_generation: u64,
    ime_reattach_needed: bool,
    ime_preedit_active: bool,
    ime_config: (EnterKey, InputType),
    pending_enter: Option<(DeviceId, Keycode)>,
    title: String,
    resizable: bool,
    decorations: bool,
    enabled_buttons: WindowButtons,
    minimized: bool,
    maximized: bool,
    fullscreen: Option<Fullscreen>,
    background_color: Option<u32>,
    min_size: Option<PhysicalSize<u32>>,
    max_size: Option<PhysicalSize<u32>>,
    real_window_id: Option<i32>,
    /// Cursor grab requested by the application (`Some(confined)`), re-applied on focus gain.
    #[cfg(feature = "api-23")]
    cursor_grab: Option<bool>,
    /// Whether the native cursor lock is currently held for this window.
    #[cfg(feature = "api-23")]
    cursor_grab_active: bool,
    display_id: Option<u64>,
    display_dirty: bool,
    redraw_pending: bool,
    resize_settle: crate::resize_settle::ResizeSettle,
    pointer_position: PhysicalPosition<f64>,
    dragging: Option<WindowDrag>,
    move_request: crate::plugins::window::WindowMoveSubscription,
    resize_increments: Option<PhysicalSize<u32>>,
    ime_edits: Vec<crate::ImeEdit>,
    /// Set once the application calls `take_ime_edits`; until then no edits are queued.
    native_ime_edits: bool,
    ime_surrounding: Option<crate::ime_text::SurroundingText>,
}

impl fmt::Debug for WindowState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WindowState")
            .field("visible", &self.visible)
            .field("shown", &self.shown)
            .field("independent", &self.independent)
            .field("privacy_pending", &self.privacy_pending)
            .field(
                "deferred_tasks",
                &self.deferred_tasks.as_ref().map(Vec::len),
            )
            .field("deferred_dropped", &self.deferred_dropped)
            .field("deferred_minimized", &self.deferred_minimized)
            .field("host_materialized", &self.host_materialized)
            .field("display_id", &self.display_id)
            .field("display_dirty", &self.display_dirty)
            .field("move_request", &self.move_request.is_pending())
            .finish_non_exhaustive()
    }
}

impl SharedWindowState {
    fn new(app: &OpenHarmonyApp, id: i64, visible: bool) -> Self {
        let content_rect = app.content_rect_for(id);
        let window_rect = app.window_rect_for(id);
        let surface_size = physical_size(content_rect.width, content_rect.height);
        let outer_size = physical_size(window_rect.width, window_rect.height);

        Self {
            commands: Default::default(),
            frame: crate::frame::FrameScheduler::new(id, crate::frame::main_wake(app)),
            geometry: Default::default(),
            inner: Mutex::new(WindowState {
                parent: None,
                popup: None,
                positioner: WindowPositioner::default(),
                lifecycle: Default::default(),
                close_requested: false,
                clipboard_events: Vec::new(),
                cursor: None,
                cursor_pending: false,
                cursor_animation: None,
                cursor_visible: true,
                surface_size,
                pending_surface_size: None,
                surface_position: PhysicalPosition::new(content_rect.left, content_rect.top),
                outer_size: nonzero_size_or(outer_size, surface_size),
                position: PhysicalPosition::new(window_rect.left, window_rect.top),
                // The display API may not be ready while `#[ability]` is still initializing.
                scale_factor: 1.0,
                focused: false,
                focus_emitted: false,
                visible,
                shown: true,
                independent: false,
                privacy_pending: false,
                deferred_tasks: None,
                deferred_dropped: false,
                deferred_minimized: false,
                host_materialized: true,
                theme: theme(app.config().color_mode),
                ime_capabilities: None,
                ime_generation: 0,
                ime_reattach_needed: false,
                ime_preedit_active: false,
                ime_config: ime_configuration(window::ImeHint::NONE, ImePurpose::Normal),
                pending_enter: None,
                title: String::new(),
                resizable: true,
                decorations: true,
                enabled_buttons: WindowButtons::all(),
                minimized: false,
                maximized: false,
                fullscreen: None,
                background_color: None,
                min_size: None,
                max_size: None,
                real_window_id: None,
                #[cfg(feature = "api-23")]
                cursor_grab: None,
                #[cfg(feature = "api-23")]
                cursor_grab_active: false,
                display_id: u64::try_from(app.config().display_id).ok(),
                display_dirty: false,
                redraw_pending: false,
                resize_settle: Default::default(),
                pointer_position: PhysicalPosition::default(),
                dragging: None,
                move_request: crate::plugins::window::WindowMoveSubscription::new(id),
                resize_increments: None,
                ime_edits: Vec::new(),
                native_ime_edits: false,
                ime_surrounding: None,
            }),
        }
    }

    fn enqueue_locked(
        &self,
        state: &mut WindowState,
        task: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        if let Some(tasks) = &mut state.deferred_tasks {
            tasks.push(Box::pin(task));
        } else {
            self.commands.push(task);
        }
    }

    fn enqueue(&self, task: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut state = self.lock();
        self.enqueue_locked(&mut state, task);
    }

    fn request_redraw(&self) {
        let mut state = self.lock();
        state.redraw_pending = true;
        if state.presentable() {
            self.frame.request_redraw();
        }
    }

    fn submit_cursor(
        self: &Arc<Self>,
        state: &mut WindowState,
        app: &OpenHarmonyApp,
        id: WindowId,
        cursor: Cursor,
    ) {
        if state.cursor.as_ref() == Some(&cursor) {
            return;
        }
        state.cursor = Some(cursor.clone());
        state.cursor_pending = true;
        let client = crate::plugins::window::WindowClient::new(app);
        let shared = self.clone();
        let id = id.into_raw() as i64;
        self.enqueue_locked(state, async move {
            {
                let state = shared.lock();
                if state.lifecycle.dropped_by_app
                    || state.lifecycle.closed
                    || state.cursor.as_ref() != Some(&cursor)
                {
                    return;
                }
            }
            let result = async {
                let client = client?;
                match &cursor {
                    Cursor::Icon(icon) => {
                        let style = crate::cursor::style(*icon);
                        #[cfg(feature = "api-23")]
                        if crate::features::ApiCapabilities::current().api23 {
                            let real_window_id =
                                shared.lock().real_window_id.filter(|&rid| rid > 0);
                            if let Some(real_id) = real_window_id {
                                if client
                                    .set_cursor_icon_sync(i64::from(real_id), style)
                                    .is_ok()
                                {
                                    return Ok(());
                                }
                            }
                        }
                        client.set_cursor_icon(id, style).await
                    }
                    Cursor::Custom(custom) => {
                        let image = &custom.0.cast_ref::<crate::cursor::ImageCursor>().unwrap().0;
                        client
                            .set_custom_cursor(crate::plugins::window::CustomCursorRequest {
                                window_id: id,
                                rgba: image.buffer().to_vec(),
                                width: u32::from(image.width()),
                                height: u32::from(image.height()),
                                hotspot_x: u32::from(image.hotspot_x()),
                                hotspot_y: u32::from(image.hotspot_y()),
                            })
                            .await
                    }
                }
            }
            .await;
            let mut state = shared.lock();
            if state.cursor.as_ref() == Some(&cursor) {
                state.cursor_pending = false;
                if let Err(error) = result {
                    state.cursor = None;
                    state.cursor_animation = None;
                    warn!("OHOS cursor: {error}");
                }
            }
        });
    }

    fn request_close(&self, wake: &crate::main_wake::MainWake) -> bool {
        let mut state = self.lock();
        if state.lifecycle.dropped_by_app || state.lifecycle.closed {
            return false;
        }
        state.close_requested = true;
        drop(state);
        wake.notify();
        true
    }

    fn request_size(self: &Arc<Self>, app: &OpenHarmonyApp, id: WindowId, size: PhysicalSize<u32>) {
        let mut state = self.lock();
        if !state.lifecycle.surface_available {
            // Only the content-to-outer conversion needs XComponent geometry.
            // Keep the latest request, without blocking show, close or other commands.
            state.pending_surface_size = Some(size);
            return;
        }
        let outer = state.outer_size;
        let surface = state.surface_size;
        drop(state);
        let width = size
            .width
            .saturating_add(outer.width.saturating_sub(surface.width));
        let height = size
            .height
            .saturating_add(outer.height.saturating_sub(surface.height));
        let client = crate::plugins::window::WindowClient::new(app);
        let state = self.clone();
        self.enqueue(async move {
            {
                let locked = state.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            let result = async {
                client?
                    .resize_window(id.into_raw() as i64, width.into(), height.into())
                    .await
            }
            .await;
            if let Err(error) = result {
                warn!("OHOS resize window: {error}");
            }
        });
    }

    fn submit_geometry(
        self: &Arc<Self>,
        app: &OpenHarmonyApp,
        id: WindowId,
        target: GeometryTarget,
    ) {
        {
            let state = self.lock();
            if !state.presentable() || !self.geometry.submit(target) {
                return;
            }
        }
        let shared = self.clone();
        let client = crate::plugins::window::WindowClient::new(app);
        let id = id.into_raw() as i64;
        self.enqueue(async move {
            {
                let locked = shared.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            while let Some(target) = shared.geometry.take() {
                let result = async {
                    let client = client.as_ref().map_err(|error| {
                        openharmony_ability::napi_ohos::Error::from_reason(error.to_string())
                    })?;
                    client
                        .move_window_to(id, target.position.x.into(), target.position.y.into())
                        .await?;
                    if let Some(size) = target.size {
                        let border = {
                            let state = shared.lock();
                            PhysicalSize::new(
                                state
                                    .outer_size
                                    .width
                                    .saturating_sub(state.surface_size.width),
                                state
                                    .outer_size
                                    .height
                                    .saturating_sub(state.surface_size.height),
                            )
                        };
                        client
                            .resize_window(
                                id,
                                i64::from(size.width) + i64::from(border.width),
                                i64::from(size.height) + i64::from(border.height),
                            )
                            .await?;
                    }
                    Ok::<_, openharmony_ability::napi_ohos::Error>(())
                }
                .await;
                if let Err(error) = result {
                    warn!("OHOS window geometry: {error}");
                }
            }
        });
    }

    /// Releases a held native cursor lock (focus loss, surface destruction) while remembering the
    /// application's request so it can be restored when the window regains focus.
    #[cfg(feature = "api-23")]
    fn release_cursor_grab(&self) {
        let real_id = {
            let mut state = self.lock();
            if !std::mem::take(&mut state.cursor_grab_active) {
                return;
            }
            state.real_window_id
        };
        if let Some(id) = real_id {
            if let Err(error) = ohos_window_manager_binding::Window::from_id(id).unlock_cursor() {
                warn!("OHOS release cursor grab: {error}");
            }
        }
    }

    #[cfg(not(feature = "api-23"))]
    fn release_cursor_grab(&self) {}

    #[cfg(feature = "api-23")]
    fn restore_cursor_grab(&self) {
        let (confined, id) = {
            let state = self.lock();
            if state.cursor_grab_active || !state.presentable() {
                return;
            }
            match (state.cursor_grab, state.real_window_id) {
                (Some(confined), Some(id)) => (confined, id),
                _ => return,
            }
        };
        match ohos_window_manager_binding::Window::from_id(id).lock_cursor(confined) {
            Ok(_) => self.lock().cursor_grab_active = true,
            Err(error) => warn!("OHOS restore cursor grab: {error}"),
        }
    }

    #[cfg(not(feature = "api-23"))]
    fn restore_cursor_grab(&self) {}

    fn sync_active(&self, state: &WindowState) {
        let active = state.presentable();
        self.frame.set_active(active);
        if active && state.redraw_pending {
            self.frame.request_redraw();
        }
    }

    fn lock(&self) -> MutexGuard<'_, WindowState> {
        self.inner.lock().unwrap()
    }
}

impl WindowState {
    fn content_origin(&self) -> PhysicalPosition<i32> {
        placement::absolute(self.position, self.surface_position)
    }

    fn parent_origin(&self) -> PhysicalPosition<i32> {
        self.parent
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .map(|root| root.lock().content_origin())
            .unwrap_or_default()
    }

    fn invalidate_cursor(&mut self) {
        self.cursor = None;
        self.cursor_pending = false;
    }

    fn presentable(&self) -> bool {
        self.lifecycle.surface_available
            && !self.occluded()
            && !self.privacy_pending
            && !self.lifecycle.closed
            && !self.lifecycle.dropped_by_app
    }

    fn occluded(&self) -> bool {
        !self.visible || !self.shown || self.minimized
    }

    fn update_preedit(&mut self, active: bool) -> bool {
        self.pending_enter = None;
        std::mem::replace(&mut self.ime_preedit_active, active)
    }

    fn ime_enabled(&self) -> bool {
        self.ime_capabilities.is_some() && !self.lifecycle.closed && !self.lifecycle.dropped_by_app
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct PlatformSpecificEventLoopAttributes {
    pub openharmony_app: Option<OpenHarmonyApp>,
}

impl PlatformSpecificEventLoopAttributes {
    pub fn new(openharmony_app: OpenHarmonyApp) -> Self {
        Self {
            openharmony_app: Some(openharmony_app),
        }
    }
}

impl EventLoop {
    pub fn new(attributes: &PlatformSpecificEventLoopAttributes) -> Result<Self, EventLoopError> {
        let openharmony_app = attributes.openharmony_app.clone().expect(
            "An `OpenHarmonyApp` as passed to lib is required to create an `EventLoop` on \
             OpenHarmony or HarmonyNext",
        );
        Self::from_openharmony_app(openharmony_app)
    }

    pub fn from_openharmony_app(openharmony_app: OpenHarmonyApp) -> Result<Self, EventLoopError> {
        // ArkUI's post-IME stream provides the system-translated character and
        // held modifiers; raw XComponent key codes lose Shift and keyboard layouts.
        if let Err(error) =
            openharmony_app.set_keyboard_input_delivery(KeyboardInputDelivery::ArkUi)
        {
            warn!("ArkUI keyboard input unavailable; using raw key codes: {error}");
        }

        crate::plugins::register_enabled(&openharmony_app).map_err(|error| {
            EventLoopError::Os(OsError::new(
                line!(),
                file!(),
                std::io::Error::other(error.reason.clone()),
            ))
        })?;

        if EVENT_LOOP_CREATED.swap(true, Ordering::AcqRel) {
            return Err(EventLoopError::RecreationAttempt);
        }

        Ok(Self::from_app(openharmony_app))
    }

    fn from_app(openharmony_app: OpenHarmonyApp) -> Self {
        let event_loop_proxy = Arc::new(EventLoopProxy::new(openharmony_app.clone()));
        let shared = Arc::new(SharedWindowState::new(&openharmony_app, 0, true));
        let main_wake = crate::frame::main_wake(&openharmony_app);
        let timer_wake = main_wake.clone();

        Self {
            qos: Default::default(),
            timer: crate::timer::Timer::new(move || timer_wake.notify()),
            window_target: ActiveEventLoop {
                app: openharmony_app.clone(),
                main_wake,
                visible: Cell::new(true),
                control_flow: Cell::new(ControlFlow::default()),
                exit: Cell::new(false),
                event_loop_proxy,
                drag_drop: Default::default(),
                device_events: Cell::default(),
                clipboard: RefCell::default(),
                windows: Mutex::new(HashMap::from([(GLOBAL_WINDOW, shared.clone())])),
                root_claimed: Arc::new(AtomicBool::new(false)),
                close_handlers: Default::default(),
                shared,
            },
            openharmony_app,
            loop_running: false,
            surface_available: false,
            resumed: false,
            current_window: GLOBAL_WINDOW,
            input: InputState::default(),
            input_states: HashMap::new(),
            wait_started: Instant::now(),
        }
    }

    pub fn window_target(&self) -> &dyn RootActiveEventLoop {
        &self.window_target
    }

    fn device_event(
        &self,
        app: &mut dyn ApplicationHandler,
        id: Option<DeviceId>,
        event: event::DeviceEvent,
    ) {
        if allows_device_events(
            self.window_target.device_events.get(),
            self.window_target.shared.lock().focused,
        ) {
            app.device_event(&self.window_target, id, event);
        }
    }

    // Only physical input goes here. IME edits may synthesize window keys.
    fn raw_key(
        &self,
        app: &mut dyn ApplicationHandler,
        id: Option<DeviceId>,
        code: Keycode,
        state: ElementState,
    ) {
        self.device_event(
            app,
            id,
            event::DeviceEvent::Key(event::RawKeyEvent {
                physical_key: keycodes::to_physical_key(code),
                state,
            }),
        );
    }

    fn handle_input_event(&mut self, event: &InputEvent, app: &mut dyn ApplicationHandler) {
        match event {
            InputEvent::XComponent(event) => match event {
                XComponentInputEvent::Touch(motion_event) => {
                    self.handle_touch_event(motion_event, app);
                }
                XComponentInputEvent::Mouse(mouse_event) => {
                    self.handle_mouse_event(mouse_event, app);
                }
                XComponentInputEvent::Hover(hovered) => {
                    if !hovered {
                        self.window_target.shared.lock().invalidate_cursor();
                    }
                    if !hovered && self.input.mouse_inside {
                        self.input.mouse_inside = false;
                        let device_id = self.input.mouse_device_id.take();
                        app.window_event(
                            &self.window_target,
                            self.current_window,
                            event::WindowEvent::PointerLeft {
                                device_id,
                                primary: true,
                                position: None,
                                kind: PointerKind::Mouse,
                            },
                        );
                    }
                }
                XComponentInputEvent::Key(key) => {
                    let state = match key.action {
                        Action::Down => ElementState::Pressed,
                        Action::Up => ElementState::Released,
                        Action::Unknown => return,
                    };
                    let id = Some(DeviceId::from_raw(key.device_id));
                    self.raw_key(app, id, key.code, state);
                    self.emit_key_event(key.code, state, id, app);
                }
            },
            InputEvent::ArkUi(event) => self.handle_arkui_input_event(event, app),
            InputEvent::Ime(data) => {
                // IME callbacks can already be queued when the client detaches.
                if !self.window_target.shared.lock().ime_enabled() {
                    return;
                }
                match data {
                    ImeEvent::TextInputEvent(s) => {
                        self.window_target.shared.lock().update_preedit(false);
                        app.window_event(
                            &self.window_target,
                            self.current_window,
                            event::WindowEvent::Ime(Ime::Commit(s.text.clone())),
                        );
                    }
                    ImeEvent::BackspaceEvent(count) | ImeEvent::DeleteForwardEvent(count) => {
                        self.handle_ime_deletion(
                            matches!(data, ImeEvent::BackspaceEvent(_)),
                            (*count).max(0) as usize,
                            app,
                        );
                    }
                    ImeEvent::PreviewTextEvent { text, .. } => {
                        self.window_target
                            .shared
                            .lock()
                            .update_preedit(!text.is_empty());
                        app.window_event(
                            &self.window_target,
                            self.current_window,
                            event::WindowEvent::Ime(Ime::Preedit(
                                text.clone(),
                                Some((text.len(), text.len())),
                            )),
                        );
                    }
                    ImeEvent::FinishPreviewEvent => {
                        self.window_target.shared.lock().update_preedit(false);
                        app.window_event(
                            &self.window_target,
                            self.current_window,
                            event::WindowEvent::Ime(Ime::Preedit(String::new(), None)),
                        );
                    }
                    ImeEvent::MoveCursorEvent(direction) => {
                        use openharmony_ability::ime::Direction;
                        let key = match direction {
                            Direction::Left => Some(Keycode::DpadLeft),
                            Direction::Right => Some(Keycode::DpadRight),
                            Direction::Up => Some(Keycode::DpadUp),
                            Direction::Down => Some(Keycode::DpadDown),
                            Direction::None => None,
                        };
                        if let Some(key) = key {
                            self.emit_ime_key(key, app);
                        }
                    }
                    ImeEvent::ExtendActionEvent(action) => {
                        use openharmony_ability::ime::Action;
                        let key = match action {
                            Action::Copy => Keycode::Copy,
                            Action::Cut => Keycode::Cut,
                            Action::Paste => Keycode::Paste,
                            Action::SelectAll => Keycode::A,
                        };
                        let select_all = matches!(action, Action::SelectAll);
                        let modifiers = self.input.modifiers;
                        if select_all {
                            self.input.modifiers.insert(ModifiersState::CONTROL);
                            app.window_event(
                                &self.window_target,
                                self.current_window,
                                event::WindowEvent::ModifiersChanged(Modifiers::new(
                                    self.input.modifiers,
                                    self.input.modifier_keys,
                                )),
                            );
                        }
                        self.emit_ime_key(key, app);
                        if select_all {
                            self.input.modifiers = modifiers;
                            app.window_event(
                                &self.window_target,
                                self.current_window,
                                event::WindowEvent::ModifiersChanged(Modifiers::new(
                                    self.input.modifiers,
                                    self.input.modifier_keys,
                                )),
                            );
                        }
                    }
                    ImeEvent::SelectionEvent { start, end } => {
                        let mut state = self.window_target.shared.lock();
                        if !state.native_ime_edits {
                            // winit has no portable selection event.
                            trace!("Ignoring an OHOS IME selection without a native edit consumer");
                            return;
                        }
                        state.ime_edits.push(crate::ImeEdit::Selection {
                            start: (*start).max(0) as usize,
                            end: (*end).max(0) as usize,
                        });
                        drop(state);
                        app.window_event(
                            &self.window_target,
                            self.current_window,
                            event::WindowEvent::Ime(Ime::Enabled),
                        );
                    }
                    ImeEvent::EnterEvent(_) => {
                        self.window_target.shared.lock().pending_enter = None;
                        self.emit_ime_key(Keycode::Enter, app);
                    }
                    ImeEvent::ImeStatusEvent(status) => match status {
                        KeyboardStatus::Hide => {
                            let had_preedit = {
                                let mut state = self.window_target.shared.lock();
                                let had_preedit = state.update_preedit(false);
                                if state.ime_capabilities.is_some() {
                                    state.ime_reattach_needed = true;
                                }
                                had_preedit
                            };
                            if had_preedit {
                                app.window_event(
                                    &self.window_target,
                                    self.current_window,
                                    event::WindowEvent::Ime(Ime::Preedit(String::new(), None)),
                                );
                            }
                            app.window_event(
                                &self.window_target,
                                self.current_window,
                                event::WindowEvent::Ime(Ime::Disabled),
                            );
                        }
                        KeyboardStatus::Show => {
                            self.window_target.shared.lock().ime_reattach_needed = false;
                            app.window_event(
                                &self.window_target,
                                self.current_window,
                                event::WindowEvent::Ime(Ime::Enabled),
                            );
                        }
                        KeyboardStatus::None => trace!("Ignoring an empty OHOS IME status event"),
                    },
                }
            }
        }
    }

    fn handle_arkui_input_event(
        &mut self,
        event: &ArkUiInputEvent,
        app: &mut dyn ApplicationHandler,
    ) {
        match event {
            ArkUiInputEvent::FocusChanged(focused) => {
                // An XComponent can gain node focus on touch even when the OS
                // keeps keyboard focus on a non-activating popup's parent.
                let inactive = self
                    .window_target
                    .shared
                    .lock()
                    .popup
                    .as_ref()
                    .is_some_and(|p| !p.active);
                if !inactive {
                    self.update_focus(*focused, app);
                }
            }
            ArkUiInputEvent::Key(key) => {
                key.response.consume();
                let state = match key.action {
                    Action::Down => ElementState::Pressed,
                    Action::Up => ElementState::Released,
                    Action::Unknown => return,
                };
                let device_id = DeviceId::from_raw(key.device_id);
                self.raw_key(app, Some(device_id), key.code, state);
                let repeat = self.sync_key_modifiers(key, state, app);
                if state.is_pressed() && !key.ime_consumed {
                    let window_id = self.current_window.into_raw() as i64;
                    let should_reattach = {
                        let state = self.window_target.shared.lock();
                        state.ime_enabled() && state.focused && state.ime_reattach_needed
                    };
                    if should_reattach && self.openharmony_app.is_text_input_ready_for(window_id) {
                        let attached = self.window_target.shared.show_ime(
                            &self.openharmony_app,
                            window_id,
                            "on key input",
                        );
                        self.window_target.shared.lock().ime_reattach_needed = !attached;
                    }
                }

                // Phones can consume just Enter-up and desktops just Enter-down.
                // Wait for the matching transition before forwarding plain Enter.
                if matches!(key.code, Keycode::Enter | Keycode::NumpadEnter) {
                    let mut editor = self.window_target.shared.lock();
                    let enter = (device_id, key.code);
                    if state.is_pressed()
                        && !key.ime_consumed
                        && !repeat
                        && self.input.modifiers.is_empty()
                        && editor.ime_enabled()
                        && !editor.ime_reattach_needed
                    {
                        editor.pending_enter = Some(enter);
                        return;
                    }
                    if editor.pending_enter == Some(enter) {
                        editor.pending_enter = None;
                        drop(editor);
                        if !key.ime_consumed {
                            self.emit_key_event_with_unicode(
                                key.code,
                                ElementState::Pressed,
                                Some(device_id),
                                false,
                                None,
                                app,
                            );
                        }
                    }
                }

                // Only balance presses actually delivered to the application.
                let deliver = match state {
                    ElementState::Pressed => !key.ime_consumed,
                    ElementState::Released => self
                        .input
                        .delivered_keys
                        .iter()
                        .any(|(code, _)| *code == key.code),
                };
                if !deliver {
                    return;
                }
                self.emit_key_event_with_unicode(
                    key.code,
                    state,
                    Some(device_id),
                    repeat,
                    char::from_u32(key.unicode).filter(|ch| !ch.is_control()),
                    app,
                );
            }
            ArkUiInputEvent::Drag(drag) => {
                let offset = self.window_target.shared.lock().surface_position;
                let events = self.window_target.drag_drop.lock().unwrap().event(
                    self.current_window,
                    drag,
                    offset,
                );
                for event in events {
                    let finished = matches!(event, event::WindowEvent::DragDropped { .. });
                    app.window_event(&self.window_target, self.current_window, event);
                    if finished {
                        self.window_target
                            .drag_drop
                            .lock()
                            .unwrap()
                            .finish(self.current_window);
                    }
                }
            }
            ArkUiInputEvent::Axis(event) => {
                let discrete_mouse_wheel = event.scroll_step != 0
                    || (event.pinch_scale.is_none()
                        && event.phase.is_none()
                        && (event.pointer.tool_type == UIInputToolType::Mouse
                            || (event.pointer.source_type == UIInputSourceType::Mouse
                                && !matches!(
                                    event.pointer.tool_type,
                                    UIInputToolType::Touchpad | UIInputToolType::Finger
                                ))));
                // A wheel notch arrives as a complete Down/Move/Up sequence in one
                // frame. It is a discrete scroll, not a touchpad gesture. In egui,
                // a gesture End would clear the deltas queued in that same frame.
                if discrete_mouse_wheel && event.pointer.action != UIInputAction::Move {
                    return;
                }
                let phase = if discrete_mouse_wheel {
                    TouchPhase::Moved
                } else {
                    event
                        .phase
                        .map(touch_phase_from_gesture)
                        .unwrap_or_else(|| touch_phase_from_arkui(event.pointer.action))
                };
                let device_id = pointer_device_id(&event.pointer);
                if discrete_mouse_wheel && device_id.is_some() {
                    self.input.mouse_device_id = device_id;
                }
                let position =
                    PhysicalPosition::new(f64::from(event.pointer.x), f64::from(event.pointer.y));
                self.input.last_mouse_position = position;
                self.ensure_mouse_entered(device_id, position, app);
                app.window_event(
                    &self.window_target,
                    self.current_window,
                    event::WindowEvent::PointerMoved {
                        device_id,
                        position,
                        primary: true,
                        source: PointerSource::Mouse,
                    },
                );
                if let Some(scale) = event.pinch_scale {
                    let delta = crate::pointer::axis_pinch_delta(
                        &mut self.input.axis_pinch_scale,
                        scale,
                        phase,
                    );
                    app.window_event(
                        &self.window_target,
                        self.current_window,
                        event::WindowEvent::PinchGesture {
                            device_id,
                            delta,
                            phase,
                        },
                    );
                }
                if event.pinch_scale.is_none() || event.delta_x != 0.0 || event.delta_y != 0.0 {
                    // OHOS wheel values are degrees (15 per notch); touchpads use pixels.
                    // Positive OHOS values scroll down/right, opposite winit's convention.
                    let delta = if discrete_mouse_wheel {
                        MouseScrollDelta::LineDelta(
                            (-event.delta_x / 15.0) as f32,
                            (-event.delta_y / 15.0) as f32,
                        )
                    } else {
                        MouseScrollDelta::PixelDelta(PhysicalPosition::new(
                            -event.delta_x,
                            -event.delta_y,
                        ))
                    };
                    if event.delta_x != 0.0 || event.delta_y != 0.0 {
                        self.device_event(app, device_id, event::DeviceEvent::MouseWheel { delta });
                    }
                    app.window_event(
                        &self.window_target,
                        self.current_window,
                        event::WindowEvent::MouseWheel {
                            device_id,
                            delta,
                            phase,
                            source: if discrete_mouse_wheel {
                                ScrollSource::Wheel
                            } else {
                                match event.pointer.tool_type {
                                    UIInputToolType::Mouse => ScrollSource::Wheel,
                                    UIInputToolType::Touchpad | UIInputToolType::Finger => {
                                        ScrollSource::Finger
                                    }
                                    _ => ScrollSource::Unknown,
                                }
                            },
                        },
                    );
                }
            }
            ArkUiInputEvent::Gesture(GestureEvent::Tap(event)) => {
                if self.openharmony_app.touch_input_delivery()
                    != openharmony_ability::TouchInputDelivery::ArkUiGestures
                {
                    trace!("Ignoring OHOS Tap alongside raw touch delivery");
                    return;
                }
                crate::drag_drop::set_pointer(self.current_window, event.pointer.pointer_id);
                let finger_id = event.pointer.pointer_id.unwrap_or(0);
                let device_id = pointer_device_id(&event.pointer);
                self.emit_touch_point(
                    TouchEvent::Down,
                    finger_id,
                    event.pointer.x,
                    event.pointer.y,
                    0.0,
                    None,
                    device_id,
                    app,
                );
                self.emit_touch_point(
                    TouchEvent::Up,
                    finger_id,
                    event.pointer.x,
                    event.pointer.y,
                    0.0,
                    None,
                    device_id,
                    app,
                );
            }
            ArkUiInputEvent::Gesture(GestureEvent::DoubleTap(event)) => {
                crate::drag_drop::set_pointer(self.current_window, event.pointer.pointer_id);
                app.window_event(
                    &self.window_target,
                    self.current_window,
                    event::WindowEvent::DoubleTapGesture {
                        device_id: pointer_device_id(&event.pointer),
                    },
                );
            }
            ArkUiInputEvent::Gesture(GestureEvent::LongPress(event)) => {
                crate::drag_drop::set_pointer(self.current_window, event.pointer.pointer_id);
                app.window_event(
                    &self.window_target,
                    self.current_window,
                    event::WindowEvent::HoldGesture {
                        device_id: pointer_device_id(&event.pointer),
                        phase: touch_phase_from_gesture(event.phase),
                    },
                );
            }
            ArkUiInputEvent::Gesture(GestureEvent::Pan(event)) => {
                crate::drag_drop::set_pointer(self.current_window, event.pointer.pointer_id);
                app.window_event(
                    &self.window_target,
                    self.current_window,
                    event::WindowEvent::PanGesture {
                        device_id: pointer_device_id(&event.pointer),
                        delta: PhysicalPosition::new(event.delta_x, event.delta_y),
                        phase: touch_phase_from_gesture(event.phase),
                    },
                );
            }
            ArkUiInputEvent::Gesture(GestureEvent::Pinch(event)) => {
                crate::drag_drop::set_pointer(self.current_window, event.pointer.pointer_id);
                app.window_event(
                    &self.window_target,
                    self.current_window,
                    event::WindowEvent::PinchGesture {
                        device_id: pointer_device_id(&event.pointer),
                        delta: f64::from(event.delta_scale),
                        phase: touch_phase_from_gesture(event.phase),
                    },
                );
            }
            ArkUiInputEvent::Gesture(GestureEvent::Rotation(event)) => {
                crate::drag_drop::set_pointer(self.current_window, event.pointer.pointer_id);
                app.window_event(
                    &self.window_target,
                    self.current_window,
                    event::WindowEvent::RotationGesture {
                        device_id: pointer_device_id(&event.pointer),
                        delta: crate::pointer::rotation_delta_degrees(event.delta_angle),
                        phase: touch_phase_from_gesture(event.phase),
                    },
                );
            }
            ArkUiInputEvent::Gesture(GestureEvent::Swipe(_)) => {
                // Winit has no swipe event. Ability emits the pan stream for the same gesture,
                // which preserves its motion without inventing a second synthetic event.
                trace!("Ignoring an OHOS swipe event after its pan stream");
            }
            ArkUiInputEvent::Gesture(_) => {}
        }
    }

    fn handle_pen_event(
        &mut self,
        device_id: Option<DeviceId>,
        position: PhysicalPosition<f64>,
        action: UIInputAction,
        kind: event::TabletToolKind,
        data: event::TabletToolData,
        app: &mut dyn ApplicationHandler,
    ) {
        use event::TabletToolButton;
        if action == UIInputAction::Cancel {
            self.cancel_window_drag();
            app.window_event(
                &self.window_target,
                self.current_window,
                event::WindowEvent::PointerLeft {
                    device_id,
                    primary: true,
                    position: Some(position),
                    kind: PointerKind::TabletTool(kind),
                },
            );
            return;
        }
        self.update_window_drag(position, action == UIInputAction::Up);
        if action == UIInputAction::Down {
            app.window_event(
                &self.window_target,
                self.current_window,
                event::WindowEvent::PointerEntered {
                    device_id,
                    primary: true,
                    position,
                    kind: PointerKind::TabletTool(kind),
                },
            );
        }
        app.window_event(
            &self.window_target,
            self.current_window,
            event::WindowEvent::PointerMoved {
                device_id,
                primary: true,
                position,
                source: PointerSource::TabletTool {
                    kind,
                    data: data.clone(),
                },
            },
        );
        if matches!(action, UIInputAction::Down | UIInputAction::Up) {
            app.window_event(
                &self.window_target,
                self.current_window,
                event::WindowEvent::PointerButton {
                    device_id,
                    primary: true,
                    position,
                    state: if action == UIInputAction::Down {
                        ElementState::Pressed
                    } else {
                        ElementState::Released
                    },
                    button: ButtonSource::TabletTool {
                        kind,
                        button: TabletToolButton::Contact,
                        data,
                    },
                    is_macos_activation_click: false,
                },
            );
        }
        if action == UIInputAction::Up {
            app.window_event(
                &self.window_target,
                self.current_window,
                event::WindowEvent::PointerLeft {
                    device_id,
                    primary: true,
                    position: Some(position),
                    kind: PointerKind::TabletTool(kind),
                },
            );
        }
    }

    fn handle_touch_event(
        &mut self,
        motion_event: &TouchInputData,
        app: &mut dyn ApplicationHandler,
    ) {
        crate::drag_drop::set_pointer(self.current_window, Some(motion_event.id));
        let device_id = Some(DeviceId::from_raw(motion_event.device_id));
        match motion_event.event_type {
            TouchEvent::Move | TouchEvent::Cancel => {
                if motion_event.touch_points.is_empty() {
                    self.emit_touch_point(
                        motion_event.event_type,
                        motion_event.id,
                        motion_event.x,
                        motion_event.y,
                        motion_event.force,
                        motion_event.stylus,
                        device_id,
                        app,
                    );
                } else {
                    for point in &motion_event.touch_points {
                        self.emit_touch_data(motion_event, point, device_id, app);
                    }
                }
            }
            TouchEvent::Down | TouchEvent::Up => {
                if let Some(point) = motion_event
                    .touch_points
                    .iter()
                    .find(|point| point.id == motion_event.id)
                {
                    self.emit_touch_data(motion_event, point, device_id, app);
                } else {
                    self.emit_touch_point(
                        motion_event.event_type,
                        motion_event.id,
                        motion_event.x,
                        motion_event.y,
                        motion_event.force,
                        motion_event.stylus,
                        device_id,
                        app,
                    );
                }
            }
            TouchEvent::Unknown => trace!("Ignoring an OHOS touch event with unknown action"),
        }
    }

    fn emit_touch_data(
        &mut self,
        event: &TouchInputData,
        point: &TouchPointData,
        device_id: Option<DeviceId>,
        app: &mut dyn ApplicationHandler,
    ) {
        use event::TabletToolKind;
        use openharmony_ability::xcomponent::TouchPointTool;
        crate::drag_drop::set_pointer(self.current_window, Some(point.id));
        let stylus = event.stylus.filter(|_| point.id == event.id);
        let kind = match point.event_tool_type {
            TouchPointTool::Pen => Some(TabletToolKind::Pen),
            TouchPointTool::Rubber => Some(TabletToolKind::Eraser),
            TouchPointTool::Brush => Some(TabletToolKind::Brush),
            TouchPointTool::Pencil => Some(TabletToolKind::Pencil),
            TouchPointTool::Airbrush => Some(TabletToolKind::Airbrush),
            TouchPointTool::Lens => Some(TabletToolKind::Lens),
            TouchPointTool::Unknown => stylus.map(|_| TabletToolKind::Pen),
            TouchPointTool::Finger | TouchPointTool::Mouse => None,
        };
        if let Some(kind) = kind {
            let mut data = stylus.map(crate::stylus::tablet_data).unwrap_or_default();
            if point.force.is_finite() {
                data.force = Some(Force::Normalized(normalized_force(point.force)));
            }
            if let Some((x, y)) = point
                .tilt_x
                .zip(point.tilt_y)
                .filter(|(x, y)| x.is_finite() && y.is_finite())
            {
                data.tilt = Some(event::TabletToolTilt {
                    x: x.round().clamp(-90.0, 90.0) as i8,
                    y: y.round().clamp(-90.0, 90.0) as i8,
                });
            }
            let action = match event.event_type {
                TouchEvent::Down => UIInputAction::Down,
                TouchEvent::Up => UIInputAction::Up,
                TouchEvent::Cancel => UIInputAction::Cancel,
                _ => UIInputAction::Move,
            };
            self.handle_pen_event(
                device_id,
                PhysicalPosition::new(f64::from(point.x), f64::from(point.y)),
                action,
                kind,
                data,
                app,
            );
            return;
        }
        self.emit_touch_point(
            event.event_type,
            point.id,
            point.x,
            point.y,
            point.force,
            None,
            device_id,
            app,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_touch_point(
        &mut self,
        action: TouchEvent,
        raw_finger_id: i32,
        x: f32,
        y: f32,
        raw_force: f32,
        stylus: Option<openharmony_ability::StylusInputData>,
        device_id: Option<DeviceId>,
        app: &mut dyn ApplicationHandler,
    ) {
        crate::drag_drop::set_pointer(self.current_window, Some(raw_finger_id));
        if let Some(pen) = stylus {
            let action = match action {
                TouchEvent::Down => UIInputAction::Down,
                TouchEvent::Up => UIInputAction::Up,
                TouchEvent::Cancel => UIInputAction::Cancel,
                _ => UIInputAction::Move,
            };
            self.handle_pen_event(
                device_id,
                PhysicalPosition::new(f64::from(x), f64::from(y)),
                action,
                event::TabletToolKind::Pen,
                crate::stylus::tablet_data(pen),
                app,
            );
            return;
        }
        let finger_id = FingerId::from_raw(usize::try_from(raw_finger_id).unwrap_or(0));
        if action == TouchEvent::Cancel {
            self.cancel_window_drag();
        } else {
            self.update_window_drag(
                PhysicalPosition::new(x as f64, y as f64),
                action == TouchEvent::Up,
            );
        }
        let position = PhysicalPosition::new(x as f64, y as f64);
        let force = Some(Force::Normalized(normalized_force(raw_force)));
        let kind = PointerKind::Touch(finger_id);
        let source = PointerSource::Touch { finger_id, force };
        let button = ButtonSource::Touch { finger_id, force };

        match action {
            TouchEvent::Down => {
                let first_contact = self.input.pressed_fingers.is_empty();
                let newly_pressed = self
                    .input
                    .pressed_fingers
                    .insert(
                        raw_finger_id,
                        ActiveFinger {
                            device_id,
                            position,
                        },
                    )
                    .is_none();
                if first_contact {
                    self.input.primary_pointer = Some(finger_id);
                }
                let primary = self.input.primary_pointer == Some(finger_id);
                if newly_pressed {
                    app.window_event(
                        &self.window_target,
                        self.current_window,
                        event::WindowEvent::PointerEntered {
                            device_id,
                            primary,
                            position,
                            kind,
                        },
                    );
                }
                app.window_event(
                    &self.window_target,
                    self.current_window,
                    event::WindowEvent::PointerButton {
                        device_id,
                        primary,
                        state: ElementState::Pressed,
                        position,
                        button,
                        is_macos_activation_click: false,
                    },
                );
            }
            TouchEvent::Move => {
                if let Some(finger) = self.input.pressed_fingers.get_mut(&raw_finger_id) {
                    *finger = ActiveFinger {
                        device_id,
                        position,
                    };
                }
                app.window_event(
                    &self.window_target,
                    self.current_window,
                    event::WindowEvent::PointerMoved {
                        device_id,
                        primary: self.input.primary_pointer == Some(finger_id),
                        position,
                        source,
                    },
                );
            }
            TouchEvent::Up | TouchEvent::Cancel => {
                let primary = self.input.primary_pointer == Some(finger_id);
                self.input.pressed_fingers.remove(&raw_finger_id);
                if matches!(action, TouchEvent::Up) {
                    app.window_event(
                        &self.window_target,
                        self.current_window,
                        event::WindowEvent::PointerButton {
                            device_id,
                            primary,
                            state: ElementState::Released,
                            position,
                            button,
                            is_macos_activation_click: false,
                        },
                    );
                }
                app.window_event(
                    &self.window_target,
                    self.current_window,
                    event::WindowEvent::PointerLeft {
                        device_id,
                        primary,
                        position: Some(position),
                        kind,
                    },
                );
                if primary {
                    self.input.primary_pointer = None;
                }
            }
            TouchEvent::Unknown => {}
        }
    }

    fn current_window_state(&self) -> Option<Arc<SharedWindowState>> {
        if self.current_window == GLOBAL_WINDOW {
            Some(self.window_target.shared.clone())
        } else {
            self.window_target
                .windows
                .lock()
                .unwrap()
                .get(&self.current_window)
                .cloned()
        }
    }

    fn cancel_window_drag(&self) {
        let Some(shared) = self.current_window_state() else {
            return;
        };
        {
            let mut state = shared.lock();
            state.dragging = None;
            state.move_request.cancel();
        }
        shared.geometry.cancel();
    }

    fn update_window_drag(&self, position: PhysicalPosition<f64>, released: bool) {
        let Some(shared) = self.current_window_state() else {
            return;
        };
        let mut state = shared.lock();
        state.pointer_position = position;
        let Some(drag) = state.dragging else {
            state.move_request.cancel();
            return;
        };
        let screen = PhysicalPosition::new(
            position.x + f64::from(state.position.x),
            position.y + f64::from(state.position.y),
        );
        let dx = (screen.x - drag.pointer.x) as i32;
        let dy = (screen.y - drag.pointer.y) as i32;
        if drag.direction.is_none() {
            if openharmony_ability::sdk_api_version() >= 14 && !state.move_request.is_pending() {
                state.dragging = None;
                return;
            }
            if state.maximized || state.fullscreen.is_some() {
                if released {
                    state.move_request.cancel();
                    state.dragging = None;
                }
                return;
            }
        }
        if dx != 0 || dy != 0 {
            if let Some(d) = state.dragging.as_mut() {
                d.moved = true;
            }
        }
        let moved = drag.moved || dx != 0 || dy != 0;
        if !moved {
            if released {
                state.move_request.cancel();
                state.dragging = None;
            }
            return;
        }
        let mut origin = drag.position;
        let mut size = drag.size;
        let resize = drag.direction;
        if let Some(direction) = resize {
            use ResizeDirection::*;
            let west = matches!(direction, West | NorthWest | SouthWest);
            let east = matches!(direction, East | NorthEast | SouthEast);
            let north = matches!(direction, North | NorthEast | NorthWest);
            let south = matches!(direction, South | SouthEast | SouthWest);
            let min = state.min_size.unwrap_or(PhysicalSize::new(1, 1));
            let max = state
                .max_size
                .unwrap_or(PhysicalSize::new(u32::MAX, u32::MAX));
            if west || east {
                size.width = (i64::from(drag.size.width)
                    + if west { -i64::from(dx) } else { i64::from(dx) })
                .clamp(
                    i64::from(min.width.max(1)),
                    i64::from(max.width.max(min.width).max(1)),
                ) as u32;
            }
            if north || south {
                size.height = (i64::from(drag.size.height)
                    + if north { -i64::from(dy) } else { i64::from(dy) })
                .clamp(
                    i64::from(min.height.max(1)),
                    i64::from(max.height.max(min.height).max(1)),
                ) as u32;
            }
            if let Some(increments) = state.resize_increments {
                if (west || east) && increments.width > 0 {
                    size.width = (size.width - size.width % increments.width).max(min.width.max(1));
                }
                if (north || south) && increments.height > 0 {
                    size.height =
                        (size.height - size.height % increments.height).max(min.height.max(1));
                }
            }
            if west {
                origin.x += drag.size.width as i32 - size.width as i32;
            }
            if north {
                origin.y += drag.size.height as i32 - size.height as i32;
            }
        } else {
            origin.x += dx;
            origin.y += dy;
        }
        drop(state);
        shared.submit_geometry(
            &self.openharmony_app,
            self.current_window,
            GeometryTarget {
                position: origin,
                size: resize.map(|_| size),
            },
        );
        if released {
            // Keep the last target even when an earlier move is still in flight.
            let mut state = shared.lock();
            state.dragging = None;
            state.move_request.cancel();
        }
    }

    fn handle_mouse_event(
        &mut self,
        mouse_event: &MouseInputData,
        app: &mut dyn ApplicationHandler,
    ) {
        crate::drag_drop::set_pointer(self.current_window, mouse_event.pointer_id);
        let matched_device_id = crate::pointer::device_id(mouse_event.device_id);
        if matched_device_id.is_some() {
            self.input.mouse_device_id = matched_device_id;
        }
        let device_id = matched_device_id.or(self.input.mouse_device_id);
        let position = PhysicalPosition::new(mouse_event.x as f64, mouse_event.y as f64);
        self.input.last_mouse_position = position;
        if mouse_event.action == OhosMouseAction::Move && mouse_event.buttons_pressed == Some(false)
        {
            if let Some(shared) = self.current_window_state() {
                shared.lock().pointer_position = position;
            }
            if self.input.pressed_fingers.is_empty()
                && (!self.input.pressed_mouse_buttons.is_empty()
                    || self
                        .current_window_state()
                        .is_some_and(|shared| shared.lock().dragging.is_some()))
            {
                self.cancel_window_drag();
            }
            self.ensure_mouse_entered(device_id, position, app);
            for button in std::mem::take(&mut self.input.pressed_mouse_buttons) {
                self.mouse_button(app, button, ElementState::Released, position, device_id);
            }
        } else {
            if mouse_event.action == OhosMouseAction::Cancel {
                if self.input.pressed_fingers.is_empty() {
                    self.cancel_window_drag();
                }
            } else if self.input.pressed_fingers.is_empty() {
                self.update_window_drag(position, mouse_event.action == OhosMouseAction::Release);
            } else if let Some(shared) = self.current_window_state() {
                shared.lock().pointer_position = position;
            }

            match mouse_event.action {
                OhosMouseAction::Press | OhosMouseAction::Release | OhosMouseAction::Move => {
                    self.ensure_mouse_entered(device_id, position, app);
                }
                _ => {}
            }
        }

        match mouse_event.action {
            OhosMouseAction::Move => {
                if let Some((raw_dev, motion)) = mouse_motion(mouse_event) {
                    self.device_event(app, raw_dev.or(device_id), motion);
                }
                app.window_event(
                    &self.window_target,
                    self.current_window,
                    event::WindowEvent::PointerMoved {
                        device_id,
                        position,
                        primary: true,
                        source: PointerSource::Mouse,
                    },
                );
            }
            OhosMouseAction::Press | OhosMouseAction::Release => {
                let button = mouse_event.button;
                let buttons = &mut self.input.pressed_mouse_buttons;
                let state = if mouse_event.action == OhosMouseAction::Press {
                    if !buttons.contains(&button) {
                        buttons.push(button);
                    }
                    ElementState::Pressed
                } else {
                    buttons.retain(|pressed| *pressed != button);
                    ElementState::Released
                };
                self.mouse_button(app, button, state, position, device_id);
            }
            // No release follows a cancellation by a native drag.
            OhosMouseAction::Cancel => {
                for button in std::mem::take(&mut self.input.pressed_mouse_buttons) {
                    self.mouse_button(app, button, ElementState::Released, position, device_id);
                }
            }
            OhosMouseAction::None => {
                trace!("Ignoring an OHOS mouse event with no actionable state")
            }
        }
    }

    fn mouse_button(
        &self,
        app: &mut dyn ApplicationHandler,
        button: OhosMouseButton,
        state: ElementState,
        position: PhysicalPosition<f64>,
        device_id: Option<DeviceId>,
    ) {
        self.device_event(
            app,
            device_id,
            event::DeviceEvent::Button {
                button: button.into(),
                state,
            },
        );
        app.window_event(
            &self.window_target,
            self.current_window,
            event::WindowEvent::PointerButton {
                device_id,
                state,
                position,
                primary: true,
                button: map_mouse_button(button),
                is_macos_activation_click: false,
            },
        );
    }

    fn ensure_mouse_entered(
        &mut self,
        device_id: Option<DeviceId>,
        position: PhysicalPosition<f64>,
        app: &mut dyn ApplicationHandler,
    ) {
        if self.input.mouse_inside {
            return;
        }
        self.input.mouse_inside = true;
        self.window_target.shared.lock().invalidate_cursor();
        app.window_event(
            &self.window_target,
            self.current_window,
            event::WindowEvent::PointerEntered {
                device_id,
                position,
                primary: true,
                kind: PointerKind::Mouse,
            },
        );
    }

    fn handle_ime_deletion(
        &mut self,
        backward: bool,
        count: usize,
        app: &mut dyn ApplicationHandler,
    ) {
        if count == 0 {
            return;
        }
        let (before, after) = if backward { (count, 0) } else { (0, count) };
        let (bytes, native) = {
            let mut state = self.window_target.shared.lock();
            let bytes = state
                .ime_surrounding
                .as_mut()
                .and_then(|text| text.delete(before, after));
            if state.native_ime_edits {
                state
                    .ime_edits
                    .push(crate::ImeEdit::DeleteSurrounding { before, after });
            }
            (bytes, state.native_ime_edits)
        };
        let ime = match bytes {
            Some((before_bytes, after_bytes)) => Ime::DeleteSurrounding {
                before_bytes,
                after_bytes,
            },
            // Native edit consumers drain `take_ime_edits` on every IME event.
            None if native => Ime::Enabled,
            None => {
                // Without surrounding text the deletion extent is unknown, and editors
                // such as terminals have no backing text at all. Key presses let the
                // application apply its own deletion rules.
                let key = if backward {
                    Keycode::Del
                } else {
                    Keycode::ForwardDel
                };
                for _ in 0..count {
                    self.emit_ime_key(key, app);
                }
                return;
            }
        };
        app.window_event(
            &self.window_target,
            self.current_window,
            event::WindowEvent::Ime(ime),
        );
    }

    fn emit_ime_key(&mut self, keycode: Keycode, app: &mut dyn ApplicationHandler) {
        for state in [ElementState::Pressed, ElementState::Released] {
            // An editor action is independent of any physical key still held.
            self.emit_key_event_with_unicode(keycode, state, None, false, None, app);
        }
    }

    fn emit_key_event(
        &mut self,
        keycode: Keycode,
        state: ElementState,
        device_id: Option<DeviceId>,
        app: &mut dyn ApplicationHandler,
    ) {
        if let Some(modifiers) = self.update_modifiers(keycode, state) {
            app.window_event(
                &self.window_target,
                self.current_window,
                event::WindowEvent::ModifiersChanged(modifiers),
            );
        }
        let repeat = state.is_pressed() && self.input.pressed_keys.contains(&keycode);
        if !state.is_pressed() {
            self.input.pressed_keys.retain(|code| *code != keycode);
        } else if !repeat {
            self.input.pressed_keys.push(keycode);
        }
        self.emit_key_event_with_unicode(keycode, state, device_id, repeat, None, app);
    }

    fn sync_key_modifiers(
        &mut self,
        key: &KeyboardEventData,
        state: ElementState,
        app: &mut dyn ApplicationHandler,
    ) -> bool {
        let held = self.input.pressed_keys.contains(&key.code);
        if let Some(pressed) = &key.pressed_keys {
            self.input.pressed_keys.clone_from(pressed);
        }
        match state {
            ElementState::Pressed => {
                if !self.input.pressed_keys.contains(&key.code) {
                    self.input.pressed_keys.push(key.code);
                }
            }
            ElementState::Released => {
                self.input.pressed_keys.retain(|code| *code != key.code);
            }
        }
        if key.code == Keycode::CapsLock && state.is_pressed() && !held {
            self.input.caps_lock = !self.input.caps_lock;
        }
        if key.code == Keycode::NumLock && state.is_pressed() && !held {
            self.input.num_lock = !self.input.num_lock;
        }
        if let Some(caps_lock) = key.caps_lock {
            self.input.caps_lock = caps_lock;
        }
        if let Some(num_lock) = key.num_lock {
            self.input.num_lock = num_lock;
        }

        let before = Modifiers::new(self.input.modifiers, self.input.modifier_keys);
        if key.pressed_keys.is_some() {
            self.input.modifiers = ModifiersState::empty();
            self.input.modifier_keys = ModifiersKeys::empty();
            let pressed = self.input.pressed_keys.clone();
            for code in pressed {
                let _ = self.update_modifiers(code, ElementState::Pressed);
            }
        } else {
            let _ = self.update_modifiers(key.code, state);
        }
        let after = Modifiers::new(self.input.modifiers, self.input.modifier_keys);
        if before != after {
            app.window_event(
                &self.window_target,
                self.current_window,
                event::WindowEvent::ModifiersChanged(after),
            );
        }
        held && state.is_pressed()
    }

    fn emit_key_event_with_unicode(
        &mut self,
        keycode: Keycode,
        state: ElementState,
        device_id: Option<DeviceId>,
        repeat: bool,
        unicode: Option<char>,
        app: &mut dyn ApplicationHandler,
    ) {
        let key_without_modifiers = keycodes::to_logical(keycode);
        let logical_key = keycodes::resolve_logical_key(
            keycode,
            unicode,
            self.input.modifiers.shift_key(),
            self.input.caps_lock,
            self.input.num_lock,
        );
        let text = keycodes::resolve_key_text(&logical_key, state, self.input.modifiers, unicode);
        if device_id.is_some() {
            if state.is_pressed() {
                if let Some(slot) = self
                    .input
                    .delivered_keys
                    .iter_mut()
                    .find(|(code, _)| *code == keycode)
                {
                    slot.1 = logical_key.clone();
                } else {
                    self.input
                        .delivered_keys
                        .push((keycode, logical_key.clone()));
                }
            } else {
                self.input
                    .delivered_keys
                    .retain(|(code, _)| *code != keycode);
            }
        }
        app.window_event(
            &self.window_target,
            self.current_window,
            event::WindowEvent::KeyboardInput {
                device_id,
                event: event::KeyEvent {
                    state,
                    physical_key: keycodes::to_physical_key(keycode),
                    logical_key,
                    location: keycodes::to_location(keycode),
                    repeat,
                    text: text.clone(),
                    text_with_all_modifiers: text,
                    key_without_modifiers,
                },
                is_synthetic: false,
            },
        );
    }

    fn update_modifiers(&mut self, keycode: Keycode, state: ElementState) -> Option<Modifiers> {
        let (state_flag, key_flag) = match keycode {
            Keycode::ShiftLeft => (ModifiersState::SHIFT, ModifiersKeys::LSHIFT),
            Keycode::ShiftRight => (ModifiersState::SHIFT, ModifiersKeys::RSHIFT),
            Keycode::AltLeft => (ModifiersState::ALT, ModifiersKeys::LALT),
            Keycode::AltRight => (ModifiersState::ALT, ModifiersKeys::RALT),
            Keycode::CtrlLeft => (ModifiersState::CONTROL, ModifiersKeys::LCONTROL),
            Keycode::CtrlRight => (ModifiersState::CONTROL, ModifiersKeys::RCONTROL),
            Keycode::MetaLeft => (ModifiersState::META, ModifiersKeys::LMETA),
            Keycode::MetaRight => (ModifiersState::META, ModifiersKeys::RMETA),
            _ => return None,
        };
        let before = Modifiers::new(self.input.modifiers, self.input.modifier_keys);
        if state.is_pressed() {
            self.input.modifiers.insert(state_flag);
            self.input.modifier_keys.insert(key_flag);
        } else {
            self.input.modifier_keys.remove(key_flag);
            let still_pressed = match state_flag {
                ModifiersState::SHIFT => self
                    .input
                    .modifier_keys
                    .intersects(ModifiersKeys::LSHIFT | ModifiersKeys::RSHIFT),
                ModifiersState::ALT => self
                    .input
                    .modifier_keys
                    .intersects(ModifiersKeys::LALT | ModifiersKeys::RALT),
                ModifiersState::CONTROL => self
                    .input
                    .modifier_keys
                    .intersects(ModifiersKeys::LCONTROL | ModifiersKeys::RCONTROL),
                ModifiersState::META => self
                    .input
                    .modifier_keys
                    .intersects(ModifiersKeys::LMETA | ModifiersKeys::RMETA),
                _ => false,
            };
            if !still_pressed {
                self.input.modifiers.remove(state_flag);
            }
        }
        let after = Modifiers::new(self.input.modifiers, self.input.modifier_keys);
        (before != after).then_some(after)
    }

    pub fn create_proxy(&self) -> CoreEventLoopProxy {
        self.window_target.create_proxy()
    }

    fn registered_windows(&self) -> Vec<(WindowId, Arc<SharedWindowState>)> {
        self.window_target
            .windows
            .lock()
            .unwrap()
            .iter()
            .map(|(id, shared)| (*id, shared.clone()))
            .collect()
    }

    fn request_window_redraw(&self, id: WindowId) {
        let shared = self.window_target.windows.lock().unwrap().get(&id).cloned();
        if let Some(shared) = shared {
            shared.request_redraw();
        }
    }

    fn clear_window_input(&mut self, id: WindowId, app: &mut dyn ApplicationHandler) {
        let released = if self.current_window == id {
            Some(ReleasedPointers::take_from(&mut std::mem::take(
                &mut self.input,
            )))
        } else {
            self.input_states
                .get_mut(&id)
                .map(ReleasedPointers::take_from)
        };
        self.input_states.remove(&id);
        let shared = self.window_target.windows.lock().unwrap().get(&id).cloned();
        if let Some(shared) = shared {
            shared.release_cursor_grab();
        }
        if let Some(released) = released {
            self.emit_released_pointers(id, released, app);
        }
    }

    /// Delivers synthetic touch cancellation (`PointerLeft` without `PointerButton::Released`)
    /// and mouse button releases (`PointerButton::Released`) for contacts cleared without a native
    /// release, so applications never keep a stuck press.
    fn emit_released_pointers(
        &mut self,
        id: WindowId,
        released: ReleasedPointers,
        app: &mut dyn ApplicationHandler,
    ) {
        if !self.window_target.owns(id) {
            return;
        }
        for (raw_finger_id, finger) in released.fingers {
            let finger_id = FingerId::from_raw(usize::try_from(raw_finger_id).unwrap_or(0));
            let primary = released.primary_pointer == Some(finger_id);
            app.window_event(
                &self.window_target,
                id,
                event::WindowEvent::PointerLeft {
                    device_id: finger.device_id,
                    primary,
                    position: Some(finger.position),
                    kind: PointerKind::Touch(finger_id),
                },
            );
        }
        for button in released.mouse_buttons {
            app.window_event(
                &self.window_target,
                id,
                event::WindowEvent::PointerButton {
                    device_id: released.mouse_device_id,
                    state: ElementState::Released,
                    position: released.mouse_position,
                    primary: true,
                    button: map_mouse_button(button),
                    is_macos_activation_click: false,
                },
            );
        }
    }

    fn close_window(&mut self, id: WindowId, app: &mut dyn ApplicationHandler) {
        let shared = self.window_target.windows.lock().unwrap().get(&id).cloned();
        let Some(shared) = shared else {
            return;
        };
        let dropped_tasks = {
            let mut state = shared.lock();
            if state.lifecycle.closed {
                return;
            }
            state.lifecycle.closed = true;
            state.deferred_dropped = false;
            let dropped_tasks = state.deferred_tasks.take();
            state.lifecycle.surface_available = false;
            state.dragging = None;
            state.move_request.cancel();
            shared.sync_active(&state);
            dropped_tasks
        };
        drop(dropped_tasks);
        shared.frame.detach_surface();
        self.window_target.close_handlers.borrow_mut().remove(&id);
        self.window_target
            .drag_drop
            .lock()
            .unwrap()
            .discard_window(id);
        shared.geometry.cancel();
        crate::drag_drop::cancel_outgoing(Some(id));
        self.clear_window_input(id, app);
        app.window_event(&self.window_target, id, event::WindowEvent::Destroyed);
        self.window_target.windows.lock().unwrap().remove(&id);
    }

    fn single_iteration(&mut self, event: MainEvent<'_>, app: &mut dyn ApplicationHandler) {
        let app = &mut GuardedHandler(app);
        if self.window_target.exiting() {
            self.shutdown(app);
            return;
        }
        let id = {
            let id = match &event {
                MainEvent::WindowDestroy { window_id }
                | MainEvent::WindowResize { window_id, .. }
                | MainEvent::GainedFocus { window_id }
                | MainEvent::LostFocus { window_id }
                | MainEvent::WindowFocusChanged { window_id, .. }
                | MainEvent::WindowCloseRequested { window_id }
                | MainEvent::WindowStatusChanged { window_id, .. }
                | MainEvent::TextInputReadyChanged { window_id, .. }
                | MainEvent::SubWindowInput { window_id, .. }
                | MainEvent::SubWindowRedraw { window_id, .. } => *window_id,
                MainEvent::SubWindowSurfaceCreate(id)
                | MainEvent::SubWindowSurfaceDestroy(id)
                | MainEvent::SubWindowClosed(id) => *id,
                MainEvent::ContentRectChange(content) => content.window_id,
                MainEvent::AvoidAreaChange(info) => info.window_id,
                _ => 0,
            };
            WindowId::from_raw(id as usize)
        };
        let shared = self.window_target.windows.lock().unwrap().get(&id).cloned();
        if let Some(shared) = shared {
            if self.current_window != id {
                let old_input = std::mem::take(&mut self.input);
                if self
                    .window_target
                    .windows
                    .lock()
                    .unwrap()
                    .contains_key(&self.current_window)
                {
                    self.input_states.insert(self.current_window, old_input);
                }
                self.input = self.input_states.remove(&id).unwrap_or_default();
            }
            self.current_window = id;
            self.window_target.shared = shared;
        }

        let user_turn = matches!(&event, MainEvent::UserEvent);
        let fallback_tick = match &event {
            MainEvent::WindowRedraw(_) | MainEvent::SubWindowRedraw { .. } => Some(id),
            _ => None,
        };
        let cause = if !self.loop_running {
            self.loop_running = true;
            StartCause::Init
        } else {
            let start = self.wait_started;
            match self.window_target.control_flow() {
                ControlFlow::Poll => StartCause::Poll,
                ControlFlow::Wait => StartCause::WaitCancelled {
                    start,
                    requested_resume: None,
                },
                ControlFlow::WaitUntil(deadline) if Instant::now() >= deadline => {
                    StartCause::ResumeTimeReached {
                        start,
                        requested_resume: deadline,
                    }
                }
                ControlFlow::WaitUntil(deadline) => StartCause::WaitCancelled {
                    start,
                    requested_resume: Some(deadline),
                },
            }
        };
        let proxy = &self.window_target.event_loop_proxy;
        let proxy_wake_up = user_turn && proxy.wake_up.swap(false, Ordering::AcqRel);
        app.new_events(&self.window_target, cause);
        if !self.window_target.owns(GLOBAL_WINDOW) {
            let root = self
                .window_target
                .windows
                .lock()
                .unwrap()
                .get(&GLOBAL_WINDOW)
                .cloned();
            if let Some(root) = root {
                let mut state = root.lock();
                if state.lifecycle.dropped_by_app && !state.lifecycle.closed {
                    state.lifecycle.closed = true;
                    drop(state);
                    self.window_target
                        .close_handlers
                        .borrow_mut()
                        .remove(&GLOBAL_WINDOW);
                    self.clear_window_input(GLOBAL_WINDOW, app);
                    app.window_event(
                        &self.window_target,
                        GLOBAL_WINDOW,
                        event::WindowEvent::Destroyed,
                    );
                }
            }
        }
        let deferred_dropped: Vec<WindowId> = self
            .registered_windows()
            .into_iter()
            .filter_map(|(id, shared)| {
                (id != GLOBAL_WINDOW && shared.lock().deferred_dropped).then_some(id)
            })
            .collect();
        for id in deferred_dropped {
            self.close_window(id, app);
        }

        let registered = self.window_target.windows.lock().unwrap().contains_key(&id);
        if registered
            || matches!(
                &event,
                MainEvent::ConfigChanged(_)
                    | MainEvent::Start
                    | MainEvent::Stop
                    | MainEvent::Resume(_)
                    | MainEvent::Destroy
                    | MainEvent::LowMemory
                    | MainEvent::UserEvent
                    | MainEvent::NewWant { .. }
                    | MainEvent::PrepareToTerminate { .. }
                    | MainEvent::Pause
                    | MainEvent::Create
                    | MainEvent::WindowCreate
                    | MainEvent::SaveState(_)
            )
        {
            self.handle_main_event(event, app);
        }
        if user_turn {
            for (id, shared) in self.registered_windows() {
                let (requested, clipboard) = {
                    let mut state = shared.lock();
                    (
                        std::mem::take(&mut state.close_requested),
                        std::mem::take(&mut state.clipboard_events),
                    )
                };
                for event in clipboard {
                    if !self.window_target.owns(id) || shared.lock().lifecycle.dropped_by_app {
                        break;
                    }
                    app.window_event(&self.window_target, id, event);
                }
                if requested
                    && self.window_target.owns(id)
                    && !shared.lock().lifecycle.dropped_by_app
                {
                    app.window_event(&self.window_target, id, event::WindowEvent::CloseRequested);
                }
            }
        }
        if proxy_wake_up {
            app.proxy_wake_up(&self.window_target);
        }
        while let Some((id, event)) = {
            let mut drag_drop = self.window_target.drag_drop.lock().unwrap();
            drag_drop.pop_pending()
        } {
            let alive = self
                .window_target
                .windows
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
                .is_some_and(|shared| {
                    self.window_target.owns(id) && !shared.lock().lifecycle.dropped_by_app
                });
            if alive {
                app.window_event(&self.window_target, id, event);
            }
        }
        if let Some((id, event)) = crate::drag_drop::drain_outgoing() {
            let alive = self
                .window_target
                .windows
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
                .is_some_and(|shared| {
                    self.window_target.owns(id) && !shared.lock().lifecycle.dropped_by_app
                });
            if alive {
                app.window_event(&self.window_target, id, event);
            }
        }
        if crate::events::take_pending() {
            self.request_window_redraw(GLOBAL_WINDOW);
        }
        for (id, shared) in self.registered_windows() {
            let fallback = {
                let mut state = shared.lock();
                (std::mem::take(&mut state.display_dirty)
                    && !state.lifecycle.closed
                    && !state.lifecycle.dropped_by_app)
                    .then_some(state.display_id)
            };
            if let Some(fallback) = fallback {
                self.update_display(id, &shared, fallback, app);
            }
        }
        let windows = self.registered_windows();
        if !self.window_target.exiting() {
            let now = Instant::now();
            for (id, shared) in &windows {
                let id = *id;
                let (redraw, display_id, pending_frame) = {
                    let mut state = shared.lock();
                    let display_id = state.display_id;
                    let wants_redraw = self.surface_available
                        && self.window_target.owns(id)
                        && state.presentable()
                        && state.redraw_pending;
                    let (tick, pending_frame) = if !wants_redraw {
                        if user_turn {
                            shared.frame.defer_pending(now);
                        }
                        (false, None)
                    } else if shared.frame.healthy() {
                        if let Some(frame) = shared.frame.take_pending_for_redraw(now) {
                            (true, Some(frame))
                        } else {
                            shared.frame.request_frame();
                            (false, None)
                        }
                    } else {
                        (fallback_tick == Some(id), None)
                    };
                    if tick {
                        state.redraw_pending = false;
                    }
                    (tick, display_id, pending_frame)
                };
                if redraw {
                    self.qos.set(true);
                    let vsync_ts = pending_frame.map_or(0, |f| f.vsync_timestamp_ns);
                    shared
                        .frame
                        .begin_redraw(vsync_ts, || crate::monitor::refresh_rate_hz(display_id));
                    app.window_event(&self.window_target, id, event::WindowEvent::RedrawRequested);
                    let mut state = shared.lock();
                    if state.presentable() && state.resize_settle.active(Instant::now()) {
                        state.redraw_pending = true;
                    }
                    // Arm the next VSync only now that the frame is done (see `begin_redraw`).
                    if state.presentable() && state.redraw_pending && shared.frame.healthy() {
                        shared.frame.request_frame();
                    }
                }
            }
        }
        app.about_to_wait(&self.window_target);
        if self.window_target.exiting() {
            self.shutdown(app);
            return;
        }
        self.wait_started = Instant::now();
        let mut deadline: Option<Instant> = None;
        let mut boost = false;
        let poll = self.window_target.control_flow() == ControlFlow::Poll;
        let mut poll_window = None;
        for (id, shared) in &windows {
            let mut state = shared.lock();
            let display_id = state.display_id;
            let eligible =
                self.surface_available && self.window_target.owns(*id) && state.presentable();
            if eligible && state.cursor_visible && state.cursor_animation.is_some() {
                let input = if *id == self.current_window {
                    Some(&self.input)
                } else {
                    self.input_states.get(id)
                };
                if input.is_some_and(|input| input.mouse_inside) {
                    let (cursor, start) = state.cursor_animation.as_ref().unwrap();
                    let animation = cursor.cast_ref::<crate::cursor::AnimatedCursor>().unwrap();
                    let (frame, next) = animation.frame(*start, self.wait_started);
                    if !state.cursor_pending {
                        shared.submit_cursor(&mut state, &self.openharmony_app, *id, frame.into());
                    }
                    deadline = deadline.into_iter().chain(next).min();
                }
            }
            let clock = poll && eligible && poll_window.is_none();
            if clock {
                poll_window = Some(shared);
            }
            let needed = eligible && (clock || state.redraw_pending);
            let attached = state.lifecycle.surface_available;
            drop(state);
            if attached {
                shared
                    .frame
                    .sync_delivery(&self.openharmony_app, id.into_raw() as i64, needed);
            }
            if let Some(cooldown) = shared.frame.refresh_boost_cooldown(self.wait_started, || {
                crate::monitor::refresh_rate_hz(display_id)
            }) {
                boost = true;
                deadline = Some(deadline.map_or(cooldown, |d| d.min(cooldown)));
            }
        }
        self.qos.set(boost);
        if let ControlFlow::WaitUntil(until) = self.window_target.control_flow() {
            deadline = Some(deadline.map_or(until, |d| d.min(until)));
        }
        self.timer.set_deadline(deadline);
        if let Some(shared) = poll_window {
            shared.frame.request_frame();
        }
    }

    fn reposition_popups(&self) {
        let root = &self.window_target.shared;
        let origin = root.lock().content_origin();
        for (id, child) in self.registered_windows() {
            let state = child.lock();
            let Some(popup) = &state.popup else { continue };
            if !state
                .parent
                .as_ref()
                .is_some_and(|p| p.ptr_eq(&Arc::downgrade(root)))
            {
                continue;
            }
            let position = placement::absolute(origin, popup.offset);
            drop(state);
            child.submit_geometry(
                &self.openharmony_app,
                id,
                GeometryTarget {
                    position,
                    size: None,
                },
            );
        }
    }

    fn handle_main_event(&mut self, event: MainEvent<'_>, app: &mut dyn ApplicationHandler) {
        match event {
            MainEvent::SurfaceCreate => self.surface_created(app),
            MainEvent::SurfaceDestroy => self.surface_destroyed(app, false),
            MainEvent::WindowResize { size, .. } => {
                self.update_surface_size(physical_size(size.width, size.height), app)
            }
            MainEvent::WindowRedraw(_) => {}
            MainEvent::ContentRectChange(content) => {
                let position = PhysicalPosition::new(content.rect.left, content.rect.top);
                let outer_size = physical_size(content.rect.width, content.rect.height);
                let (moved, resized) = {
                    let mut state = self.window_target.shared.lock();
                    let moved = state.position != position;
                    let resized = state.outer_size != outer_size;
                    state.position = position;
                    state.outer_size = outer_size;
                    if resized {
                        state.resize_settle.extend(Instant::now());
                    }
                    (moved, resized)
                };
                if moved && self.window_target.owns(self.current_window) {
                    if crate::monitor::has_multiple() {
                        let shared = &self.window_target.shared;
                        let previous = shared.lock().display_id;
                        self.update_display(self.current_window, shared, previous, app);
                    }
                    if self.current_window == GLOBAL_WINDOW {
                        self.reposition_popups();
                    }
                    let origin = self.window_target.shared.lock().parent_origin();
                    app.window_event(
                        &self.window_target,
                        self.current_window,
                        event::WindowEvent::Moved(placement::relative(origin, position)),
                    );
                }
                if resized {
                    self.window_target.shared.request_redraw();
                }
            }
            MainEvent::AvoidAreaChange(info) => {
                self.request_window_redraw(WindowId::from_raw(info.window_id as usize))
            }
            MainEvent::KeyboardEvent(_) => self.request_window_redraw(GLOBAL_WINDOW),
            MainEvent::WindowFocusChanged { focused, .. } => self.update_focus(focused, app),
            MainEvent::GainedFocus { .. } => self.update_focus(true, app),
            MainEvent::LostFocus { .. } => self.update_focus(false, app),
            MainEvent::WindowCloseRequested { window_id } => {
                let id = WindowId::from_raw(window_id as usize);
                if id == GLOBAL_WINDOW {
                    if self.window_target.owns(id) {
                        app.window_event(
                            &self.window_target,
                            id,
                            event::WindowEvent::CloseRequested,
                        );
                    }
                } else {
                    self.close_window(id, app);
                }
            }
            MainEvent::WindowStatusChanged { window_id, status } => {
                // WindowStatusType also reports floating (4) and split screen (5).
                if !(1..=5).contains(&status) {
                    warn!("Ignoring invalid OHOS window status: {status}");
                } else {
                    let id = WindowId::from_raw(window_id as usize);
                    let shared = self.window_target.windows.lock().unwrap().get(&id).cloned();
                    if let Some(shared) = shared {
                        let (changed, occluded, restored) = {
                            let mut state = shared.lock();
                            let old_occluded = state.occluded();
                            let was_minimized = state.minimized;
                            state.minimized = status == 3;
                            state.maximized = status == 2;
                            if status == 1 {
                                state.fullscreen.get_or_insert(Fullscreen::Borderless(None));
                            } else {
                                state.fullscreen = None;
                            }
                            let restored = was_minimized && !state.minimized;
                            if restored {
                                // Restoring a minimized window from the OS taskbar/dock makes it
                                // visible again even if it was previously hidden via
                                // `Window::set_visible(false)`.
                                state.shown = true;
                            }
                            shared.sync_active(&state);
                            let occluded = state.occluded();
                            (old_occluded != occluded, occluded, restored)
                        };
                        if changed && self.window_target.owns(id) {
                            app.window_event(
                                &self.window_target,
                                id,
                                event::WindowEvent::Occluded(occluded),
                            );
                        }
                        if restored {
                            shared.request_redraw();
                        }
                    }
                }
            }
            MainEvent::ConfigChanged(configuration) => {
                self.update_configuration(&configuration, app)
            }
            MainEvent::LowMemory => app.memory_warning(&self.window_target),
            MainEvent::Start => self.update_visibility(true, app),
            MainEvent::Resume(_) => {
                self.update_visibility(true, app);
                self.ensure_resumed(app);
            }
            MainEvent::Pause => trace!("OHOS Ability paused"),
            MainEvent::Stop => {
                self.update_visibility(false, app);
                let has_visible_window = self.registered_windows().iter().any(|(id, shared)| {
                    if !self.window_target.owns(*id) {
                        return false;
                    }
                    let state = shared.lock();
                    !state.lifecycle.closed && !state.lifecycle.dropped_by_app && !state.occluded()
                });
                if !has_visible_window {
                    self.suspend(app);
                }
            }
            MainEvent::WindowDestroy { window_id } => {
                let id = WindowId::from_raw(window_id as usize);
                if id == GLOBAL_WINDOW {
                    if self.window_target.owns(GLOBAL_WINDOW) {
                        app.window_event(
                            &self.window_target,
                            GLOBAL_WINDOW,
                            event::WindowEvent::CloseRequested,
                        );
                    }
                } else {
                    self.close_window(id, app);
                }
            }
            MainEvent::PrepareToTerminate { answer } => {
                let has_root = self.window_target.owns(GLOBAL_WINDOW)
                    && self
                        .window_target
                        .windows
                        .lock()
                        .unwrap()
                        .contains_key(&GLOBAL_WINDOW);
                if has_root {
                    app.window_event(
                        &self.window_target,
                        GLOBAL_WINDOW,
                        event::WindowEvent::CloseRequested,
                    );
                }
                let has_live_windows =
                    self.window_target
                        .windows
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|(&id, shared)| {
                            self.window_target.owns(id) && !shared.lock().lifecycle.dropped_by_app
                        });
                if !self.window_target.exiting() && (has_root || has_live_windows) {
                    answer.prevent();
                }
            }
            MainEvent::Destroy => self.window_target.exit(),
            MainEvent::Input(input_event) => {
                if self.window_target.owns(GLOBAL_WINDOW) {
                    self.handle_input_event(&input_event, app);
                }
            }
            MainEvent::Create | MainEvent::WindowCreate | MainEvent::SaveState(_) => {}
            MainEvent::UserEvent => {}
            MainEvent::SubWindowSurfaceCreate(sub_id) => {
                if self.window_target.shared.lock().lifecycle.dropped_by_app {
                    return;
                }
                self.window_target.shared.frame.attach_surface(
                    self.openharmony_app
                        .native_window_for(sub_id)
                        .map(|w| w.raw()),
                );
                {
                    let mut state = self.window_target.shared.lock();
                    state.lifecycle.surface_available = true;
                    state.resize_settle.extend(Instant::now());
                    state.invalidate_cursor();
                    self.window_target.shared.sync_active(&state);
                }
                self.window_target.shared.frame.invalidate_delivery();
                self.synchronize_window_state();
                if self.surface_available {
                    app.can_create_surfaces(&self.window_target);
                    self.window_target.shared.request_redraw();
                }
            }
            MainEvent::SubWindowInput { event, .. } => self.handle_input_event(&event, app),
            MainEvent::SubWindowRedraw { .. } => {}
            MainEvent::SubWindowSurfaceDestroy(_) => {
                let id = self.current_window;
                let shared = self.window_target.shared.clone();
                let (lost, dropped) = {
                    let mut state = shared.lock();
                    let lost = std::mem::take(&mut state.lifecycle.surface_available);
                    state.surface_size = PhysicalSize::new(0, 0);
                    state.dragging = None;
                    state.move_request.cancel();
                    shared.sync_active(&state);
                    (lost, state.lifecycle.dropped_by_app)
                };
                shared.geometry.cancel();
                crate::drag_drop::cancel_outgoing(Some(id));
                self.window_target
                    .drag_drop
                    .lock()
                    .unwrap()
                    .discard_window(id);
                self.clear_window_input(id, app);
                if dropped {
                    self.close_window(id, app);
                } else {
                    // Core has no per-window destroy_surfaces. Invalidate the old
                    // generation and allow remaining surfaces to be rebuilt now.
                    if lost && self.surface_available {
                        app.destroy_surfaces(&self.window_target);
                    }
                    shared.frame.detach_surface();
                    if lost && self.surface_available && !self.window_target.exiting() {
                        app.can_create_surfaces(&self.window_target);
                        for (_, window) in self.registered_windows() {
                            window.request_redraw();
                        }
                    }
                }
            }
            MainEvent::SubWindowClosed(_) => self.close_window(self.current_window, app),
            MainEvent::TextInputReadyChanged { window_id, ready } => {
                let id = WindowId::from_raw(window_id as usize);
                // User callbacks may reenter create_window and lock the registry.
                let shared = self.window_target.windows.lock().unwrap().get(&id).cloned();
                if let Some(shared) = shared {
                    if ready {
                        let attach = {
                            let state = shared.lock();
                            state.ime_enabled() && state.focused
                        };
                        if attach {
                            let attached = shared.show_ime(
                                &self.openharmony_app,
                                window_id,
                                "after TextInputReadyChanged",
                            );
                            shared.lock().ime_reattach_needed = !attached;
                        }
                    } else {
                        let (was_enabled, had_preedit) = {
                            let mut state = shared.lock();
                            let was_enabled = state.ime_capabilities.is_some();
                            let had_preedit = state.update_preedit(false);
                            if was_enabled {
                                state.ime_reattach_needed = true;
                            }
                            state.ime_edits.clear();
                            (was_enabled, had_preedit)
                        };
                        if had_preedit {
                            app.window_event(
                                &self.window_target,
                                id,
                                event::WindowEvent::Ime(Ime::Preedit(String::new(), None)),
                            );
                        }
                        if was_enabled {
                            app.window_event(
                                &self.window_target,
                                id,
                                event::WindowEvent::Ime(Ime::Disabled),
                            );
                        }
                    }
                }
            }
            MainEvent::NewWant { uri } => {
                crate::events::emit(crate::events::PlatformEvent::Want {
                    uri,
                    parameters: self.openharmony_app.take_want_parameters(),
                });
                self.request_window_redraw(GLOBAL_WINDOW);
            }
        }
    }

    fn surface_created(&mut self, app: &mut dyn ApplicationHandler) {
        let uri = self.openharmony_app.take_initial_want_uri();
        let parameters = self.openharmony_app.take_want_parameters();
        self.window_target.shared.frame.attach_surface(
            self.openharmony_app
                .native_window_for(self.current_window.into_raw() as i64)
                .map(|w| w.raw()),
        );
        {
            let mut state = self.window_target.shared.lock();
            state.lifecycle.surface_available = true;
            state.resize_settle.extend(Instant::now());
            state.invalidate_cursor();
            self.window_target.shared.sync_active(&state);
        }
        self.window_target.shared.frame.invalidate_delivery();
        self.openharmony_app.set_frame_rate(60, 120, 120);
        self.synchronize_window_state();
        self.ensure_resumed(app);
        if !self.surface_available {
            self.surface_available = true;
            app.can_create_surfaces(&self.window_target);
            self.sync_claimed_root_focus(app);
        }
        self.window_target.shared.request_redraw();
        if !uri.is_empty() || !parameters.is_empty() {
            crate::events::emit(crate::events::PlatformEvent::Want { uri, parameters });
        }
    }

    fn synchronize_window_state(&self) {
        let content_rect = self
            .openharmony_app
            .content_rect_for(self.current_window.into_raw() as i64);
        let window_rect = self
            .openharmony_app
            .window_rect_for(self.current_window.into_raw() as i64);
        let surface_size = physical_size(content_rect.width, content_rect.height);
        let outer_size = physical_size(window_rect.width, window_rect.height);
        let mut state = self.window_target.shared.lock();
        state.surface_size = surface_size;
        state.surface_position = PhysicalPosition::new(content_rect.left, content_rect.top);
        state.outer_size = nonzero_size_or(outer_size, surface_size);
        state.position = PhysicalPosition::new(window_rect.left, window_rect.top);
        state.scale_factor = display_scale(
            &self.openharmony_app,
            crate::monitor::current(state.display_id).as_ref(),
        );
        state.theme = theme(self.openharmony_app.config().color_mode);
        let requested = state.pending_surface_size.take();
        drop(state);
        if let Some(size) = requested {
            self.window_target.shared.request_size(
                &self.openharmony_app,
                self.current_window,
                size,
            );
        }
    }

    fn shutdown(&mut self, app: &mut dyn ApplicationHandler) {
        self.window_target.close_handlers.borrow_mut().clear();
        self.timer.set_deadline(None);
        self.surface_destroyed(app, true);
        let mut windows = self.registered_windows();
        windows.sort_by_key(|(id, _)| (*id == GLOBAL_WINDOW, id.into_raw()));
        for (id, shared) in windows {
            let (notify, dropped_tasks) = {
                let mut state = shared.lock();
                let notify = !state.lifecycle.closed
                    && (self.window_target.owns(id) || state.lifecycle.dropped_by_app);
                state.lifecycle.closed = true;
                state.deferred_dropped = false;
                let dropped_tasks = state.deferred_tasks.take();
                (notify, dropped_tasks)
            };
            drop(dropped_tasks);
            if notify {
                app.window_event(&self.window_target, id, event::WindowEvent::Destroyed);
            }
            self.window_target.windows.lock().unwrap().remove(&id);
        }
    }

    fn surface_destroyed(&mut self, app: &mut dyn ApplicationHandler, all: bool) {
        crate::drag_drop::cancel_outgoing(if all { None } else { Some(GLOBAL_WINDOW) });
        if self.surface_available
            || (all
                && self
                    .registered_windows()
                    .iter()
                    .any(|(_, shared)| shared.lock().lifecycle.surface_available))
        {
            app.destroy_surfaces(&self.window_target);
            self.surface_available = false;
        }
        for (id, shared) in self.registered_windows() {
            if !all && id != GLOBAL_WINDOW {
                continue;
            }
            let mut state = shared.lock();
            state.lifecycle.surface_available = false;
            state.surface_size = PhysicalSize::new(0, 0);
            state.dragging = None;
            state.move_request.cancel();
            shared.sync_active(&state);
            shared.geometry.cancel();
            drop(state);
            shared.frame.detach_surface();
            self.clear_window_input(id, app);
        }
        self.qos.set(false);
        self.suspend(app);
    }

    fn ensure_resumed(&mut self, app: &mut dyn ApplicationHandler) {
        if !self.resumed {
            self.resumed = true;
            app.resumed(&self.window_target);
            self.sync_claimed_root_focus(app);
        }
    }

    fn sync_claimed_root_focus(&self, app: &mut dyn ApplicationHandler) {
        if self.window_target.exiting() || !self.window_target.root_claimed.load(Ordering::Acquire)
        {
            return;
        }
        let Some(shared) = self
            .window_target
            .windows
            .lock()
            .unwrap()
            .get(&GLOBAL_WINDOW)
            .cloned()
        else {
            return;
        };
        let should_emit = {
            let mut state = shared.lock();
            if state.focused && !state.focus_emitted {
                state.focus_emitted = true;
                true
            } else {
                false
            }
        };
        if should_emit {
            app.window_event(
                &self.window_target,
                GLOBAL_WINDOW,
                event::WindowEvent::Focused(true),
            );
        }
    }

    fn suspend(&mut self, app: &mut dyn ApplicationHandler) {
        if self.resumed {
            self.resumed = false;
            app.suspended(&self.window_target);
        }
    }

    fn update_focus(&mut self, focused: bool, app: &mut dyn ApplicationHandler) {
        let mut changes = Vec::new();
        for (id, shared) in self.registered_windows() {
            if !focused && id != self.current_window {
                continue;
            }
            let next = focused && id == self.current_window;
            let claimed =
                id != GLOBAL_WINDOW || self.window_target.root_claimed.load(Ordering::Acquire);
            let (changed, emit) = {
                let mut state = shared.lock();
                let changed = state.focused != next;
                state.focused = next;
                if !next {
                    state.pending_enter = None;
                }
                let emit = if claimed {
                    if changed || (next && !state.focus_emitted) {
                        state.focus_emitted = next;
                        true
                    } else {
                        false
                    }
                } else {
                    state.focus_emitted = false;
                    false
                };
                (changed, emit)
            };
            changes.push((id, next, changed, emit));
        }
        changes.sort_by_key(|(_, focused, _, _)| *focused);
        for (id, focused, changed, emit) in changes {
            let window_id = id.into_raw() as i64;
            if focused {
                if emit {
                    app.window_event(&self.window_target, id, event::WindowEvent::Focused(true));
                }
                let shared = self.window_target.windows.lock().unwrap().get(&id).cloned();
                if let Some(shared) = shared {
                    shared.restore_cursor_grab();
                    let should_attach = {
                        let state = shared.lock();
                        state.ime_enabled() && (changed || state.ime_reattach_needed)
                    };
                    if should_attach && self.openharmony_app.is_text_input_ready_for(window_id) {
                        let attached =
                            shared.show_ime(&self.openharmony_app, window_id, "after focus gained");
                        shared.lock().ime_reattach_needed = !attached;
                    }
                }
            } else {
                let release = {
                    let input = if id == self.current_window {
                        Some(&mut self.input)
                    } else {
                        self.input_states.get_mut(&id)
                    };
                    input.map(|input| {
                        input.pressed_keys.clear();
                        let delivered = std::mem::take(&mut input.delivered_keys);
                        let pointers = ReleasedPointers::take_from(input);
                        input.axis_pinch_scale = None;
                        let had_modifiers =
                            !input.modifiers.is_empty() || !input.modifier_keys.is_empty();
                        input.modifiers = ModifiersState::empty();
                        input.modifier_keys = ModifiersKeys::empty();
                        (delivered, pointers, had_modifiers)
                    })
                };
                let shared = self.window_target.windows.lock().unwrap().get(&id).cloned();
                if let Some(shared) = shared {
                    shared.release_cursor_grab();
                }
                if emit && self.window_target.owns(id) {
                    if let Some((delivered, pointers, had_modifiers)) = release {
                        self.emit_released_pointers(id, pointers, app);
                        for (keycode, logical_key) in delivered {
                            app.window_event(
                                &self.window_target,
                                id,
                                event::WindowEvent::KeyboardInput {
                                    device_id: None,
                                    event: event::KeyEvent {
                                        state: ElementState::Released,
                                        physical_key: keycodes::to_physical_key(keycode),
                                        logical_key,
                                        location: keycodes::to_location(keycode),
                                        repeat: false,
                                        text: None,
                                        text_with_all_modifiers: None,
                                        key_without_modifiers: keycodes::to_logical(keycode),
                                    },
                                    is_synthetic: true,
                                },
                            );
                        }
                        if had_modifiers {
                            app.window_event(
                                &self.window_target,
                                id,
                                event::WindowEvent::ModifiersChanged(Modifiers::default()),
                            );
                        }
                    }
                    app.window_event(&self.window_target, id, event::WindowEvent::Focused(false));
                }
                if changed {
                    let shared = self.window_target.windows.lock().unwrap().get(&id).cloned();
                    if let Some(shared) = shared.as_ref() {
                        let mut state = shared.lock();
                        if state.ime_capabilities.is_some() {
                            state.ime_reattach_needed = true;
                        }
                    }
                    self.openharmony_app.hide_keyboard_for(window_id);
                }
            }
        }
    }

    fn update_visibility(&self, visible: bool, app: &mut dyn ApplicationHandler) {
        self.window_target.visible.set(visible);
        for (id, shared) in self.registered_windows() {
            let (changed, occluded) = {
                let mut state = shared.lock();
                if id != GLOBAL_WINDOW && state.independent {
                    continue;
                }
                let old = state.occluded();
                state.visible = visible;
                shared.sync_active(&state);
                (old != state.occluded(), state.occluded())
            };
            if changed && self.window_target.owns(id) {
                app.window_event(
                    &self.window_target,
                    id,
                    event::WindowEvent::Occluded(occluded),
                );
            }
            if visible {
                shared.request_redraw();
            }
        }
    }

    fn update_surface_size(&self, size: PhysicalSize<u32>, app: &mut dyn ApplicationHandler) {
        let content_rect = self
            .openharmony_app
            .content_rect_for(self.current_window.into_raw() as i64);
        // Window-manager resize notifications include system bars. Only XComponent
        // geometry describes the EGL surface; its callback updates this rect first.
        let size = nonzero_size_or(physical_size(content_rect.width, content_rect.height), size);
        let changed = {
            let mut state = self.window_target.shared.lock();
            let changed = state.surface_size != size;
            state.surface_size = size;
            state.surface_position = PhysicalPosition::new(content_rect.left, content_rect.top);
            if changed {
                state.resize_settle.extend(Instant::now());
            }
            if state.outer_size == PhysicalSize::new(0, 0) {
                state.outer_size = size;
            }
            changed
        };
        if changed && self.window_target.owns(self.current_window) {
            app.window_event(
                &self.window_target,
                self.current_window,
                event::WindowEvent::SurfaceResized(size),
            );
        }
        // Repeated notifications cost one frame, not another settle window.
        self.window_target.shared.request_redraw();
    }

    fn update_display(
        &self,
        id: WindowId,
        shared: &Arc<SharedWindowState>,
        fallback: Option<u64>,
        app: &mut dyn ApplicationHandler,
    ) {
        let real_id = shared.lock().real_window_id;
        let display = real_id.and_then(window_display).or(fallback);
        let scale_factor = display_scale(
            &self.openharmony_app,
            crate::monitor::current(display).as_ref(),
        );
        let current_size = {
            let mut state = shared.lock();
            state.display_id = display;
            if (scale_factor - state.scale_factor).abs() <= f64::EPSILON {
                return;
            }
            state.scale_factor = scale_factor;
            state.surface_size
        };
        if !self.window_target.owns(id) {
            return;
        }
        let requested_size = Arc::new(Mutex::new(current_size));
        app.window_event(
            &self.window_target,
            id,
            event::WindowEvent::ScaleFactorChanged {
                surface_size_writer: SurfaceSizeWriter::new(Arc::downgrade(&requested_size)),
                scale_factor,
            },
        );
        let requested = *requested_size.lock().unwrap();
        if requested != current_size && self.window_target.owns(id) {
            shared.request_size(&self.openharmony_app, id, requested);
        }
        shared.request_redraw();
    }

    fn update_configuration(
        &self,
        configuration: &Configuration,
        app: &mut dyn ApplicationHandler,
    ) {
        crate::monitor::invalidate();
        let theme = theme(configuration.color_mode);
        let config_display_id = u64::try_from(configuration.display_id).ok();
        for (id, shared) in self.registered_windows() {
            let old_theme = std::mem::replace(&mut shared.lock().theme, theme);
            self.update_display(id, &shared, config_display_id, app);
            if !self.window_target.owns(id) {
                continue;
            }
            if theme != old_theme {
                if let Some(theme) = theme {
                    app.window_event(
                        &self.window_target,
                        id,
                        event::WindowEvent::ThemeChanged(theme),
                    );
                }
            }
            shared.request_redraw();
        }
    }
}

/// Catch unwinds at each application callback so the backend can finish the
/// current input sequence or synchronous close decision before returning to ArkUI.
struct GuardedHandler<'a>(&'a mut dyn ApplicationHandler);

impl GuardedHandler<'_> {
    fn dispatch(&mut self, callback: impl FnOnce(&mut dyn ApplicationHandler)) {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| callback(self.0))) {
            Self::report_panic(payload);
        }
    }

    #[cold]
    fn report_panic(payload: Box<dyn std::any::Any + Send>) {
        // A user-defined panic payload can itself panic on drop.
        if let Err(secondary) = catch_unwind(AssertUnwindSafe(move || {
            let message = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("non-string panic payload");
            warn!("OHOS application callback panicked: {message}");
        })) {
            std::mem::forget(secondary);
        }
    }
}

impl ApplicationHandler for GuardedHandler<'_> {
    fn new_events(&mut self, el: &dyn RootActiveEventLoop, cause: StartCause) {
        self.dispatch(|app| app.new_events(el, cause));
    }

    fn resumed(&mut self, el: &dyn RootActiveEventLoop) {
        self.dispatch(|app| app.resumed(el));
    }

    fn can_create_surfaces(&mut self, el: &dyn RootActiveEventLoop) {
        self.dispatch(|app| app.can_create_surfaces(el));
    }

    fn proxy_wake_up(&mut self, el: &dyn RootActiveEventLoop) {
        self.dispatch(|app| app.proxy_wake_up(el));
    }

    fn window_event(
        &mut self,
        el: &dyn RootActiveEventLoop,
        id: WindowId,
        event: event::WindowEvent,
    ) {
        self.dispatch(|app| app.window_event(el, id, event));
    }

    fn device_event(
        &mut self,
        el: &dyn RootActiveEventLoop,
        id: Option<DeviceId>,
        event: event::DeviceEvent,
    ) {
        self.dispatch(|app| app.device_event(el, id, event));
    }

    fn about_to_wait(&mut self, el: &dyn RootActiveEventLoop) {
        self.dispatch(|app| app.about_to_wait(el));
    }

    fn suspended(&mut self, el: &dyn RootActiveEventLoop) {
        self.dispatch(|app| app.suspended(el));
    }

    fn destroy_surfaces(&mut self, el: &dyn RootActiveEventLoop) {
        self.dispatch(|app| app.destroy_surfaces(el));
    }

    fn memory_warning(&mut self, el: &dyn RootActiveEventLoop) {
        self.dispatch(|app| app.memory_warning(el));
    }
}

impl EventLoopProvider for EventLoop {
    fn run_app(self: Box<Self>, app: Box<dyn ApplicationHandler>) -> Result<(), EventLoopError> {
        self.register_app(app);
        Ok(())
    }

    fn into_register(
        self: Box<Self>,
    ) -> Result<Box<dyn EventLoopExtRegister>, Box<dyn EventLoopProvider>> {
        Ok(self)
    }

    fn into_never_return(
        self: Box<Self>,
    ) -> Result<Box<dyn EventLoopExtNeverReturn>, Box<dyn EventLoopProvider>> {
        Err(self)
    }

    fn create_proxy(&self) -> CoreEventLoopProxy {
        self.window_target().create_proxy()
    }

    fn owned_display_handle(&self) -> CoreOwnedDisplayHandle {
        self.window_target().owned_display_handle()
    }

    fn rwh_06_handle(&self) -> &dyn rwh_06::HasDisplayHandle {
        self.window_target().rwh_06_handle()
    }

    fn listen_device_events(&self, allowed: DeviceEvents) {
        self.window_target().listen_device_events(allowed);
    }

    fn set_control_flow(&self, control_flow: ControlFlow) {
        self.window_target().set_control_flow(control_flow);
    }

    fn create_custom_cursor(
        &self,
        source: CustomCursorSource,
    ) -> Result<CustomCursor, CustomCursorError> {
        self.window_target().create_custom_cursor(source)
    }
}

impl EventLoopExtRegister for EventLoop {
    fn register_app(self: Box<Self>, app: Box<dyn ApplicationHandler>) {
        let host = self.openharmony_app.clone();
        let wake_app = host.clone();
        let mut running = Some((*self, app));
        host.run_loop(move |event| {
            let Some((backend, app)) = running.as_mut() else {
                return;
            };
            // Ends the wake turn even if the handler unwinds, so `in_turn` can never stick.
            struct WakeTurn<'a> {
                wake: Arc<crate::main_wake::MainWake>,
                app: &'a OpenHarmonyApp,
                closing: bool,
            }
            impl Drop for WakeTurn<'_> {
                fn drop(&mut self) {
                    crate::frame::end_wake_turn(&self.wake, self.app, !self.closing);
                }
            }
            let wake = backend.window_target.main_wake.clone();
            wake.begin_turn();
            let mut turn = WakeTurn {
                wake,
                app: &wake_app,
                closing: false,
            };
            let destroyed = matches!(event, MainEvent::Destroy);
            backend.single_iteration(event, app.as_mut());
            if backend.window_target.exiting() {
                // System teardown already owns the Ability lifecycle. Only an explicit
                // application exit requests the host's process-termination command.
                if !destroyed {
                    let bridge = backend.openharmony_app.bridge();
                    crate::task::spawn(async move {
                        use crate::plugins::app_control::{
                            AppControlBridgePlugin, TerminateRequest, TerminateResponse,
                        };
                        let result = async {
                            bridge?
                                .call_sync_from_worker::<
                                    AppControlBridgePlugin,
                                    TerminateRequest,
                                    TerminateResponse,
                                >("terminate", TerminateRequest { code: 0 })
                                .await
                        }
                        .await;
                        if let Err(error) = result {
                            warn!("OHOS terminate: {error}");
                        }
                    });
                }
                // The Ability keeps its callback. Release the timer and window table too.
                running.take();
            }
            turn.closing = destroyed || running.is_none();
        });
    }
}

impl rwh_06::HasDisplayHandle for EventLoop {
    fn display_handle(&self) -> Result<rwh_06::DisplayHandle<'_>, rwh_06::HandleError> {
        self.window_target.display_handle()
    }
}

pub struct EventLoopProxy {
    wake_up: AtomicBool,
    main_wake: Arc<crate::main_wake::MainWake>,
}

impl fmt::Debug for EventLoopProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventLoopProxy")
            .field("wake_up", &self.wake_up)
            .finish_non_exhaustive()
    }
}

impl EventLoopProxy {
    pub fn new(app: OpenHarmonyApp) -> Self {
        Self {
            wake_up: AtomicBool::new(false),
            main_wake: crate::frame::main_wake(&app),
        }
    }
}

impl EventLoopProxyProvider for EventLoopProxy {
    fn wake_up(&self) {
        self.wake_up.store(true, Ordering::Release);
        self.main_wake.notify();
    }
}

impl fmt::Debug for ActiveEventLoop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActiveEventLoop")
            .field("control_flow", &self.control_flow)
            .field("exiting", &self.exit)
            .finish_non_exhaustive()
    }
}

pub struct ActiveEventLoop {
    // WindowCloseSubscription is UI-thread-local. Window itself is Send + Sync.
    close_handlers: RefCell<HashMap<WindowId, crate::plugins::window::WindowCloseSubscription>>,
    pub(crate) app: OpenHarmonyApp,
    main_wake: Arc<crate::main_wake::MainWake>,
    visible: Cell<bool>,
    control_flow: Cell<ControlFlow>,
    exit: Cell<bool>,
    event_loop_proxy: Arc<EventLoopProxy>,
    shared: Arc<SharedWindowState>,
    windows: Mutex<HashMap<WindowId, Arc<SharedWindowState>>>,
    drag_drop: Arc<Mutex<crate::drag_drop::DragDrop>>,
    device_events: Cell<DeviceEvents>,
    clipboard: RefCell<Option<crate::clipboard::Offer>>,
    root_claimed: Arc<AtomicBool>,
}

impl ActiveEventLoop {
    fn owns(&self, id: WindowId) -> bool {
        id != GLOBAL_WINDOW || self.root_claimed.load(Ordering::Acquire)
    }
}

impl RootActiveEventLoop for ActiveEventLoop {
    fn start_drag(
        &self,
        source: WindowId,
        send_data: Box<dyn DataTransferSend>,
        actions: &[winit_core::event_loop::DndAction],
        icon: Option<winit_core::event_loop::DragIcon>,
    ) -> Result<DataTransferId, TransferError> {
        if !actions.iter().any(|action| {
            matches!(
                action,
                winit_core::event_loop::DndAction::Copy | winit_core::event_loop::DndAction::Move
            )
        }) {
            return Err(TransferError::NotSupported(NotSupportedError::new(
                "OHOS drags support Copy or Move",
            )));
        }
        let encoded = crate::transfer::encode_outgoing_drag_with(&*send_data, |uri| {
            crate::drag_drop::file_path(uri).is_some_and(|p| p.is_dir())
        })?;
        let preview = icon
            .map(|icon| {
                let image = icon.icon.cast_ref::<winit_core::icon::RgbaIcon>().ok_or(
                    NotSupportedError::new("OHOS drag previews require an RGBA icon"),
                )?;
                let preview = openharmony_ability::DragPreview {
                    rgba: image.buffer().to_vec(),
                    width: image.width(),
                    height: image.height(),
                    hotspot_x: -(icon.offset_x as f32),
                    hotspot_y: -(icon.offset_y as f32),
                };
                preview
                    .validate()
                    .map_err(|error| OsError::new(line!(), file!(), error.reason.clone()))?;
                Ok::<_, TransferError>(preview)
            })
            .transpose()?;
        let records = encoded
            .into_iter()
            .map(|entries| {
                openharmony_ability::DragRecord::new(
                    entries
                        .into_iter()
                        .map(|entry| match entry {
                            crate::transfer::OutgoingEntry::FileUri { uri, directory } => {
                                openharmony_ability::DragEntry::FileUri { uri, directory }
                            }
                            crate::transfer::OutgoingEntry::Hyperlink(url) => {
                                openharmony_ability::DragEntry::Hyperlink {
                                    url,
                                    description: String::new(),
                                }
                            }
                            crate::transfer::OutgoingEntry::PlainText(text) => {
                                openharmony_ability::DragEntry::PlainText(text)
                            }
                            crate::transfer::OutgoingEntry::Html(html) => {
                                openharmony_ability::DragEntry::Html(html)
                            }
                            crate::transfer::OutgoingEntry::Bytes { mime, data } => {
                                openharmony_ability::DragEntry::Bytes { format: mime, data }
                            }
                        })
                        .collect(),
                )
            })
            .collect();
        crate::drag_drop::start_drag_with_options(
            &self.app,
            source,
            records,
            actions.to_vec(),
            preview,
        )
    }

    fn create_proxy(&self) -> CoreEventLoopProxy {
        CoreEventLoopProxy::new(self.event_loop_proxy.clone())
    }

    fn create_window(
        &self,
        window_attributes: WindowAttributes,
    ) -> Result<Box<dyn CoreWindow>, CreateWindowError> {
        Ok(Box::new(Window::new(self, window_attributes)?))
    }

    fn clipboard(&self) -> Result<Option<DataTransferId>, TransferError> {
        if let Some(offer) = self
            .clipboard
            .borrow()
            .as_ref()
            .filter(|offer| offer.current())
        {
            return Ok(Some(offer.id));
        }
        let offer = crate::clipboard::Offer::read()?;
        let id = offer.as_ref().map(|offer| offer.id);
        self.clipboard.replace(offer);
        Ok(id)
    }

    fn set_clipboard(&self, data: Box<dyn DataTransferSend>) -> Result<(), TransferError> {
        crate::clipboard::write(&*data)?;
        self.clipboard.take();
        Ok(())
    }

    fn data_transfer(&self, id: DataTransferId) -> Result<Box<dyn DataTransfer>, UnknownTransfer> {
        if let Some(offer) = self
            .clipboard
            .borrow()
            .as_ref()
            .filter(|offer| offer.id == id)
        {
            return if offer.current() {
                Ok(Box::new(offer.clone()))
            } else {
                Err(UnknownTransfer(id))
            };
        }
        self.drag_drop.lock().unwrap().data(id)
    }
    fn fetch_data_transfer(
        &self,
        id: DataTransferId,
        ty: &dyn TransferType,
    ) -> Result<AsyncRequestSerial, FetchError> {
        let offer = self
            .clipboard
            .borrow()
            .as_ref()
            .filter(|offer| offer.id == id)
            .cloned();
        let serial = if let Some(offer) = offer {
            // Pin the destination to this window instance before reading the data.
            // Reclaiming the root ID must not deliver to a different window.
            let target = self
                .windows
                .lock()
                .unwrap()
                .iter()
                .find_map(|(&id, shared)| {
                    let state = shared.lock();
                    (self.owns(id)
                        && state.focused
                        && !state.lifecycle.closed
                        && !state.lifecycle.dropped_by_app)
                        .then(|| shared.clone())
                })
                .ok_or_else(|| OsError::new(line!(), file!(), "no focused OHOS window"))?;
            let value = offer.fetch(ty)?;
            let serial = AsyncRequestSerial::get();
            target
                .lock()
                .clipboard_events
                .push(event::WindowEvent::DataTransferReceived { id, serial, value });
            serial
        } else {
            self.drag_drop.lock().unwrap().fetch(id, ty)?
        };
        self.main_wake.notify();
        Ok(serial)
    }
    fn set_valid_dnd_actions(
        &self,
        id: DataTransferId,
        actions: &[winit_core::event_loop::DndAction],
    ) -> Result<(), UnknownTransfer> {
        self.drag_drop.lock().unwrap().accept(id, actions)
    }

    fn create_custom_cursor(
        &self,
        source: CustomCursorSource,
    ) -> Result<CustomCursor, CustomCursorError> {
        match source {
            CustomCursorSource::Image(image) if image.width() <= 256 && image.height() <= 256 => {
                Ok(CustomCursor(Arc::new(crate::cursor::ImageCursor(image))))
            }
            CustomCursorSource::Animation(animation)
                if !animation.duration().is_zero()
                    && animation
                        .cursors()
                        .iter()
                        .all(|frame| frame.cast_ref::<crate::cursor::ImageCursor>().is_some()) =>
            {
                Ok(CustomCursor(Arc::new(crate::cursor::AnimatedCursor(
                    animation,
                ))))
            }
            _ => Err(CustomCursorError::UnsupportedSource),
        }
    }

    fn available_monitors(&self) -> Box<dyn Iterator<Item = CoreMonitorHandle>> {
        Box::new(crate::monitor::all().into_iter())
    }

    fn primary_monitor(&self) -> Option<CoreMonitorHandle> {
        crate::monitor::current(None)
    }

    fn system_theme(&self) -> Option<Theme> {
        self.shared.lock().theme
    }

    fn listen_device_events(&self, allowed: DeviceEvents) {
        self.device_events.set(allowed);
    }

    fn set_control_flow(&self, control_flow: ControlFlow) {
        self.control_flow.set(control_flow)
    }

    fn control_flow(&self) -> ControlFlow {
        self.control_flow.get()
    }

    fn exit(&self) {
        self.exit.set(true)
    }

    fn exiting(&self) -> bool {
        self.exit.get()
    }

    fn owned_display_handle(&self) -> CoreOwnedDisplayHandle {
        CoreOwnedDisplayHandle::new(Arc::new(OwnedDisplayHandle))
    }

    fn rwh_06_handle(&self) -> &dyn rwh_06::HasDisplayHandle {
        self
    }
}

impl rwh_06::HasDisplayHandle for ActiveEventLoop {
    fn display_handle(&self) -> Result<rwh_06::DisplayHandle<'_>, rwh_06::HandleError> {
        let raw = rwh_06::OhosDisplayHandle::new();
        Ok(unsafe { rwh_06::DisplayHandle::borrow_raw(raw.into()) })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OwnedDisplayHandle;

impl rwh_06::HasDisplayHandle for OwnedDisplayHandle {
    fn display_handle(&self) -> Result<rwh_06::DisplayHandle<'_>, rwh_06::HandleError> {
        let raw = rwh_06::OhosDisplayHandle::new();
        Ok(unsafe { rwh_06::DisplayHandle::borrow_raw(raw.into()) })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PlatformSpecificWindowAttributes {
    pub(crate) independent: Option<bool>,
    pub(crate) background_color: Option<u32>,
}

impl PlatformSpecificWindowAttributes {
    /// Overrides whether a non-root top-level `WindowType::Window` requests an independent
    /// OS-level `UIAbility` window (`NativeWindowAbility`) instead of a `WindowStage` sub-window.
    ///
    /// By default (`None`), non-modal parentless `WindowType::Window` windows automatically
    /// request an independent desktop window in PC/`2in1` mode and fall back to a `WindowStage`
    /// sub-window in Phone mode. Pass `false` to explicitly request an owned child sub-window in
    /// PC mode; pass `true` to require an independent top-level window (rejecting modal,
    /// parented, or non-`WindowType::Window` attributes with
    /// [`CreateWindowError::InvalidAttribute`]).
    pub fn with_independent(mut self, independent: bool) -> Self {
        self.independent = Some(independent);
        self
    }

    pub fn with_background_color(mut self, color: Option<u32>) -> Self {
        self.background_color = color;
        self
    }
}

impl window::PlatformWindowAttributes for PlatformSpecificWindowAttributes {
    fn box_clone(&self) -> Box<dyn window::PlatformWindowAttributes> {
        Box::new(*self)
    }
}

impl fmt::Debug for Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Window")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

pub struct Window {
    window_type: WindowType,
    app: OpenHarmonyApp,
    main_wake: Arc<crate::main_wake::MainWake>,
    // WindowHandle borrows this Window, while the renderer may detach sooner.
    borrowed_windows: Mutex<Vec<ohos_native_window_binding::NativeWindow>>,
    shared: Arc<SharedWindowState>,
    id: WindowId,
    root_claimed: Arc<AtomicBool>,
    drag_drop: Arc<Mutex<crate::drag_drop::DragDrop>>,
}

impl Window {
    pub(crate) fn new(
        el: &ActiveEventLoop,
        mut attrs: window::WindowAttributes,
    ) -> Result<Self, CreateWindowError> {
        let (parent_id, parent) = match attrs.parent_window() {
            Some(rwh_06::RawWindowHandle::OhosNdk(handle)) => {
                let found = el
                    .windows
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(wid, _)| {
                        el.app
                            .native_window_for(wid.into_raw() as i64)
                            .is_some_and(|nw| nw.raw() == handle.native_window.as_ptr())
                    })
                    .map(|(wid, shared)| (*wid, shared.clone()));
                match found {
                    Some((wid, shared)) => (Some(wid.into_raw() as i64), Some(shared)),
                    None => {
                        return Err(CreateWindowError::InvalidAttribute(
                            winit_core::error::InvalidInput::new(
                                "Expected an active OHOS window from this event loop as parent",
                            ),
                        ))
                    }
                }
            }
            Some(_) => {
                return Err(CreateWindowError::InvalidAttribute(
                    winit_core::error::InvalidInput::new(
                        "Expected an OHOS NDK window handle as parent",
                    ),
                ))
            }
            None => (None, None),
        };
        let ohos_attrs = attrs
            .platform
            .as_deref()
            .and_then(|p| p.cast_ref::<PlatformSpecificWindowAttributes>())
            .copied()
            .unwrap_or_default();
        if ohos_attrs.independent == Some(true)
            && (parent.is_some() || attrs.window_type != WindowType::Window || attrs.modal)
        {
            return Err(CreateWindowError::InvalidAttribute(
                winit_core::error::InvalidInput::new(
                    "Independent OHOS windows must be non-modal top-level WindowType::Window without a parent",
                ),
            ));
        }
        match attrs.window_type {
            WindowType::Window => (),
            WindowType::Popup if parent.is_none() => {
                return Err(CreateWindowError::PopupNotSupported)
            }
            WindowType::Dialog if parent.is_none() => {
                return Err(CreateWindowError::DialogNotSupported)
            }
            WindowType::Popup => {
                attrs.decorations = false;
                attrs.resizable = false;
            }
            WindowType::Dialog => (),
            _ => {
                return Err(CreateWindowError::InvalidAttribute(
                    winit_core::error::InvalidInput::new("Unknown window type"),
                ))
            }
        }

        let root = parent.is_none() && !el.root_claimed.swap(true, Ordering::AcqRel);
        let origin = parent
            .as_ref()
            .map(|p| p.lock().content_origin())
            .unwrap_or_default();
        let target_display = match &attrs.fullscreen {
            Some(Fullscreen::Borderless(Some(monitor)) | Fullscreen::Exclusive(monitor, _))
                if !root && parent.is_none() =>
            {
                Some(monitor.native_id())
            }
            _ => None,
        };
        let display_id = target_display
            .or_else(|| parent.as_ref().and_then(|p| p.lock().display_id))
            .or_else(|| u64::try_from(el.app.config().display_id).ok());
        let monitor = crate::monitor::current(display_id);
        let scale = display_scale(&el.app, monitor.as_ref());
        if let Some(rules) = &attrs.positioner {
            let size = attrs
                .surface_size
                .map(|s| s.to_physical::<u32>(scale))
                .unwrap_or_else(|| {
                    if root {
                        el.windows.lock().unwrap()[&GLOBAL_WINDOW]
                            .lock()
                            .surface_size
                    } else {
                        PhysicalSize::new(800, 600)
                    }
                });
            let display = monitor
                .and_then(|m| m.current_video_mode())
                .map(|m| m.size());
            let (pos, constrained) = placement::place(rules, scale, size, origin, display);
            attrs.position = Some(pos.into());
            if constrained != size {
                attrs.surface_size = Some(constrained.into());
            }
        }

        let independent = !root
            && ohos_attrs.independent.unwrap_or(
                parent.is_none() && attrs.window_type == WindowType::Window && !attrs.modal,
            );
        let visibility = placement::initial_visibility(
            root,
            attrs.visible,
            attrs.content_protected,
            independent,
        );
        let id = if root {
            GLOBAL_WINDOW
        } else {
            let size = placement::initial_window_size(attrs.surface_size, scale)
                .map(|(width, height)| openharmony_ability::Size { width, height });
            let position =
                placement::initial_window_position(attrs.position, origin, parent.is_some(), scale)
                    .map(|pos| openharmony_ability::WindowPosition { x: pos.x, y: pos.y });
            let id = el
                .app
                .create_os_window(openharmony_ability::window::WindowCreateParams {
                    name: attrs.title.clone(),
                    native_module_name: el.app.module_name(),
                    display_id: target_display.and_then(|id| i64::try_from(id).ok()),
                    size,
                    position,
                    show: visibility.create_show,
                    focus: attrs.active,
                    modal: attrs.window_type == WindowType::Dialog && attrs.modal,
                    decorations: attrs.decorations,
                    independent,
                    transparent: attrs.transparent,
                    background_color: (!attrs.transparent)
                        .then_some(ohos_attrs.background_color)
                        .flatten(),
                    parent_window_id: parent_id,
                    ..Default::default()
                })
                .map_err(|err| {
                    CreateWindowError::Os(OsError::new(
                        line!(),
                        file!(),
                        std::io::Error::other(err.to_string()),
                    ))
                })?;
            WindowId::from_raw(id as usize)
        };
        let shared = if root {
            let shared = el
                .windows
                .lock()
                .unwrap()
                .get(&GLOBAL_WINDOW)
                .unwrap()
                .clone();
            let mut state = shared.lock();
            if state.lifecycle.dropped_by_app {
                // Preserve platform facts only. Old tasks still refer to the old Arc.
                let fresh = Arc::new(SharedWindowState::new(&el.app, 0, el.visible.get()));
                {
                    let mut next = fresh.lock();
                    next.focused = state.focused;
                    next.scale_factor = state.scale_factor;
                    next.lifecycle.surface_available = state.lifecycle.surface_available;
                    if next.lifecycle.surface_available {
                        fresh
                            .frame
                            .attach_surface(el.app.native_window_for(0).map(|w| w.raw()));
                        next.redraw_pending = true;
                    }
                }
                drop(state);
                shared.release_cursor_grab();
                el.windows
                    .lock()
                    .unwrap()
                    .insert(GLOBAL_WINDOW, fresh.clone());
                fresh
            } else {
                state.focus_emitted = false;
                drop(state);
                shared
            }
        } else {
            let shared = Arc::new(SharedWindowState::new(
                &el.app,
                id.into_raw() as i64,
                independent || el.visible.get(),
            ));
            {
                let mut state = shared.lock();
                state.parent = parent.as_ref().map(Arc::downgrade);
                state.display_id = display_id;
                state.scale_factor = scale;
                state.independent = independent;
            }
            el.windows.lock().unwrap().insert(id, shared.clone());
            shared
        };
        let window = Self {
            window_type: attrs.window_type,
            app: el.app.clone(),
            main_wake: el.main_wake.clone(),
            shared,
            id,
            root_claimed: el.root_claimed.clone(),
            drag_drop: el.drag_drop.clone(),
            borrowed_windows: Default::default(),
        };
        // The root ID can be reused. Bind close requests to this owner only.
        let weak = Arc::downgrade(&window.shared);
        let wake = el.main_wake.clone();
        let subscription =
            crate::plugins::window::on_window_close_requested(id.into_raw() as i64, move || {
                weak.upgrade()
                    .is_some_and(|shared| shared.request_close(&wake))
            });
        el.close_handlers.borrow_mut().insert(id, subscription);
        // The HAR already waits for creation in requireWindow and destroy-window.
        // Enqueue initial values before the caller can submit a newer value.
        if !root && visibility.defer_materialization {
            let mut state = window.shared.lock();
            state.deferred_tasks = Some(Vec::new());
            state.host_materialized = false;
        }
        window.configure(attrs, ohos_attrs, visibility);
        Ok(window)
    }

    fn configure(
        &self,
        attrs: WindowAttributes,
        ohos_attrs: PlatformSpecificWindowAttributes,
        visibility: placement::InitialVisibility,
    ) {
        let window = self;
        {
            let mut state = self.shared.lock();
            if attrs.window_type == WindowType::Popup {
                state.popup = Some(Popup {
                    offset: attrs
                        .position
                        .map(|p| p.to_physical(state.scale_factor))
                        .unwrap_or_default(),
                    active: attrs.active,
                });
            }
            state.positioner = attrs.positioner.unwrap_or_default();
            state.shown = visibility.shown;
            state.privacy_pending = attrs.content_protected;
            state.resizable = attrs.resizable;
            state.enabled_buttons = attrs.enabled_buttons;
            state.background_color = ohos_attrs.background_color;
            state.min_size = attrs
                .min_surface_size
                .map(|size| size.to_physical(state.scale_factor));
            state.max_size = attrs
                .max_surface_size
                .map(|size| size.to_physical(state.scale_factor));
            state.resize_increments = attrs
                .surface_resize_increments
                .map(|size| size.to_physical(state.scale_factor));
            self.shared.sync_active(&state);
        }
        if attrs.content_protected {
            let show_after_privacy = visibility.show_after_privacy;
            let wake = self.main_wake.clone();
            window.command(
                "protect initial content",
                move |client, state, id| async move {
                    let res = client.set_window_privacy_mode(id, true).await;
                    {
                        let mut locked = state.lock();
                        locked.privacy_pending = false;
                        state.sync_active(&locked);
                    }
                    wake.notify();
                    if show_after_privacy {
                        client.show_window(id).await?;
                    }
                    res?;
                    Ok(())
                },
            );
        }
        // This bridge operation awaits WindowManager registration. The following
        // title, limits and button operations require an already registered ID.
        window.set_decorations(attrs.decorations);
        if attrs.window_type == WindowType::Popup && !attrs.active {
            window.command("non-activating popup", |client, _, id| async move {
                client.set_window_focusable(id, false).await
            });
        }
        window.set_title(&attrs.title);
        window.apply_buttons(!attrs.resizable);
        window.apply_limits();
        if self.id == GLOBAL_WINDOW {
            // OHOS color mode belongs to the Ability, including its children.
            if attrs.preferred_theme.is_some() {
                window.set_theme(attrs.preferred_theme);
            }
            // Do not minimize `GLOBAL_WINDOW` when `attrs.visible` is `false`: OpenHarmony's
            // UIAbility already creates and displays the root window before `can_create_surfaces`
            // runs, and minimizing it during `Window::new` hides a freshly launched Ability and
            // blocks initial `RedrawRequested` presentation for frameworks (such as `eframe` /
            // `wgpu`) that create hidden windows before first paint. Explicit runtime
            // `Window::set_visible(false)` still minimizes the root window later.
        }
        if attrs.window_level != WindowLevel::Normal {
            window.set_window_level(attrs.window_level);
        }
        if attrs.cursor != Cursor::default() {
            window.set_cursor(attrs.cursor);
        }
        if attrs.window_icon.is_some() {
            window.set_window_icon(attrs.window_icon.clone());
        }
        if attrs.transparent {
            window.set_transparent(true);
        } else if self.id == GLOBAL_WINDOW {
            if let Some(color) = ohos_attrs.background_color {
                window.command("window background", move |client, _, id| async move {
                    client.set_window_background_color(id, color).await
                });
            }
        }
        if attrs.blur {
            window.set_blur(true);
        }
        if attrs.maximized {
            window.set_maximized(true);
        }
        if let Some(fullscreen) = attrs.fullscreen {
            window.set_fullscreen(Some(fullscreen));
        }
        if let Some(size) = attrs.surface_size {
            let _ = window.request_surface_size(size);
        }
        if self.id == GLOBAL_WINDOW {
            if let Some(position) = attrs.position {
                window.set_outer_position(position);
            }
        }
        window.command("resolve window id", |client, state, id| async move {
            let id = client.get_real_window_id(id).await?;
            let real_id = i32::try_from(id).ok();
            let display_id = real_id.and_then(window_display);
            let mut locked = state.lock();
            locked.real_window_id = real_id;
            if display_id.is_some() {
                locked.display_id = display_id;
            }
            Ok(())
        });
    }

    fn command<F, Fut>(&self, name: &'static str, operation: F)
    where
        F: FnOnce(crate::plugins::window::WindowClient, Arc<SharedWindowState>, i64) -> Fut
            + Send
            + 'static,
        Fut: std::future::Future<Output = openharmony_ability::napi_ohos::Result<()>>
            + Send
            + 'static,
    {
        let client = crate::plugins::window::WindowClient::new(&self.app);
        let state = self.shared.clone();
        let id = self.id.into_raw() as i64;
        self.shared.enqueue(async move {
            {
                let locked = state.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            let result = match client {
                Ok(client) => operation(client, state, id).await,
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                warn!("OHOS {name}: {error}");
            }
        });
    }

    fn ensure_materialized(&self) -> bool {
        let mut state = self.shared.lock();
        self.ensure_materialized_locked(&mut state).0
    }

    fn ensure_materialized_locked(&self, state: &mut WindowState) -> (bool, bool) {
        let Some(pending) = state.deferred_tasks.take() else {
            return (false, false);
        };
        let had_deferred_minimized = std::mem::replace(&mut state.deferred_minimized, false);
        state.shown = true;
        state.redraw_pending = true;
        self.shared.sync_active(state);
        let client = crate::plugins::window::WindowClient::new(&self.app);
        let shared = self.shared.clone();
        let id = self.id.into_raw() as i64;
        self.shared.commands.push(async move {
            {
                let locked = shared.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            let result = match client {
                Ok(client) => client.show_window(id).await,
                Err(error) => Err(error),
            };
            match result {
                Ok(()) => {
                    let mut locked = shared.lock();
                    locked.host_materialized = true;
                    locked.minimized = false;
                    shared.sync_active(&locked);
                }
                Err(error) => warn!("OHOS show window: {error}"),
            }
        });
        for task in pending {
            self.shared.commands.push(task);
        }
        (true, had_deferred_minimized)
    }

    fn apply_limits(&self) {
        let state = self.shared.lock();
        let min = state.min_size.unwrap_or_default();
        let max = state.max_size.unwrap_or_default();
        drop(state);
        self.command("window size limits", move |client, _, id| async move {
            client
                .set_window_limits(
                    id,
                    min.width.into(),
                    min.height.into(),
                    max.width.into(),
                    max.height.into(),
                )
                .await
        });
    }

    fn apply_buttons(&self, apply_root_resizable: bool) {
        if self.id == GLOBAL_WINDOW {
            if apply_root_resizable {
                self.command("window controls", |client, state, id| async move {
                    let resizable = state.lock().resizable;
                    let _ = client.set_resize_by_drag(id, resizable).await;
                    Ok(())
                });
            }
            return;
        }
        self.command("window controls", |client, state, id| async move {
            let (buttons, resizable) = {
                let locked = state.lock();
                (locked.enabled_buttons, locked.resizable)
            };
            let flags = i32::from(buttons.contains(WindowButtons::CLOSE))
                | (i32::from(buttons.contains(WindowButtons::MAXIMIZE)) << 1)
                | (i32::from(buttons.contains(WindowButtons::MINIMIZE)) << 2)
                | (i32::from(resizable) << 3);
            let _ = client.set_window_decoration_flags(id, flags).await;
            client.set_resize_by_drag(id, resizable).await
        });
    }

    fn run_on_main_thread(
        &self,
        context: &'static str,
        task: impl FnOnce() + Send + 'static,
    ) -> bool {
        if self.app.is_main_thread() {
            task();
            return true;
        }
        match self
            .app
            .main_thread()
            .and_then(|scheduler| scheduler.dispatch(task))
        {
            Ok(()) => true,
            Err(error) => {
                warn!("Cannot marshal OHOS {context} onto UI thread: {error}");
                false
            }
        }
    }

    pub fn request_redraw(&self) {
        self.shared.request_redraw();
    }

    pub fn scale_factor(&self) -> f64 {
        self.shared.lock().scale_factor
    }

    pub fn take_ime_edits(&self) -> Vec<crate::ImeEdit> {
        let mut state = self.shared.lock();
        state.native_ime_edits = true;
        std::mem::take(&mut state.ime_edits)
    }

    pub fn config(&self) -> Configuration {
        self.app.config()
    }

    pub fn content_rect(&self) -> Rect {
        self.app.content_rect_for(self.id.into_raw() as i64)
    }

    pub fn openharmony_app(&self) -> &OpenHarmonyApp {
        &self.app
    }

    pub fn real_window_id(&self) -> Option<i32> {
        self.shared.lock().real_window_id
    }

    pub fn set_background_color(&self, color: u32) {
        self.shared.lock().background_color = Some(color);
        self.command("window background", move |client, _, id| async move {
            client.set_window_background_color(id, color).await
        });
    }

    pub fn raw_window_handle_rwh_06(&self) -> Result<rwh_06::RawWindowHandle, rwh_06::HandleError> {
        let unavailable = rwh_06::HandleError::Unavailable;
        let state = self.shared.lock();
        if !state.lifecycle.surface_available || state.lifecycle.closed {
            return Err(unavailable);
        }
        let ptr = self
            .app
            .native_window_for(self.id.into_raw() as i64)
            .and_then(|window| std::ptr::NonNull::new(window.raw()))
            .ok_or(rwh_06::HandleError::Unavailable)?;
        if !self
            .shared
            .frame
            .retain_handle(ptr, &mut self.borrowed_windows.lock().unwrap())
        {
            return Err(unavailable);
        }
        Ok(rwh_06::OhosNdkWindowHandle::new(ptr).into())
    }

    fn raw_display_handle_rwh_06(&self) -> Result<rwh_06::RawDisplayHandle, rwh_06::HandleError> {
        Ok(rwh_06::RawDisplayHandle::Ohos(
            rwh_06::OhosDisplayHandle::new(),
        ))
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let (never_materialized, dropped_tasks) = {
            let mut state = self.shared.lock();
            if state.lifecycle.closed {
                return;
            }
            state.lifecycle.dropped_by_app = true;
            let dropped_tasks = state.deferred_tasks.take();
            let never_materialized = self.id != GLOBAL_WINDOW && dropped_tasks.is_some();
            if never_materialized {
                state.deferred_dropped = true;
            }
            state.clipboard_events.clear();
            state.cursor_animation = None;
            state.redraw_pending = false;
            state.dragging = None;
            state.move_request.cancel();
            self.shared.sync_active(&state);
            self.shared.geometry.cancel();
            (never_materialized, dropped_tasks)
        };
        drop(dropped_tasks);
        self.drag_drop.lock().unwrap().discard_window(self.id);
        let id = self.id;
        if self.app.is_main_thread() {
            crate::drag_drop::cancel_outgoing(Some(id));
        } else if let Ok(scheduler) = self.app.main_thread() {
            let _ = scheduler.dispatch(move || crate::drag_drop::cancel_outgoing(Some(id)));
        }
        if self.id == GLOBAL_WINDOW {
            // The host keeps its root XComponent. Only the winit owner goes away.
            self.root_claimed.store(false, Ordering::Release);
            self.main_wake.notify();
        } else {
            let client = crate::plugins::window::WindowClient::new(&self.app);
            let shared = self.shared.clone();
            let wake = self.main_wake.clone();
            let id = self.id.into_raw() as i64;
            self.shared.commands.push(async move {
                let result = match client {
                    Ok(client) => client.destroy_window(id).await,
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    warn!("OHOS destroy window: {error}");
                }
                let notify = {
                    let mut locked = shared.lock();
                    if !locked.host_materialized && !locked.lifecycle.closed {
                        locked.deferred_dropped = true;
                        true
                    } else {
                        false
                    }
                };
                if notify {
                    wake.notify();
                }
            });
            if never_materialized {
                self.main_wake.notify();
            }
        }
    }
}

impl rwh_06::HasDisplayHandle for Window {
    fn display_handle(&self) -> Result<rwh_06::DisplayHandle<'_>, rwh_06::HandleError> {
        let raw = self.raw_display_handle_rwh_06()?;
        unsafe { Ok(rwh_06::DisplayHandle::borrow_raw(raw)) }
    }
}

impl rwh_06::HasWindowHandle for Window {
    fn window_handle(&self) -> Result<rwh_06::WindowHandle<'_>, rwh_06::HandleError> {
        let raw = self.raw_window_handle_rwh_06()?;
        // SAFETY: borrowed_windows keeps the native object alive for &self.
        // Rendering still has to stop at destroy_surfaces.
        unsafe { Ok(rwh_06::WindowHandle::borrow_raw(raw)) }
    }
}

impl CoreWindow for Window {
    fn window_type(&self) -> WindowType {
        self.window_type
    }

    fn positioner(&self) -> WindowPositioner {
        self.shared.lock().positioner
    }

    fn set_positioner(&self, positioner: WindowPositioner) {
        let (scale, size, origin) = {
            let mut state = self.shared.lock();
            state.positioner = positioner;
            (
                state.scale_factor,
                state.pending_surface_size.unwrap_or(state.surface_size),
                state.parent_origin(),
            )
        };
        let display = self
            .current_monitor()
            .and_then(|m| m.current_video_mode())
            .map(|m| m.size());
        let (position, constrained) = placement::place(&positioner, scale, size, origin, display);
        if size != constrained {
            self.shared.request_size(&self.app, self.id, constrained);
        }
        self.set_outer_position(position.into());
    }

    fn id(&self) -> WindowId {
        self.id
    }

    fn primary_monitor(&self) -> Option<CoreMonitorHandle> {
        crate::monitor::current(None)
    }

    fn available_monitors(&self) -> Box<dyn Iterator<Item = CoreMonitorHandle>> {
        Box::new(crate::monitor::all().into_iter())
    }

    fn current_monitor(&self) -> Option<CoreMonitorHandle> {
        crate::monitor::current(self.shared.lock().display_id)
    }

    fn scale_factor(&self) -> f64 {
        self.shared.lock().scale_factor
    }

    fn request_redraw(&self) {
        Window::request_redraw(self);
    }

    fn pre_present_notify(&self) {}

    fn surface_position(&self) -> PhysicalPosition<i32> {
        self.shared.lock().surface_position
    }

    fn outer_position(&self) -> Result<PhysicalPosition<i32>, RequestError> {
        let state = self.shared.lock();
        Ok(placement::relative(state.parent_origin(), state.position))
    }

    fn set_outer_position(&self, position: Position) {
        let position = {
            let mut state = self.shared.lock();
            let offset = position.to_physical(state.scale_factor);
            if let Some(popup) = &mut state.popup {
                popup.offset = offset;
            }
            placement::absolute(state.parent_origin(), offset)
        };
        self.command("move window", move |client, _, id| async move {
            client
                .move_window_to(id, position.x.into(), position.y.into())
                .await
        });
    }

    fn surface_size(&self) -> PhysicalSize<u32> {
        self.shared.lock().surface_size
    }

    fn request_surface_size(&self, size: Size) -> Option<PhysicalSize<u32>> {
        let size = size.to_physical::<u32>(self.scale_factor());
        self.shared.request_size(&self.app, self.id, size);
        None
    }

    fn outer_size(&self) -> PhysicalSize<u32> {
        self.shared.lock().outer_size
    }

    fn safe_area(&self) -> PhysicalInsets<u32> {
        let window_id = self.id.into_raw() as i64;
        let content = self.app.content_rect_for(window_id);
        let rect = |r: Rect| (r.left, r.top, r.width, r.height);
        crate::safe_area::compute_safe_area(
            rect(content),
            self.app
                .avoid_areas_for(window_id)
                .into_iter()
                .map(|(area_type, area)| crate::safe_area::RawAvoidArea {
                    visible: area.visible,
                    is_cutout: matches!(area_type, AvoidAreaType::Cutout),
                    is_keyboard: matches!(area_type, AvoidAreaType::Keyboard),
                    top: rect(area.top_rect),
                    left: rect(area.left_rect),
                    bottom: rect(area.bottom_rect),
                    right: rect(area.right_rect),
                }),
        )
    }

    fn set_min_surface_size(&self, size: Option<Size>) {
        let size = size.map(|size| size.to_physical(self.scale_factor()));
        self.shared.lock().min_size = size;
        self.apply_limits();
    }

    fn set_max_surface_size(&self, size: Option<Size>) {
        let size = size.map(|size| size.to_physical(self.scale_factor()));
        self.shared.lock().max_size = size;
        self.apply_limits();
    }

    fn surface_resize_increments(&self) -> Option<PhysicalSize<u32>> {
        self.shared.lock().resize_increments
    }

    fn set_surface_resize_increments(&self, increments: Option<Size>) {
        let increments = increments.map(|size| size.to_physical(self.scale_factor()));
        self.shared.lock().resize_increments = increments;
    }

    fn set_title(&self, title: &str) {
        let title = title.to_owned();
        self.command("window title", move |client, state, id| async move {
            client.set_window_title(id, title.clone()).await?;
            state.lock().title = title;
            Ok(())
        });
    }

    fn set_transparent(&self, transparent: bool) {
        let color = if transparent {
            0
        } else {
            self.shared.lock().background_color.unwrap_or(0xff000000)
        };
        self.command("window background", move |client, _, id| async move {
            client.set_window_background_color(id, color).await
        });
    }

    fn set_blur(&self, blur: bool) {
        self.command("window blur", move |client, _, id| async move {
            client
                .set_window_blur(id, if blur { 30.0 } else { 0.0 })
                .await
        });
    }

    fn set_visible(&self, visible: bool) {
        {
            let mut state = self.shared.lock();
            state.shown = visible;
            state.redraw_pending |= visible;
            self.shared.sync_active(&state);
            if visible {
                let (materialized, had_deferred_minimized) =
                    self.ensure_materialized_locked(&mut state);
                if materialized && !had_deferred_minimized {
                    return;
                }
            } else if state.deferred_tasks.is_some() {
                return;
            }
        }
        self.command("window visibility", move |client, state, id| async move {
            if visible {
                client.show_window(id).await?;
                let mut locked = state.lock();
                locked.minimized = false;
                state.sync_active(&locked);
                Ok(())
            } else {
                client.minimize_window(id).await
            }
        });
    }

    fn is_visible(&self) -> Option<bool> {
        let state = self.shared.lock();
        Some(state.visible && state.shown)
    }

    fn set_resizable(&self, resizable: bool) {
        self.shared.lock().resizable = resizable;
        self.apply_buttons(true);
    }

    fn is_resizable(&self) -> bool {
        self.shared.lock().resizable
    }

    fn set_enabled_buttons(&self, buttons: WindowButtons) {
        self.shared.lock().enabled_buttons = buttons;
        self.apply_buttons(false);
    }

    fn enabled_buttons(&self) -> WindowButtons {
        self.shared.lock().enabled_buttons
    }

    fn set_minimized(&self, minimized: bool) {
        {
            let mut state = self.shared.lock();
            if minimized {
                if state.deferred_tasks.is_some() {
                    state.deferred_minimized = true;
                }
            } else {
                let (materialized, had_deferred_minimized) =
                    self.ensure_materialized_locked(&mut state);
                if materialized && !had_deferred_minimized {
                    return;
                }
            }
        }
        self.command("minimize window", move |client, state, id| async move {
            if minimized {
                client.minimize_window(id).await?;
            } else {
                client.show_window(id).await?;
                let mut locked = state.lock();
                locked.minimized = false;
                state.sync_active(&locked);
            }
            Ok(())
        });
    }

    fn is_minimized(&self) -> Option<bool> {
        Some(self.shared.lock().minimized)
    }

    fn set_maximized(&self, maximized: bool) {
        self.command("maximize window", move |client, state, id| async move {
            if maximized {
                client.maximize_window(id).await?;
            } else {
                client.recover_window(id).await?;
            }
            state.lock().maximized = maximized;
            Ok(())
        });
    }

    fn is_maximized(&self) -> bool {
        self.shared.lock().maximized
    }

    fn set_fullscreen(&self, fullscreen: Option<Fullscreen>) {
        let wake = self.main_wake.clone();
        self.command("fullscreen", move |client, state, id| async move {
            if let Some(
                Fullscreen::Borderless(Some(ref monitor)) | Fullscreen::Exclusive(ref monitor, _),
            ) = fullscreen
            {
                let target_id = monitor.native_id();
                let (current_display, was_fullscreen, was_maximized, outer_size, surface_size) = {
                    let locked = state.lock();
                    (
                        locked.display_id,
                        locked.fullscreen.is_some(),
                        locked.maximized,
                        locked.outer_size,
                        locked.surface_size,
                    )
                };
                if current_display != Some(target_id) {
                    if let (Ok(display_id), Some(mode)) =
                        (i64::try_from(target_id), monitor.current_video_mode())
                    {
                        let size = mode.size();
                        if size.width > 0 && size.height > 0 {
                            if was_fullscreen {
                                let _ = client.set_fullscreen(id, false).await;
                            }
                            if was_maximized
                                || client.is_window_maximized(id).await.unwrap_or(false)
                            {
                                let _ = client.recover_window(id).await;
                            }
                            let live_bounds = client
                                .get_geometry_on_display(id)
                                .await
                                .ok()
                                .and_then(|g| {
                                    u32::try_from(g.bounds.width)
                                        .ok()
                                        .zip(u32::try_from(g.bounds.height).ok())
                                })
                                .map(|(w, h)| PhysicalSize::new(w, h))
                                .unwrap_or_default();
                            let fallback = nonzero_size_or(outer_size, surface_size);
                            let existing = nonzero_size_or(live_bounds, fallback);
                            let bounds = nonzero_size_or(existing, size);
                            let width = i64::from(bounds.width.clamp(1, size.width));
                            let height = i64::from(bounds.height.clamp(1, size.height));
                            let request = crate::plugins::window::WindowDisplayBoundsRequest {
                                window_id: id,
                                display_id,
                                x: 0,
                                y: 0,
                                width,
                                height,
                            };
                            match client.set_bounds_on_display(request).await {
                                Ok(()) => {
                                    if client
                                        .get_geometry_on_display(id)
                                        .await
                                        .is_ok_and(|g| g.display_id == display_id)
                                    {
                                        {
                                            let mut locked = state.lock();
                                            if locked.display_id != Some(target_id) {
                                                locked.display_id = Some(target_id);
                                                locked.display_dirty = true;
                                            }
                                        }
                                        wake.notify();
                                    }
                                }
                                Err(error) => {
                                    warn!("OHOS fullscreen move to display {target_id}: {error}");
                                }
                            }
                        }
                    }
                }
            }
            client.set_fullscreen(id, fullscreen.is_some()).await?;
            let mut locked = state.lock();
            locked.fullscreen = fullscreen.map(|requested| {
                let monitor = match requested {
                    Fullscreen::Borderless(Some(m)) | Fullscreen::Exclusive(m, _)
                        if Some(m.native_id()) == locked.display_id =>
                    {
                        Some(m)
                    }
                    _ => None,
                };
                Fullscreen::Borderless(monitor)
            });
            Ok(())
        });
    }

    fn fullscreen(&self) -> Option<Fullscreen> {
        self.shared.lock().fullscreen.clone()
    }

    fn set_decorations(&self, decorations: bool) {
        self.command("decorations", move |client, state, id| async move {
            client.set_window_decorations(id, decorations).await?;
            state.lock().decorations = decorations;
            Ok(())
        });
    }

    fn is_decorated(&self) -> bool {
        self.shared.lock().decorations
    }

    fn set_window_level(&self, level: WindowLevel) {
        self.command("window level", move |client, _, id| async move {
            client
                .set_window_topmost(id, level == WindowLevel::AlwaysOnTop)
                .await
        });
    }

    fn set_window_icon(&self, window_icon: Option<winit_core::icon::Icon>) {
        if self.id != GLOBAL_WINDOW && !self.shared.lock().independent {
            warn!("OHOS child windows share their Ability icon");
            return;
        }
        let (size, rgba) = if let Some(icon) = window_icon {
            let Some(icon) = icon.0.cast_ref::<winit_core::icon::RgbaIcon>() else {
                return;
            };
            let size = icon.width().max(icon.height());
            if size > 1024 {
                warn!("OHOS window icon exceeds 1024 pixels");
                return;
            }
            let mut rgba = vec![0; (size * size * 4) as usize];
            let offset_x = (size - icon.width()) / 2;
            let offset_y = (size - icon.height()) / 2;
            for y in 0..icon.height() {
                let start = ((y + offset_y) * size + offset_x) as usize * 4;
                let source = (y * icon.width()) as usize * 4;
                rgba[start..start + icon.width() as usize * 4]
                    .copy_from_slice(&icon.buffer()[source..source + icon.width() as usize * 4]);
            }
            (size, rgba)
        } else {
            (0, Vec::new())
        };
        self.command("window icon", move |client, _, id| async move {
            client
                .set_window_icon(crate::plugins::window::WindowIconRequest {
                    window_id: id,
                    size,
                    rgba,
                })
                .await
        });
    }

    fn request_ime_update(&self, request: ImeRequest) -> Result<(), ImeRequestError> {
        let window_id = self.id.into_raw() as i64;
        match request {
            ImeRequest::Enable(enable) => {
                let (capabilities, mut data) = enable.into_raw();
                let generation = {
                    let mut state = self.shared.lock();
                    if state.ime_capabilities.is_some() {
                        return Err(ImeRequestError::AlreadyEnabled);
                    }
                    state.ime_generation = state.ime_generation.wrapping_add(1);
                    state.ime_capabilities = Some(capabilities);
                    let (hint, purpose) = data
                        .hint_and_purpose
                        .take()
                        .unwrap_or((window::ImeHint::NONE, ImePurpose::Normal));
                    state.ime_config = ime_configuration(hint, purpose);
                    state.ime_reattach_needed = false;
                    state.update_preedit(false);
                    state.ime_surrounding = None;
                    state.ime_generation
                };
                let app = self.app.clone();
                let shared = self.shared.clone();
                let scheduled = self.run_on_main_thread("IME enable", move || {
                    {
                        let state = shared.lock();
                        if state.ime_generation != generation || !state.ime_enabled() {
                            return;
                        }
                    }
                    update_ime_for(&app, &shared, window_id, capabilities, data);
                    let focused = shared.lock().focused;
                    let attached = focused
                        && app.is_text_input_ready_for(window_id)
                        && shared.show_ime(&app, window_id, "on ImeRequest::Enable");
                    if !attached {
                        let mut state = shared.lock();
                        if state.ime_generation == generation && state.ime_capabilities.is_some() {
                            state.ime_reattach_needed = true;
                        }
                    }
                });
                if !scheduled {
                    let mut state = self.shared.lock();
                    if state.ime_generation == generation && state.ime_capabilities.is_some() {
                        state.ime_reattach_needed = true;
                    }
                }
            }
            ImeRequest::Update(data) => {
                let (capabilities, generation) = {
                    let state = self.shared.lock();
                    let Some(capabilities) = state.ime_capabilities else {
                        return Err(ImeRequestError::NotEnabled);
                    };
                    (capabilities, state.ime_generation)
                };
                let app = self.app.clone();
                let shared = self.shared.clone();
                let _ = self.run_on_main_thread("IME update", move || {
                    {
                        let state = shared.lock();
                        if state.ime_generation != generation || !state.ime_enabled() {
                            return;
                        }
                    }
                    update_ime_for(&app, &shared, window_id, capabilities, data);
                });
            }
            ImeRequest::Disable => {
                {
                    let mut state = self.shared.lock();
                    state.ime_generation = state.ime_generation.wrapping_add(1);
                    state.ime_capabilities = None;
                    state.ime_reattach_needed = false;
                    state.update_preedit(false);
                    state.ime_surrounding = None;
                }
                let app = self.app.clone();
                let shared = self.shared.clone();
                let _ = self.run_on_main_thread("IME disable", move || {
                    if shared.lock().ime_capabilities.is_some() {
                        return;
                    }
                    let _ = app.set_text_input_active_for(window_id, false);
                    app.hide_keyboard_for(window_id);
                    if let Err(error) = app.try_detach_ime_for(window_id) {
                        warn!("Cannot detach OHOS IME for window {window_id}: {error}");
                    }
                });
            }
            _ => return Err(ImeRequestError::NotSupported),
        }

        Ok(())
    }

    fn ime_capabilities(&self) -> Option<ImeCapabilities> {
        self.shared.lock().ime_capabilities
    }

    fn focus_window(&self) {
        let materialized = self.ensure_materialized();
        self.command("focus window", move |client, state, id| async move {
            client.focus_window(id).await?;
            if materialized {
                let mut locked = state.lock();
                locked.minimized = false;
                state.sync_active(&locked);
            }
            Ok(())
        });
    }

    fn request_user_attention(&self, request_type: Option<window::UserAttentionType>) {
        if request_type.is_some() {
            self.command("request attention", |client, _, id| async move {
                client.request_user_attention(id).await
            });
        }
    }

    fn set_cursor(&self, cursor: Cursor) {
        let mut state = self.shared.lock();
        if let Cursor::Custom(custom) = &cursor {
            if custom.cast_ref::<crate::cursor::AnimatedCursor>().is_some() {
                if state
                    .cursor_animation
                    .as_ref()
                    .is_none_or(|(active, _)| active != custom)
                {
                    state.cursor_animation = Some((custom.clone(), Instant::now()));
                    drop(state);
                    crate::frame::main_wake(&self.app).notify();
                }
                return;
            }
            if custom.cast_ref::<crate::cursor::ImageCursor>().is_none() {
                return;
            }
        }
        state.cursor_animation = None;
        self.shared
            .submit_cursor(&mut state, &self.app, self.id, cursor);
    }

    fn set_cursor_position(&self, _: Position) -> Result<(), RequestError> {
        Err(NotSupportedError::new("set_cursor_position is not supported").into())
    }

    fn set_cursor_grab(&self, mode: CursorGrabMode) -> Result<(), RequestError> {
        #[cfg(feature = "api-23")]
        {
            if !crate::features::ApiCapabilities::current().api23 {
                return Err(RequestError::NotSupported(NotSupportedError::new(
                    "cursor grab requires OHOS API 23+",
                )));
            }
            let id = self.shared.lock().real_window_id.ok_or_else(|| {
                RequestError::NotSupported(NotSupportedError::new("OHOS window id is not ready"))
            })?;
            let window = ohos_window_manager_binding::Window::from_id(id);
            let result = match mode {
                CursorGrabMode::None => window.unlock_cursor(),
                CursorGrabMode::Confined => window.lock_cursor(true),
                CursorGrabMode::Locked => window.lock_cursor(false),
            };
            if result.is_ok() {
                let mut state = self.shared.lock();
                state.cursor_grab = match mode {
                    CursorGrabMode::None => None,
                    CursorGrabMode::Confined => Some(true),
                    CursorGrabMode::Locked => Some(false),
                };
                state.cursor_grab_active = state.cursor_grab.is_some();
            }
            result.map_err(|error| {
                RequestError::Os(OsError::new(
                    line!(),
                    file!(),
                    std::io::Error::other(error.to_string()),
                ))
            })
        }
        #[cfg(not(feature = "api-23"))]
        {
            let _ = mode;
            Err(RequestError::NotSupported(NotSupportedError::new(
                "cursor grab requires the api-23 feature and OHOS API 23+",
            )))
        }
    }

    fn set_cursor_visible(&self, visible: bool) {
        let mut state = self.shared.lock();
        state.cursor_visible = visible;
        let animate = state.cursor_animation.is_some();
        drop(state);
        if animate {
            crate::frame::main_wake(&self.app).notify();
        }
        self.command("cursor visibility", move |client, _, _id| async move {
            client.set_cursor_visible(visible).await
        });
    }

    fn drag_window(&self) -> Result<(), RequestError> {
        let mut state = self.shared.lock();
        if state.lifecycle.closed || state.lifecycle.dropped_by_app {
            return Ok(());
        }
        state.dragging = Some(WindowDrag {
            direction: None,
            pointer: PhysicalPosition::new(
                state.pointer_position.x + f64::from(state.position.x),
                state.pointer_position.y + f64::from(state.position.y),
            ),
            position: state.position,
            size: state.surface_size,
            moved: false,
        });
        if openharmony_ability::sdk_api_version() >= 14 {
            state.move_request.request();
        }
        Ok(())
    }

    fn drag_resize_window(&self, direction: ResizeDirection) -> Result<(), RequestError> {
        if !self.is_resizable() {
            return Err(NotSupportedError::new("window is not resizable").into());
        }
        let mut state = self.shared.lock();
        if state.lifecycle.closed || state.lifecycle.dropped_by_app {
            return Ok(());
        }
        state.move_request.cancel();
        state.dragging = Some(WindowDrag {
            direction: Some(direction),
            pointer: PhysicalPosition::new(
                state.pointer_position.x + f64::from(state.position.x),
                state.pointer_position.y + f64::from(state.position.y),
            ),
            position: state.position,
            size: state.surface_size,
            moved: false,
        });
        Ok(())
    }

    fn show_window_menu(&self, position: Position) {
        use crate::plugins::window::{WindowClient, WindowPromptRequest};
        let (scale_factor, maximized, fullscreen) = {
            let state = self.shared.lock();
            if state.lifecycle.closed || state.lifecycle.dropped_by_app {
                return;
            }
            (
                state.scale_factor,
                state.maximized,
                state.fullscreen.is_some(),
            )
        };
        let app = self.app.clone();
        let id = self.id.into_raw() as i64;
        let content = self.app.content_rect_for(id);
        let (x, y) = placement::window_menu_anchor(
            position,
            PhysicalPosition::new(content.left, content.top),
            scale_factor,
        );
        let shared = Arc::downgrade(&self.shared);
        crate::task::spawn(async move {
            let result = async {
                let client = WindowClient::new(&app)?;
                let selected = client
                    .show_prompt(WindowPromptRequest {
                        window_id: id,
                        message: "Window".into(),
                        detail: None,
                        buttons: vec![
                            "Minimize".into(),
                            if maximized { "Restore" } else { "Maximize" }.into(),
                            if fullscreen {
                                "Leave fullscreen"
                            } else {
                                "Fullscreen"
                            }
                            .into(),
                            "Close".into(),
                            "Cancel".into(),
                        ],
                        cancel_index: Some(4),
                        cancel_on_touch_outside: true,
                        x,
                        y,
                    })
                    .await?;
                let Some(shared) = shared.upgrade() else {
                    return Ok::<_, openharmony_ability::napi_ohos::Error>(());
                };
                match selected {
                    0..=2 => {
                        let state = shared.clone();
                        shared.enqueue(async move {
                            {
                                let locked = state.lock();
                                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                                    return;
                                }
                            }
                            let result = match selected {
                                0 => client.minimize_window(id).await,
                                1 if maximized => client.recover_window(id).await,
                                1 => client.maximize_window(id).await,
                                2 => client.set_fullscreen(id, !fullscreen).await,
                                _ => Ok(()),
                            };
                            match result {
                                Ok(()) => {
                                    let mut locked = state.lock();
                                    match selected {
                                        1 => locked.maximized = !maximized,
                                        2 => {
                                            locked.fullscreen = (!fullscreen)
                                                .then_some(Fullscreen::Borderless(None));
                                        }
                                        _ => {}
                                    }
                                }
                                Err(error) => warn!("OHOS window menu: {error}"),
                            }
                        });
                    }
                    3 => {
                        shared.request_close(&crate::frame::main_wake(&app));
                    }
                    _ => {}
                }
                Ok::<_, openharmony_ability::napi_ohos::Error>(())
            }
            .await;
            if let Err(error) = result {
                warn!("OHOS window menu: {error}");
            }
        });
    }

    fn set_cursor_hittest(&self, hittest: bool) -> Result<(), RequestError> {
        self.command("cursor hit test", move |client, _, id| async move {
            client.set_window_touchable(id, hittest).await
        });
        Ok(())
    }

    fn set_theme(&self, theme: Option<Theme>) {
        use crate::plugins::app_control::{
            AppControlBridgePlugin, SetColorModeRequest, SetColorModeResponse,
        };
        let bridge = self.app.bridge();
        let state = self.shared.clone();
        let color_mode = match theme {
            Some(Theme::Dark) => 0,
            Some(Theme::Light) => 1,
            None => 2,
        };
        self.shared.enqueue(async move {
            {
                let locked = state.lock();
                if locked.lifecycle.dropped_by_app || locked.lifecycle.closed {
                    return;
                }
            }
            let result = async {
                bridge?
                    .call_sync_from_worker::<
                        AppControlBridgePlugin,
                        SetColorModeRequest,
                        SetColorModeResponse,
                    >(
                        "set-color-mode",
                        SetColorModeRequest {
                            color_mode,
                            request_id: None,
                        },
                    )
                    .await
            }
            .await;
            if let Err(error) = result {
                warn!("OHOS color mode: {error}");
            }
        });
    }

    fn theme(&self) -> Option<Theme> {
        self.shared.lock().theme
    }

    fn set_content_protected(&self, protected: bool) {
        self.command("content protection", move |client, _, id| async move {
            let id = client.get_real_window_id(id).await?;
            ohos_window_manager_binding::Window::from_id(id as i32)
                .set_privacy_mode(protected)
                .map_err(|error| {
                    openharmony_ability::napi_ohos::Error::from_reason(error.to_string())
                })
        });
    }

    fn has_focus(&self) -> bool {
        self.shared.lock().focused
    }

    fn title(&self) -> String {
        self.shared.lock().title.clone()
    }

    fn reset_dead_keys(&self) {}

    fn rwh_06_display_handle(&self) -> &dyn rwh_06::HasDisplayHandle {
        self
    }

    fn rwh_06_window_handle(&self) -> &dyn rwh_06::HasWindowHandle {
        self
    }
}

fn physical_size(width: i32, height: i32) -> PhysicalSize<u32> {
    PhysicalSize::new(width.max(0) as u32, height.max(0) as u32)
}

fn window_display(id: i32) -> Option<u64> {
    ohos_window_manager_binding::Window::from_id(id)
        .properties()
        .ok()
        .map(|p| u64::from(p.display_id))
}

fn display_scale(app: &OpenHarmonyApp, monitor: Option<&CoreMonitorHandle>) -> f64 {
    monitor.map_or_else(
        || sanitize_scale_factor(app.scale() as f64),
        |m| m.scale_factor(),
    )
}

fn sanitize_scale_factor(scale_factor: f64) -> f64 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

fn normalized_force(force: f32) -> f64 {
    if force.is_finite() {
        force.clamp(0.0, 1.0) as f64
    } else {
        0.0
    }
}

fn touch_phase_from_arkui(action: UIInputAction) -> TouchPhase {
    match action {
        UIInputAction::Down => TouchPhase::Started,
        UIInputAction::Move => TouchPhase::Moved,
        UIInputAction::Up => TouchPhase::Ended,
        UIInputAction::Cancel => TouchPhase::Cancelled,
    }
}

fn touch_phase_from_gesture(phase: OhosGesturePhase) -> TouchPhase {
    match phase {
        OhosGesturePhase::Start => TouchPhase::Started,
        OhosGesturePhase::Update => TouchPhase::Moved,
        OhosGesturePhase::End => TouchPhase::Ended,
        OhosGesturePhase::Cancel => TouchPhase::Cancelled,
    }
}

fn nonzero_size_or(preferred: PhysicalSize<u32>, fallback: PhysicalSize<u32>) -> PhysicalSize<u32> {
    if preferred.width == 0 || preferred.height == 0 {
        fallback
    } else {
        preferred
    }
}

fn theme(color_mode: ColorMode) -> Option<Theme> {
    match color_mode {
        ColorMode::Dark => Some(Theme::Dark),
        ColorMode::Light => Some(Theme::Light),
        ColorMode::NoSet => None,
    }
}

fn ime_configuration(hint: window::ImeHint, purpose: ImePurpose) -> (EnterKey, InputType) {
    use window::ImeHint;
    let input_type = match purpose {
        ImePurpose::Pin => InputType::NumberPassword,
        ImePurpose::Password => InputType::VisiblePassword,
        _ if hint.intersects(ImeHint::HIDDEN_TEXT | ImeHint::SENSITIVE_DATA) => {
            InputType::VisiblePassword
        }
        ImePurpose::Number => InputType::NumberDecimal,
        ImePurpose::Phone => InputType::Phone,
        ImePurpose::Url => InputType::Url,
        ImePurpose::Email => InputType::EmailAddress,
        ImePurpose::Date | ImePurpose::Time | ImePurpose::DateTime => InputType::Datetime,
        _ if hint.contains(ImeHint::MULTILINE) => InputType::Multiline,
        _ => InputType::Text,
    };
    let enter_key = if hint.contains(ImeHint::MULTILINE) {
        EnterKey::Newline
    } else {
        EnterKey::Done
    };
    (enter_key, input_type)
}

fn allows_device_events(allowed: DeviceEvents, focused: bool) -> bool {
    crate::pointer::allows_device_events(allowed, focused)
}

fn pointer_device_id(pointer: &openharmony_ability::PointerInputData) -> Option<DeviceId> {
    crate::pointer::device_id(pointer.device_id)
}

fn mouse_motion(
    mouse: &openharmony_ability::MouseInputData,
) -> Option<(Option<DeviceId>, event::DeviceEvent)> {
    crate::pointer::raw_mouse_motion(
        mouse.action == OhosMouseAction::Move,
        mouse.device_id,
        mouse.raw_delta_x,
        mouse.raw_delta_y,
    )
}

// IME_ERR_DETACHED and IME_ERR_CLIENT_NOT_EDITABLE.
const STALE_IME_ERRORS: [u32; 2] = [12_800_009, 12_800_016];

fn update_ime_for(
    app: &OpenHarmonyApp,
    shared: &SharedWindowState,
    window_id: i64,
    caps: ImeCapabilities,
    data: window::ImeRequestData,
) {
    use openharmony_ability::ime::Rect;
    if let Some((hint, purpose)) = data.hint_and_purpose.filter(|_| caps.hint_and_purpose()) {
        shared.update_ime_configuration(app, window_id, ime_configuration(hint, purpose));
    }
    let mut stale_context = None;
    if let Some(text) = data.surrounding_text.filter(|_| caps.surrounding_text()) {
        let (cursor_byte, anchor_byte) = (text.cursor(), text.anchor());
        let text = text.into_text();
        let cursor = text[..cursor_byte].encode_utf16().count();
        let anchor = text[..anchor_byte].encode_utf16().count();
        shared.lock().ime_surrounding = Some(crate::ime_text::SurroundingText::new(
            text.clone(),
            cursor_byte,
            anchor_byte,
        ));
        let text_state = openharmony_ability::ime::TextState {
            text,
            offset: 0,
            selection: cursor.min(anchor)..cursor.max(anchor),
            reversed: cursor < anchor,
        };
        if let Ok(Err(error)) =
            app.with_ime_for(window_id, |ime| ime.try_update_text_state(text_state))
        {
            warn!("Cannot update OHOS IME text state: {error}");
            if STALE_IME_ERRORS.contains(&error.code()) {
                stale_context = Some("on update_ime_text_state");
            }
        }
    }

    if let Some((position, size)) = data.cursor_area.filter(|_| caps.cursor_area()) {
        let state = shared.lock();
        let position = position.to_physical::<f64>(state.scale_factor);
        let size = size.to_physical::<f64>(state.scale_factor);
        let rect = Rect {
            left: f64::from(state.position.x + state.surface_position.x) + position.x,
            top: f64::from(state.position.y + state.surface_position.y) + position.y,
            width: size.width,
            height: size.height,
        };
        drop(state);
        match app.with_ime_for(window_id, |ime| ime.try_update_cursor(rect)) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                warn!("Cannot position OHOS IME: {error}");
                if STALE_IME_ERRORS.contains(&error.code()) {
                    stale_context = Some("on update_ime_cursor");
                }
            }
            Err(error) => warn!("Cannot position OHOS IME: {error}"),
        }
    }
    let Some(context) = stale_context else {
        return;
    };
    let should_attach = {
        let mut state = shared.lock();
        if state.ime_capabilities.is_some() {
            state.ime_reattach_needed = true;
        }
        state.ime_enabled() && state.focused
    };
    if !should_attach || !app.is_text_input_ready_for(window_id) {
        return;
    }
    let attached = shared.attach_ime(app, window_id, context);
    shared.lock().ime_reattach_needed = !attached;
}

impl SharedWindowState {
    fn update_ime_configuration(
        &self,
        app: &OpenHarmonyApp,
        window_id: i64,
        config: (EnterKey, InputType),
    ) {
        {
            let mut state = self.lock();
            if state.ime_config == config {
                return;
            }
            state.ime_config = config;
            state.pending_enter = None;
            if !state.ime_enabled() || !state.focused || state.ime_reattach_needed {
                return;
            }
        }
        // Switching to a secure keyboard can detach a live editor on phones.
        if let Err(error) = app.try_detach_ime_for(window_id) {
            warn!("Cannot detach OHOS IME on configuration change: {error}");
            self.lock().ime_reattach_needed = true;
            return;
        }
        let attached = self.show_ime(app, window_id, "on configuration change");
        self.lock().ime_reattach_needed = !attached;
    }

    fn attach_ime(&self, app: &OpenHarmonyApp, window_id: i64, context: &str) -> bool {
        let _ = app.set_text_input_active_for(window_id, true);
        // The editor reads its attributes at attach, including after a focus change.
        let (enter_key, input_type) = self.lock().ime_config;
        match app.with_ime_for(window_id, |ime| {
            #[cfg(feature = "api-26")]
            if crate::features::ApiCapabilities::current().api26 {
                ime.set_consume_key_events(true);
            }
            ime.try_update_configuration(enter_key, input_type)
        }) {
            Ok(Ok(())) => {}
            // A stale proxy is invalidated, but the binding retains the attributes.
            Ok(Err(error)) if STALE_IME_ERRORS.contains(&error.code()) => {}
            Ok(Err(error)) => {
                warn!("Cannot configure OHOS IME {context}: {error}");
                return false;
            }
            Err(error) => {
                warn!("Cannot access OHOS IME {context}: {error}");
                return false;
            }
        }
        if let Err(error) = app.try_attach_ime_for(window_id) {
            warn!("Cannot attach OHOS IME {context}: {error}");
            return false;
        }
        true
    }

    fn show_ime(&self, app: &OpenHarmonyApp, window_id: i64, context: &str) -> bool {
        if !self.attach_ime(app, window_id, context) {
            return false;
        }
        match app.with_ime_for(window_id, |ime| ime.try_show_keyboard()) {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                warn!("Cannot show OHOS keyboard {context}: {error}");
                false
            }
            Err(error) => {
                warn!("Cannot show OHOS keyboard {context}: {error}");
                false
            }
        }
    }
}

fn map_mouse_button(button: OhosMouseButton) -> ButtonSource {
    match button {
        OhosMouseButton::LeftButton => ButtonSource::Mouse(MouseButton::Left),
        OhosMouseButton::RightButton => ButtonSource::Mouse(MouseButton::Right),
        OhosMouseButton::MiddleButton => ButtonSource::Mouse(MouseButton::Middle),
        OhosMouseButton::BackButton => ButtonSource::Mouse(MouseButton::Back),
        OhosMouseButton::ForwardButton => ButtonSource::Mouse(MouseButton::Forward),
        OhosMouseButton::NoneButton => ButtonSource::Unknown(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_panics_preserve_key_pairs_and_close_decisions() {
        struct Payload;
        impl Drop for Payload {
            fn drop(&mut self) {
                panic!("panic while dropping the payload");
            }
        }

        #[derive(Default)]
        struct App {
            keys: Vec<ElementState>,
            close_requested: bool,
            turns: usize,
        }

        impl ApplicationHandler for App {
            fn can_create_surfaces(&mut self, _: &dyn RootActiveEventLoop) {}

            fn window_event(
                &mut self,
                _: &dyn RootActiveEventLoop,
                _: WindowId,
                event: event::WindowEvent,
            ) {
                match event {
                    event::WindowEvent::KeyboardInput { event, .. } => {
                        self.keys.push(event.state);
                        if event.state.is_pressed() {
                            std::panic::panic_any(Payload);
                        }
                    }
                    event::WindowEvent::CloseRequested => {
                        self.close_requested = true;
                        panic!("close callback");
                    }
                    _ => {}
                }
            }

            fn about_to_wait(&mut self, _: &dyn RootActiveEventLoop) {
                self.turns += 1;
            }
        }

        let mut el = EventLoop::from_app(OpenHarmonyApp::new());
        el.resumed = true;
        el.window_target.root_claimed.store(true, Ordering::Release);
        el.window_target.shared.lock().ime_capabilities = Some(ImeCapabilities::default());
        let mut app = App::default();
        let action = ImeEvent::ExtendActionEvent(openharmony_ability::ime::Action::SelectAll);
        el.single_iteration(MainEvent::Input(InputEvent::Ime(action)), &mut app);
        assert_eq!(app.keys, [ElementState::Pressed, ElementState::Released]);
        assert!(el.input.modifiers.is_empty());

        let answer = openharmony_ability::TerminateAnswer::new();
        el.single_iteration(MainEvent::PrepareToTerminate { answer: &answer }, &mut app);
        assert!(app.close_requested && answer.is_prevented());
        assert_eq!(app.turns, 2);
    }

    #[test]
    fn ime_specialized_and_sensitive_fields() {
        use openharmony_ability::ime::{EnterKey, InputType};
        use window::ImeHint;
        for (purpose, ty) in [
            (ImePurpose::Pin, InputType::NumberPassword),
            (ImePurpose::Number, InputType::NumberDecimal),
            (ImePurpose::Phone, InputType::Phone),
            (ImePurpose::Email, InputType::EmailAddress),
            (ImePurpose::Url, InputType::Url),
            (ImePurpose::Date, InputType::Datetime),
            (ImePurpose::Time, InputType::Datetime),
            (ImePurpose::DateTime, InputType::Datetime),
        ] {
            assert_eq!(
                ime_configuration(ImeHint::NONE, purpose),
                (EnterKey::Done, ty)
            );
        }
        assert_eq!(
            ime_configuration(
                ImeHint::SENSITIVE_DATA | ImeHint::MULTILINE,
                ImePurpose::Normal
            ),
            (EnterKey::Newline, InputType::VisiblePassword),
        );
    }

    #[test]
    fn physical_sizes_do_not_wrap_negative_values() {
        assert_eq!(physical_size(-1, 20), PhysicalSize::new(0, 20));
    }

    #[test]
    fn invalid_scale_factors_fall_back_to_one() {
        assert_eq!(sanitize_scale_factor(0.0), 1.0);
        assert_eq!(sanitize_scale_factor(f64::NAN), 1.0);
        assert_eq!(sanitize_scale_factor(2.5), 2.5);
    }

    #[test]
    fn touch_force_is_finite_and_normalized() {
        assert_eq!(normalized_force(f32::NAN), 0.0);
        assert_eq!(normalized_force(-1.0), 0.0);
        assert_eq!(normalized_force(2.0), 1.0);
    }

    #[test]
    fn arkui_input_phases_map_to_winit_phases() {
        assert_eq!(
            touch_phase_from_arkui(UIInputAction::Down),
            TouchPhase::Started
        );
        assert_eq!(
            touch_phase_from_arkui(UIInputAction::Move),
            TouchPhase::Moved
        );
        assert_eq!(touch_phase_from_arkui(UIInputAction::Up), TouchPhase::Ended);
        assert_eq!(
            touch_phase_from_arkui(UIInputAction::Cancel),
            TouchPhase::Cancelled
        );
    }

    #[test]
    fn arkui_gesture_phases_map_to_winit_phases() {
        assert_eq!(
            touch_phase_from_gesture(OhosGesturePhase::Start),
            TouchPhase::Started
        );
        assert_eq!(
            touch_phase_from_gesture(OhosGesturePhase::Update),
            TouchPhase::Moved
        );
        assert_eq!(
            touch_phase_from_gesture(OhosGesturePhase::End),
            TouchPhase::Ended
        );
        assert_eq!(
            touch_phase_from_gesture(OhosGesturePhase::Cancel),
            TouchPhase::Cancelled
        );
    }

    #[test]
    fn color_mode_maps_to_winit_theme() {
        assert_eq!(theme(ColorMode::Dark), Some(Theme::Dark));
        assert_eq!(theme(ColorMode::Light), Some(Theme::Light));
        assert_eq!(theme(ColorMode::NoSet), None);
    }

    #[test]
    fn mouse_input_maps_raw_motion_and_device_id() {
        let mut mouse = openharmony_ability::MouseInputData {
            x: 10.0,
            y: 20.0,
            window_x: Some(10.0),
            window_y: Some(20.0),
            screen_x: 10.0,
            screen_y: 20.0,
            timestamp: 123,
            action: OhosMouseAction::Move,
            button: OhosMouseButton::NoneButton,
            pointer_id: Some(0),
            device_id: Some(17),
            buttons_pressed: Some(false),
            raw_delta_x: Some(4.0),
            raw_delta_y: Some(-6.5),
        };
        assert_eq!(
            mouse_motion(&mouse),
            Some((
                Some(DeviceId::from_raw(17)),
                event::DeviceEvent::PointerMotion { delta: (4.0, -6.5) },
            ))
        );
        mouse.action = OhosMouseAction::Press;
        assert_eq!(mouse_motion(&mouse), None);
    }

    #[test]
    fn event_loop_implements_external_provider_traits() {
        fn assert_provider<
            T: EventLoopProvider
                + EventLoopExtRegister
                + crate::EventLoopExtOpenHarmony
                + rwh_06::HasDisplayHandle,
        >() {
        }

        fn check_boxed(provider: Box<dyn EventLoopProvider>) {
            let _ = crate::EventLoopExtOpenHarmony::openharmony_app(&*provider);
            let _ = rwh_06::HasDisplayHandle::display_handle(&*provider);
        }

        assert_provider::<EventLoop>();
        let _ = check_boxed as fn(Box<dyn EventLoopProvider>);
    }

    #[test]
    fn window_create_params_accepts_optional_size_and_position() {
        let size = placement::initial_window_size(Some(PhysicalSize::new(640, 480).into()), 2.0)
            .map(|(width, height)| openharmony_ability::Size { width, height });
        let position = placement::initial_window_position(
            Some(PhysicalPosition::new(-20, 40).into()),
            PhysicalPosition::default(),
            false,
            2.0,
        )
        .map(|pos| openharmony_ability::WindowPosition { x: pos.x, y: pos.y });
        let params = openharmony_ability::window::WindowCreateParams {
            name: "test".into(),
            size,
            position,
            ..Default::default()
        };
        assert_eq!(
            params.size.as_ref().map(|s| (s.width, s.height)),
            Some((640, 480))
        );
        assert_eq!(
            params.position,
            Some(openharmony_ability::WindowPosition { x: -20, y: 40 })
        );
        assert_eq!(
            placement::initial_window_size(Some(PhysicalSize::new(0, 480).into()), 2.0),
            None
        );
        assert_eq!(
            placement::initial_window_position(None, PhysicalPosition::default(), false, 2.0),
            None
        );
    }

    #[test]
    fn released_pointers_drains_and_sorts_contacts_for_synthetic_release() {
        let mut input = InputState::default();
        let primary_id = FingerId::from_raw(2);
        input.primary_pointer = Some(primary_id);
        input.pressed_fingers.insert(
            5,
            ActiveFinger {
                device_id: Some(DeviceId::from_raw(10)),
                position: PhysicalPosition::new(30.0, 40.0),
            },
        );
        input.pressed_fingers.insert(
            2,
            ActiveFinger {
                device_id: Some(DeviceId::from_raw(10)),
                position: PhysicalPosition::new(10.0, 20.0),
            },
        );
        input.mouse_device_id = Some(DeviceId::from_raw(7));
        input.last_mouse_position = PhysicalPosition::new(100.0, 200.0);
        input.pressed_mouse_buttons =
            vec![OhosMouseButton::LeftButton, OhosMouseButton::RightButton];

        let released = ReleasedPointers::take_from(&mut input);
        assert!(input.pressed_fingers.is_empty());
        assert!(input.primary_pointer.is_none());
        assert!(input.pressed_mouse_buttons.is_empty());
        assert_eq!(released.primary_pointer, Some(primary_id));
        assert_eq!(
            released
                .fingers
                .iter()
                .map(|(id, f)| (*id, f.position))
                .collect::<Vec<_>>(),
            vec![
                (2, PhysicalPosition::new(10.0, 20.0)),
                (5, PhysicalPosition::new(30.0, 40.0)),
            ]
        );
        assert_eq!(
            released.mouse_buttons,
            vec![OhosMouseButton::LeftButton, OhosMouseButton::RightButton]
        );
        assert_eq!(released.mouse_device_id, Some(DeviceId::from_raw(7)));
        assert_eq!(released.mouse_position, PhysicalPosition::new(100.0, 200.0));
    }

    #[derive(Default)]
    struct InputRecorder {
        keys: Vec<(ElementState, bool, Option<String>)>,
        commits: Vec<String>,
    }

    impl ApplicationHandler for InputRecorder {
        fn can_create_surfaces(&mut self, _: &dyn RootActiveEventLoop) {}

        fn window_event(
            &mut self,
            _: &dyn RootActiveEventLoop,
            _: WindowId,
            event: event::WindowEvent,
        ) {
            match event {
                event::WindowEvent::KeyboardInput {
                    event,
                    is_synthetic,
                    ..
                } => {
                    assert!(!is_synthetic);
                    self.keys.push((
                        event.state,
                        event.repeat,
                        event.text.map(|text| text.to_string()),
                    ));
                }
                event::WindowEvent::Ime(Ime::Commit(text)) => self.commits.push(text),
                _ => {}
            }
        }
    }

    #[test]
    fn ime_confirmation_and_hardware_keys_have_one_owner() {
        use openharmony_ability::{xcomponent::EventSource, TextInputEventData};
        use Action::{Down, Up};
        use ElementState::{Pressed, Released};

        let mut el = EventLoop::from_app(OpenHarmonyApp::new());
        el.resumed = true;
        el.window_target.shared.lock().ime_capabilities = Some(ImeCapabilities::default());

        let key = |code, action, ime_consumed| {
            InputEvent::ArkUi(ArkUiInputEvent::Key(KeyboardEventData {
                code,
                action,
                ime_consumed,
                device_id: 1,
                source: EventSource::Keyboard,
                timestamp: 0,
                unicode: 0,
                pressed_keys: None,
                caps_lock: None,
                num_lock: None,
                response: Default::default(),
            }))
        };
        let enter = |action, consumed| key(Keycode::Enter, action, consumed);
        let confirm = || InputEvent::Ime(ImeEvent::EnterEvent(u32::from(EnterKey::Done) as i32));
        let commit = |text: &str| {
            InputEvent::Ime(ImeEvent::TextInputEvent(TextInputEventData {
                text: text.into(),
            }))
        };
        let mut dispatch = |events: Vec<InputEvent>| {
            let mut recorder = InputRecorder::default();
            for input in events {
                el.handle_input_event(&input, &mut recorder);
            }
            (recorder.keys, recorder.commits)
        };

        // Desktop consumes the press. A phone may consume only the release.
        for events in [
            vec![enter(Down, true), confirm(), enter(Up, false)],
            vec![enter(Down, true), enter(Up, false), confirm()],
            vec![enter(Down, false), enter(Up, true), confirm()],
            vec![enter(Down, false), confirm(), enter(Up, false)],
            vec![enter(Down, false), enter(Up, false)],
            vec![
                key(Keycode::NumpadEnter, Down, false),
                key(Keycode::NumpadEnter, Up, false),
            ],
            vec![confirm()],
        ] {
            let (keys, commits) = dispatch(events);
            assert_eq!(
                keys,
                [(Pressed, false, Some("\r".into())), (Released, false, None)]
            );
            assert!(commits.is_empty());
        }
        // Accepting a candidate only inserts text. It must not submit the form.
        let (keys, commits) = dispatch(vec![
            enter(Down, false),
            commit("a"),
            enter(Up, false),
            key(Keycode::Comma, Down, true),
            key(Keycode::Comma, Up, false),
            commit("，"),
        ]);
        assert!(keys.is_empty());
        assert_eq!(commits, ["a", "，"]);

        let (keys, commits) = dispatch(vec![
            key(Keycode::A, Down, false),
            key(Keycode::A, Down, false),
            key(Keycode::A, Up, true),
        ]);
        assert_eq!(
            keys,
            [
                (Pressed, false, Some("a".into())),
                (Pressed, true, Some("a".into())),
                (Released, false, None)
            ]
        );
        assert!(commits.is_empty());

        // An IME action cannot consume an unrelated physical key release.
        let (keys, _) = dispatch(vec![
            key(Keycode::A, Down, false),
            InputEvent::Ime(ImeEvent::ExtendActionEvent(
                openharmony_ability::ime::Action::SelectAll,
            )),
            key(Keycode::A, Up, false),
        ]);
        assert_eq!(
            keys,
            [
                (Pressed, false, Some("a".into())),
                (Pressed, false, None),
                (Released, false, None),
                (Released, false, None)
            ]
        );

        let (keys, commits) = dispatch(vec![
            enter(Down, false),
            InputEvent::Ime(ImeEvent::ImeStatusEvent(KeyboardStatus::Hide)),
            enter(Up, false),
        ]);
        assert!(keys.is_empty() && commits.is_empty());
    }

    #[test]
    fn root_close_subscription_follows_the_current_owner() {
        let mut el = EventLoop::from_app(OpenHarmonyApp::new());
        let subscribed = |el: &EventLoop| {
            el.window_target
                .close_handlers
                .borrow()
                .contains_key(&GLOBAL_WINDOW)
        };
        let first = Window::new(&el.window_target, WindowAttributes::default()).unwrap();
        assert!(subscribed(&el));
        drop(first);
        el.single_iteration(MainEvent::UserEvent, &mut InputRecorder::default());
        assert!(!subscribed(&el));
        let _second = Window::new(&el.window_target, WindowAttributes::default()).unwrap();
        assert!(subscribed(&el));
    }
}
