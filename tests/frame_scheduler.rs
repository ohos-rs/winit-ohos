//! Host tests of the production scheduler with controllable Ability/NDK boundaries.
//! See README.md for the standalone rustc command; no OHOS libraries are linked.
#![cfg(not(target_env = "ohos"))]

extern crate self as ohos_native_window_binding;
extern crate self as ohos_qos_binding;
extern crate self as ohos_vsync_binding;
extern crate self as openharmony_ability;
extern crate self as tracing;

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    ffi::c_void,
    ptr::NonNull,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

#[macro_export]
macro_rules! warn {
    ($($arg:tt)*) => {{
        let _ = format_args!($($arg)*);
    }};
}

#[allow(dead_code)]
#[path = "../src/frame.rs"]
mod frame;
#[path = "../src/frame_request.rs"]
mod frame_request;
#[path = "../src/main_wake.rs"]
mod main_wake;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameInputDelivery {
    #[default]
    Continuous,
    OnDemand,
}

#[derive(Default)]
struct AppState {
    deliveries: HashMap<i64, FrameInputDelivery>,
    delivery_calls: usize,
    fail: Option<FrameInputDelivery>,
    fail_main_thread: bool,
    fail_dispatch: bool,
    main_thread_tasks: VecDeque<Box<dyn FnOnce() + Send + 'static>>,
}

#[derive(Clone, Default)]
pub struct OpenHarmonyApp(Arc<Mutex<AppState>>);

pub struct MainThreadScheduler(Arc<Mutex<AppState>>);

impl MainThreadScheduler {
    pub fn dispatch<F>(&self, task: F) -> Result<(), &'static str>
    where
        F: FnOnce() + Send + 'static,
    {
        let mut state = self.0.lock().unwrap();
        if state.fail_dispatch {
            return Err("dispatch failed");
        }
        state.main_thread_tasks.push_back(Box::new(task));
        Ok(())
    }
}

impl OpenHarmonyApp {
    pub fn set_frame_input_delivery_for(
        &self,
        id: i64,
        delivery: FrameInputDelivery,
    ) -> Result<(), &'static str> {
        let mut state = self.0.lock().unwrap();
        state.delivery_calls += 1;
        if state.fail == Some(delivery) {
            return Err("delivery failed");
        }
        state.deliveries.insert(id, delivery);
        Ok(())
    }

    pub fn create_waker(&self) -> Waker {
        Waker
    }

    pub fn main_thread(&self) -> Result<MainThreadScheduler, &'static str> {
        if self.0.lock().unwrap().fail_main_thread {
            return Err("bridge unavailable");
        }
        Ok(MainThreadScheduler(self.0.clone()))
    }

    fn run_main_thread_tasks(&self) -> usize {
        let tasks: Vec<_> = self.0.lock().unwrap().main_thread_tasks.drain(..).collect();
        let count = tasks.len();
        for task in tasks {
            task();
        }
        count
    }

    fn delivery(&self, id: i64) -> Option<FrameInputDelivery> {
        self.0.lock().unwrap().deliveries.get(&id).copied()
    }

    fn delivery_calls(&self) -> usize {
        self.0.lock().unwrap().delivery_calls
    }
}

pub struct Waker;

impl Waker {
    pub fn wake(&self) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QosLevel {
    UserInteractive,
}

struct NativeWindowState {
    surface_id: Result<u64, MockError>,
    buffer_queue_size: Result<i32, MockError>,
    timestamps: Vec<i64>,
    released: bool,
}

pub struct NativeWindow(Arc<Mutex<NativeWindowState>>);

#[derive(Debug, Copy, Clone)]
pub struct MockError;

impl NativeWindow {
    /// # Safety
    /// Test stub interprets `ptr` as an index (`1..=N`) into `NATIVE.windows`.
    pub unsafe fn retain_from_ptr(ptr: NonNull<c_void>) -> Result<Self, MockError> {
        let index = ptr.as_ptr() as usize;
        NATIVE.with_borrow(|runtime| {
            runtime
                .windows
                .get(index.checked_sub(1).ok_or(MockError)?)
                .cloned()
                .map(NativeWindow)
                .ok_or(MockError)
        })
    }

    pub fn raw(&self) -> *mut c_void {
        NATIVE.with_borrow(|runtime| {
            (runtime
                .windows
                .iter()
                .position(|w| Arc::ptr_eq(w, &self.0))
                .unwrap()
                + 1) as *mut c_void
        })
    }

    pub fn surface_id(&self) -> Result<u64, MockError> {
        self.0.lock().unwrap().surface_id
    }

    pub fn buffer_queue_size(&self) -> Result<i32, MockError> {
        self.0.lock().unwrap().buffer_queue_size
    }

    pub fn set_desired_present_timestamp(&self, ts: i64) -> Result<(), MockError> {
        let fail = NATIVE.with_borrow(|runtime| runtime.fail_present_timestamp);
        if fail {
            return Err(MockError);
        }
        self.0.lock().unwrap().timestamps.push(ts);
        Ok(())
    }
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        self.0.lock().unwrap().released = true;
    }
}

pub fn set_thread_qos(level: QosLevel) -> Result<(), MockError> {
    NATIVE.with_borrow_mut(|runtime| {
        runtime.qos_events.push(Some(level));
        Ok(())
    })
}

pub fn reset_thread_qos() -> Result<(), MockError> {
    NATIVE.with_borrow_mut(|runtime| {
        runtime.qos_events.push(None);
        Ok(())
    })
}

#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OH_NativeVSync_ExpectedRateRange {
    pub min: i32,
    pub max: i32,
    pub expected: i32,
}

type Callback = Box<dyn FnMut(i64) + Send>;

#[derive(Default)]
struct Receiver {
    name: String,
    associated_surface_id: Option<u64>,
    period_ns: i64,
    callbacks: VecDeque<Callback>,
    rates: Vec<OH_NativeVSync_ExpectedRateRange>,
    request_result: i32,
}

#[derive(Default)]
struct NativeRuntime {
    fail_create: bool,
    fail_associated_create: bool,
    fail_present_timestamp: bool,
    request_result: i32,
    period_ns: i64,
    receivers: Vec<Arc<Mutex<Receiver>>>,
    windows: Vec<Arc<Mutex<NativeWindowState>>>,
    qos_events: Vec<Option<QosLevel>>,
}

thread_local! {
    static NATIVE: RefCell<NativeRuntime> = RefCell::default();
}

pub struct Vsync(Arc<Mutex<Receiver>>);

impl Vsync {
    pub fn try_new(name: String) -> Option<Self> {
        NATIVE.with_borrow_mut(|runtime| {
            if runtime.fail_create {
                return None;
            }
            let receiver = Arc::new(Mutex::new(Receiver {
                name,
                associated_surface_id: None,
                period_ns: runtime.period_ns,
                request_result: runtime.request_result,
                ..Default::default()
            }));
            runtime.receivers.push(receiver.clone());
            Some(Self(receiver))
        })
    }

    pub fn try_new_for_associated_window(surface_id: u64, name: &str) -> Option<Self> {
        NATIVE.with_borrow_mut(|runtime| {
            if runtime.fail_associated_create {
                return None;
            }
            let receiver = Arc::new(Mutex::new(Receiver {
                name: name.to_owned(),
                associated_surface_id: Some(surface_id),
                period_ns: runtime.period_ns,
                request_result: runtime.request_result,
                ..Default::default()
            }));
            runtime.receivers.push(receiver.clone());
            Some(Self(receiver))
        })
    }

    pub fn period(&self) -> i64 {
        self.0.lock().unwrap().period_ns
    }

    pub fn request_frame_once(&self, callback: impl FnMut(i64) + Send + 'static) -> i32 {
        let mut receiver = self.0.lock().unwrap();
        let result = receiver.request_result;
        if result == 0 {
            receiver.callbacks.push_back(Box::new(callback));
        }
        result
    }

    pub fn set_expected_frame_rate_range(&self, range: OH_NativeVSync_ExpectedRateRange) -> i32 {
        self.0.lock().unwrap().rates.push(range);
        0
    }
}

fn reset_runtime() {
    NATIVE.with_borrow_mut(|runtime| *runtime = NativeRuntime::default());
}

fn add_mock_window(
    surface_id: Result<u64, MockError>,
    buffer_queue_size: Result<i32, MockError>,
) -> *mut c_void {
    NATIVE.with_borrow_mut(|runtime| {
        runtime.windows.push(Arc::new(Mutex::new(NativeWindowState {
            surface_id,
            buffer_queue_size,
            timestamps: Vec::new(),
            released: false,
        })));
        runtime.windows.len() as *mut c_void
    })
}

fn mock_window(index: usize) -> Arc<Mutex<NativeWindowState>> {
    NATIVE.with_borrow(|runtime| runtime.windows[index].clone())
}

fn receiver(index: usize) -> Arc<Mutex<Receiver>> {
    NATIVE.with_borrow(|runtime| runtime.receivers[index].clone())
}

fn pop_callback(index: usize) -> Callback {
    receiver(index)
        .lock()
        .unwrap()
        .callbacks
        .pop_front()
        .unwrap()
}

fn qos_events() -> Vec<Option<QosLevel>> {
    NATIVE.with_borrow(|runtime| runtime.qos_events.clone())
}

#[test]
fn attach_surface_binds_associated_vsync_and_gates_pacing_by_queue_size() {
    reset_runtime();
    let wake = Arc::new(main_wake::MainWake::default());
    let scheduler = frame::FrameScheduler::new(0, wake);
    let ptr_small = add_mock_window(Ok(42), Ok(2));
    scheduler.attach_surface(Some(ptr_small));
    assert!(scheduler.healthy());
    assert_eq!(receiver(1).lock().unwrap().associated_surface_id, Some(42));
    assert_eq!(receiver(1).lock().unwrap().name, "winit-ohos-0");

    // Queue size < 3 disables desired present timestamp pacing.
    scheduler.set_active(true);
    scheduler.request_frame();
    pop_callback(1)(1_000_000_000);
    let pending = scheduler.take_pending_for_redraw(Instant::now()).unwrap();
    scheduler.begin_redraw(pending.vsync_timestamp_ns, || 120);
    assert!(mock_window(0).lock().unwrap().timestamps.is_empty());

    // Queue size >= 3 enables 1.5-period present timestamp pacing.
    let ptr_large = add_mock_window(Ok(99), Ok(4));
    scheduler.attach_surface(Some(ptr_large));
    assert!(mock_window(0).lock().unwrap().released);
    assert_eq!(receiver(2).lock().unwrap().associated_surface_id, Some(99));
    scheduler.request_frame();
    pop_callback(2)(2_000_000_000);
    let pending = scheduler.take_pending_for_redraw(Instant::now()).unwrap();
    scheduler.begin_redraw(pending.vsync_timestamp_ns, || 120);
    // 120 Hz -> period_ns = 8_333_333 ns -> +1.5*P = 12_499_999 ns.
    let ts = *mock_window(1).lock().unwrap().timestamps.last().unwrap();
    assert_eq!(ts, 2_000_000_000 + 8_333_333 + 8_333_333 / 2);
}

#[test]
fn begin_redraw_hints_ltpo_rate_then_cooldown_resets_it() {
    reset_runtime();
    NATIVE.with_borrow_mut(|rt| rt.period_ns = 8_333_333);
    let wake = Arc::new(main_wake::MainWake::default());
    let scheduler = frame::FrameScheduler::new(1, wake);
    let ptr = add_mock_window(Ok(7), Ok(4));
    scheduler.attach_surface(Some(ptr));
    scheduler.set_active(true);

    scheduler.request_frame();
    pop_callback(1)(10_000_000_000);
    let pending = scheduler.take_pending_for_redraw(Instant::now()).unwrap();
    // Simulate LTPO reporting 60 Hz while idle: begin_redraw ramps to at least 120 Hz.
    scheduler.begin_redraw(pending.vsync_timestamp_ns, || 60);

    let rates = receiver(1).lock().unwrap().rates.clone();
    assert_eq!(
        rates,
        vec![OH_NativeVSync_ExpectedRateRange {
            min: 60,
            max: 120,
            expected: 120,
        }]
    );
    // Does not pre-arm next VSync tick during begin_redraw; continuous redraws arm after the frame.
    assert_eq!(receiver(1).lock().unwrap().callbacks.len(), 0);
    assert_eq!(
        mock_window(0).lock().unwrap().timestamps,
        vec![10_000_000_000 + 8_333_333 + 8_333_333 / 2]
    );

    // Within 150ms cooldown: stays boosted and returns deadline.
    let soon = Instant::now() + Duration::from_millis(20);
    assert!(scheduler.refresh_boost_cooldown(soon, || 120).is_some());

    // After 150ms cooldown, clear the presentation timestamp and rate hint.
    let expired = Instant::now() + Duration::from_millis(200);
    assert!(scheduler.refresh_boost_cooldown(expired, || 120).is_none());
    assert_eq!(
        receiver(1).lock().unwrap().rates.last().copied(),
        Some(OH_NativeVSync_ExpectedRateRange {
            min: 0,
            max: 120,
            expected: 0,
        })
    );
    assert_eq!(
        mock_window(0).lock().unwrap().timestamps.last().copied(),
        Some(0)
    );
}

#[test]
fn unspent_tick_stays_usable_briefly_and_expires_after_idle_pause() {
    reset_runtime();
    let wake = Arc::new(main_wake::MainWake::default());
    let scheduler = frame::FrameScheduler::new(0, wake);
    scheduler.set_active(true);
    scheduler.request_frame();
    pop_callback(0)(500_000);

    let now = Instant::now();
    scheduler.defer_pending(now);
    let hit = scheduler.take_pending_for_redraw(now + Duration::from_millis(2));
    assert!(hit.is_some());
    assert_eq!(hit.unwrap().vsync_timestamp_ns, 500_000);

    // Once deferred and older than UNSPENT_TICK_MAX_AGE (4ms), it is discarded.
    scheduler.request_frame();
    pop_callback(0)(900_000);
    scheduler.defer_pending(now);
    std::thread::sleep(Duration::from_millis(6));
    assert!(scheduler.take_pending_for_redraw(Instant::now()).is_none());
}

#[test]
fn sync_delivery_deduplicates_until_invalidated_and_falls_back_on_vsync_failure() {
    reset_runtime();
    let app = OpenHarmonyApp::default();
    let wake = Arc::new(main_wake::MainWake::default());
    let scheduler = frame::FrameScheduler::new(0, wake);
    scheduler.sync_delivery(&app, 0, true);
    scheduler.sync_delivery(&app, 0, true);
    assert_eq!(app.delivery(0), Some(FrameInputDelivery::OnDemand));
    assert_eq!(app.delivery_calls(), 1);

    scheduler.invalidate_delivery();
    scheduler.sync_delivery(&app, 0, true);
    assert_eq!(app.delivery_calls(), 2);

    // Request failure marks scheduler unhealthy and falls back to Continuous delivery.
    receiver(0).lock().unwrap().request_result = -1;
    scheduler.set_active(true);
    scheduler.request_frame();
    assert!(!scheduler.healthy());
    scheduler.sync_delivery(&app, 0, true);
    assert_eq!(app.delivery(0), Some(FrameInputDelivery::Continuous));
    assert_eq!(app.delivery_calls(), 3);
}

#[test]
fn detach_and_deactivate_release_window_and_clear_boost() {
    reset_runtime();
    let wake = Arc::new(main_wake::MainWake::default());
    let scheduler = frame::FrameScheduler::new(0, wake);
    let ptr = add_mock_window(Ok(11), Ok(3));
    scheduler.attach_surface(Some(ptr));
    scheduler.set_active(true);
    scheduler.request_frame();
    pop_callback(1)(1_000_000);
    let pending = scheduler.take_pending_for_redraw(Instant::now()).unwrap();
    scheduler.begin_redraw(pending.vsync_timestamp_ns, || 120);

    scheduler.detach_surface();
    assert!(mock_window(0).lock().unwrap().released);
}

#[test]
fn end_wake_turn_defers_to_main_thread_and_falls_back_on_bridge_error() {
    let app = OpenHarmonyApp::default();
    let wake = Arc::new(main_wake::MainWake::default());
    let count = Arc::new(AtomicUsize::new(0));
    let counter = count.clone();
    wake.set_waker(move || {
        counter.fetch_add(1, Ordering::Relaxed);
    });

    // Between turns, notifies are coalesced immediately.
    wake.notify();
    wake.notify();
    assert_eq!(count.load(Ordering::Relaxed), 1);

    // During a turn, notifies defer until end_wake_turn dispatches a single main-thread task.
    wake.begin_turn();
    wake.notify();
    wake.notify();
    assert_eq!(count.load(Ordering::Relaxed), 1);
    frame::end_wake_turn(&wake, &app, true);
    assert_eq!(count.load(Ordering::Relaxed), 1);
    assert_eq!(app.run_main_thread_tasks(), 1);
    assert_eq!(count.load(Ordering::Relaxed), 2);

    // If bridge main_thread dispatch is unavailable, fallback wakes directly only when allowed.
    app.0.lock().unwrap().fail_main_thread = true;
    wake.begin_turn();
    wake.notify();
    frame::end_wake_turn(&wake, &app, false);
    assert_eq!(count.load(Ordering::Relaxed), 2);

    wake.begin_turn();
    wake.notify();
    frame::end_wake_turn(&wake, &app, true);
    assert_eq!(count.load(Ordering::Relaxed), 3);
}

#[test]
fn qos_is_shared_by_windows_on_the_same_ui_thread() {
    reset_runtime();
    let wake = Arc::new(main_wake::MainWake::default());
    let a = frame::FrameScheduler::new(0, wake.clone());
    let b = frame::FrameScheduler::new(1, wake);
    let mut qos = frame::UiThreadQos::default();
    for window in [&a, &b] {
        window.set_active(true);
        qos.set(true);
        window.begin_redraw(0, || 60);
    }
    a.set_active(false);
    qos.set(
        [&a, &b]
            .iter()
            .any(|s| s.refresh_boost_cooldown(Instant::now(), || 60).is_some()),
    );
    qos.set(true);
    b.begin_redraw(0, || 60);
    assert_eq!(qos_events(), vec![Some(QosLevel::UserInteractive)]);
    b.set_active(false);
    qos.set(false);
    assert_eq!(qos_events(), vec![Some(QosLevel::UserInteractive), None]);
}

#[test]
fn inactive_fallback_is_on_demand_and_worker_redraw_wakes_the_ui_thread() {
    reset_runtime();
    NATIVE.with_borrow_mut(|rt| rt.fail_create = true);
    let app = OpenHarmonyApp::default();
    let wake = Arc::new(main_wake::MainWake::default());
    let count = Arc::new(AtomicUsize::new(0));
    let copy = count.clone();
    wake.set_waker(move || {
        copy.fetch_add(1, Ordering::Relaxed);
    });
    let scheduler = frame::FrameScheduler::new(0, wake);
    scheduler.set_active(true);
    scheduler.sync_delivery(&app, 0, true);
    assert_eq!(app.delivery(0), Some(FrameInputDelivery::Continuous));
    scheduler.set_active(false);
    scheduler.sync_delivery(&app, 0, false);
    assert_eq!(app.delivery(0), Some(FrameInputDelivery::OnDemand));
    scheduler.set_active(true);
    scheduler.request_redraw();
    assert_eq!(count.load(Ordering::Relaxed), 1);
}

#[test]
fn failed_surface_reassociation_uses_a_fresh_receiver() {
    reset_runtime();
    let scheduler = frame::FrameScheduler::new(0, Arc::new(main_wake::MainWake::default()));
    scheduler.attach_surface(Some(add_mock_window(Ok(7), Ok(3))));
    scheduler.set_active(true);
    scheduler.request_frame();
    let mut late = pop_callback(1);
    scheduler.detach_surface();
    NATIVE.with_borrow_mut(|rt| rt.fail_associated_create = true);
    scheduler.attach_surface(Some(add_mock_window(Ok(9), Ok(3))));
    scheduler.set_active(true);
    scheduler.request_frame();
    late(10);
    assert!(scheduler.take_pending_for_redraw(Instant::now()).is_none());
    assert!(receiver(1).lock().unwrap().callbacks.is_empty());
    assert!(receiver(2).lock().unwrap().associated_surface_id.is_none());
    pop_callback(2)(20);
    assert_eq!(
        scheduler
            .take_pending_for_redraw(Instant::now())
            .unwrap()
            .vsync_timestamp_ns,
        20
    );
}

#[test]
fn pacing_uses_measured_60hz_period_even_with_a_120hz_hint() {
    reset_runtime();
    NATIVE.with_borrow_mut(|rt| rt.period_ns = 16_666_666);
    let scheduler = frame::FrameScheduler::new(0, Arc::new(main_wake::MainWake::default()));
    scheduler.attach_surface(Some(add_mock_window(Ok(1), Ok(4))));
    scheduler.set_active(true);
    scheduler.begin_redraw(1_000_000_000, || 60);
    assert_eq!(mock_window(0).lock().unwrap().timestamps[0], 1_024_999_999);
}

#[test]
fn borrowed_handles_retain_each_exposed_native_object_once() {
    reset_runtime();
    let scheduler = frame::FrameScheduler::new(0, Arc::new(main_wake::MainWake::default()));
    let mut retained = Vec::new();
    let first = NonNull::new(add_mock_window(Ok(7), Ok(3))).unwrap();
    scheduler.attach_surface(Some(first.as_ptr()));
    assert!(scheduler.retain_handle(first, &mut retained));
    assert!(scheduler.retain_handle(first, &mut retained));
    scheduler.detach_surface();
    assert!(!scheduler.retain_handle(first, &mut retained));
    assert_eq!(retained.len(), 1);
    let second = NonNull::new(add_mock_window(Ok(8), Ok(3))).unwrap();
    scheduler.attach_surface(Some(second.as_ptr()));
    assert!(!scheduler.retain_handle(first, &mut retained));
    assert!(scheduler.retain_handle(second, &mut retained));
    assert_eq!(retained.len(), 2);
}
