//! Standalone OpenHarmony demo using upstream `winit` with the external `winit-ohos` backend.

#[cfg(target_env = "ohos")]
mod egl;

#[cfg(target_env = "ohos")]
mod app {
    use std::time::{Duration, Instant};

    use winit::application::ApplicationHandler;
    use winit::cursor::{Cursor, CustomCursorSource};
    use winit::data_transfer::{TransferType, TypeHint};
    use winit::dpi::{PhysicalPosition, PhysicalSize};
    use winit::error::{CreateWindowError, RequestError};
    use winit::event::{ElementState, StartCause, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
    use winit::icon::RgbaIcon;
    use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    use winit::window::{
        CursorGrabMode, ImeCapabilities, ImeEnableRequest, ImeHint, ImePurpose, ImeRequest,
        ImeRequestData, Window, WindowAttributes, WindowId, WindowType,
    };
    use winit_ohos::ability::{ability, OpenHarmonyApp};
    use winit_ohos::{
        api_capabilities, ActiveEventLoopExtOpenHarmony, ApiCapabilities, DataTransferType,
        EventLoop as OhosEventLoop, EventLoopExtOpenHarmony, WindowAttributesExtOpenHarmony,
        WindowExtOpenHarmony, MIN_API,
    };

    use super::egl::{EglRenderer, RenderSnapshot};

    const TOTAL_STAGES: u32 = 6;

    #[derive(Debug)]
    enum ProbePhase {
        Burst120 {
            frames: u32,
            started: Option<Instant>,
            last_frame: Option<Instant>,
            deltas_ms: Vec<f64>,
        },
        IdleCheck {
            started: Instant,
            idle_redraws: u32,
        },
        WaitUntilCheck,
        SubWindowRender {
            frames: u32,
            deadline: Instant,
        },
        SubWindowClosing {
            rendered_frames: u32,
            deadline: Instant,
        },
        Done,
    }

    struct ProbeResults {
        provider_ok: bool,
        api_caps: ApiCapabilities,
        api_caps_ok: bool,
        cursor_grab_gate_ok: bool,
        window_ok: bool,
        popup_rejected: bool,
        dialog_rejected: bool,
        independent_popup_rejected: bool,
        transfer_type_ok: bool,
        custom_cursor_ok: bool,
        monitors_ok: bool,
        video_modes_ok: bool,
        real_window_id_logged: bool,
        vsync_ok: bool,
        idle_proxy_ok: bool,
        wait_until_ok: bool,
        ime_ok: bool,
        sub_window_ok: bool,
        sub_attributes_ok: bool,
        early_window_events: u32,
    }

    impl ProbeResults {
        fn all_mandatory_ok(&self) -> bool {
            self.provider_ok
                && self.api_caps_ok
                && self.cursor_grab_gate_ok
                && self.window_ok
                && self.popup_rejected
                && self.dialog_rejected
                && self.independent_popup_rejected
                && self.transfer_type_ok
                && self.custom_cursor_ok
                && self.monitors_ok
                && self.video_modes_ok
                && self.vsync_ok
                && self.idle_proxy_ok
                && self.wait_until_ok
                && self.ime_ok
                && self.real_window_id_logged
                && self.sub_attributes_ok
                && self.sub_window_ok
                && self.early_window_events == 0
        }
    }

    struct DemoApp {
        proxy: EventLoopProxy,
        expected_module: Option<String>,
        renderer: Option<EglRenderer>,
        root_window: Option<Box<dyn Window>>,
        sub_window: Option<Box<dyn Window>>,
        sub_window_id: Option<WindowId>,
        sub_target_size: PhysicalSize<u32>,
        phase: ProbePhase,
        results: ProbeResults,
        stage_progress: u32,
        probes_passed: Option<bool>,
        frame_index: u64,
        pointer_pos: Option<(f64, f64)>,
        pointer_pressed: bool,
        trail: Vec<(f64, f64)>,
        key_flash_frames: u32,
        last_move_log: Option<Instant>,
        focused: bool,
        ime_probed_while_focused: bool,
    }

    impl DemoApp {
        fn new(
            proxy: EventLoopProxy,
            expected_module: Option<String>,
            provider_ok: bool,
            api_caps: ApiCapabilities,
            api_caps_ok: bool,
        ) -> Self {
            Self {
                proxy,
                expected_module,
                renderer: None,
                root_window: None,
                sub_window: None,
                sub_window_id: None,
                sub_target_size: PhysicalSize::new(416, 320),
                phase: ProbePhase::Burst120 {
                    frames: 0,
                    started: None,
                    last_frame: None,
                    deltas_ms: Vec::with_capacity(120),
                },
                results: ProbeResults {
                    provider_ok,
                    api_caps,
                    api_caps_ok,
                    cursor_grab_gate_ok: false,
                    window_ok: false,
                    popup_rejected: false,
                    dialog_rejected: false,
                    independent_popup_rejected: false,
                    transfer_type_ok: false,
                    custom_cursor_ok: false,
                    monitors_ok: false,
                    video_modes_ok: false,
                    real_window_id_logged: false,
                    vsync_ok: false,
                    idle_proxy_ok: false,
                    wait_until_ok: false,
                    ime_ok: false,
                    sub_window_ok: false,
                    sub_attributes_ok: false,
                    early_window_events: 0,
                },
                stage_progress: 1,
                probes_passed: None,
                frame_index: 0,
                pointer_pos: None,
                pointer_pressed: false,
                trail: Vec::with_capacity(24),
                key_flash_frames: 0,
                last_move_log: None,
                focused: false,
                ime_probed_while_focused: false,
            }
        }

        fn ensure_renderer(&mut self) -> Option<&mut EglRenderer> {
            if self.renderer.is_none() {
                match EglRenderer::new() {
                    Ok(renderer) => self.renderer = Some(renderer),
                    Err(err) => log::error!("WINIT_OHOS_EGL init_error={err}"),
                }
            }
            self.renderer.as_mut()
        }

        fn push_trail(&mut self, pos: (f64, f64)) {
            if self.trail.len() >= 24 {
                self.trail.remove(0);
            }
            self.trail.push(pos);
        }

        fn log_summary(&self, pass: bool) {
            let summary = if pass { "PASS" } else { "FAIL" };
            let caps = self.results.api_caps;
            log::info!(
                "WINIT_OHOS_PROBE summary={summary} provider={} api_caps={} min_api={} api_level={} api23={} api26={} cursor_grab_gate={} window={} popup_rejected={} dialog_rejected={} independent_popup_rejected={} transfer_type={} custom_cursor={} monitors={} video_modes={} vsync={} idle_proxy={} wait_until={} ime={} sub_window_ok={} sub_attributes_ok={} early_window_events={} real_window_id_resolved={}",
                self.results.provider_ok,
                self.results.api_caps_ok,
                caps.minimum_api_level,
                caps.api_level,
                caps.api23,
                caps.api26,
                self.results.cursor_grab_gate_ok,
                self.results.window_ok,
                self.results.popup_rejected,
                self.results.dialog_rejected,
                self.results.independent_popup_rejected,
                self.results.transfer_type_ok,
                self.results.custom_cursor_ok,
                self.results.monitors_ok,
                self.results.video_modes_ok,
                self.results.vsync_ok,
                self.results.idle_proxy_ok,
                self.results.wait_until_ok,
                self.results.ime_ok,
                self.results.sub_window_ok,
                self.results.sub_attributes_ok,
                self.results.early_window_events,
                self.results.real_window_id_logged,
            );
        }

        fn run_ime_probe(&mut self) -> bool {
            let Some(root) = &self.root_window else {
                return false;
            };
            let caps = ImeCapabilities::new()
                .with_hint_and_purpose()
                .with_cursor_area();
            let enable_data = ImeRequestData::default()
                .with_hint_and_purpose(ImeHint::NONE, ImePurpose::Normal)
                .with_cursor_area(
                    PhysicalPosition::new(100, 200).into(),
                    PhysicalSize::new(240, 48).into(),
                );
            let enable_req =
                ImeEnableRequest::new(caps, enable_data).expect("valid IME enable request");
            let enable_res = root.request_ime_update(ImeRequest::Enable(enable_req));
            let update_res = root.request_ime_update(ImeRequest::Update(
                ImeRequestData::default().with_cursor_area(
                    PhysicalPosition::new(120, 240).into(),
                    PhysicalSize::new(260, 52).into(),
                ),
            ));
            let disable_res = root.request_ime_update(ImeRequest::Disable);

            let ok = enable_res.is_ok() && update_res.is_ok() && disable_res.is_ok();
            self.results.ime_ok = ok;
            if self.focused {
                self.ime_probed_while_focused = true;
            }
            log::info!(
                "WINIT_OHOS_PROBE stage=ime focused={} enable={} update={} disable={}",
                self.focused,
                enable_res.is_ok(),
                update_res.is_ok(),
                disable_res.is_ok()
            );
            ok
        }

        fn finish_all_probes(&mut self, event_loop: &dyn ActiveEventLoop) {
            self.phase = ProbePhase::Done;
            self.stage_progress = TOTAL_STAGES;
            let pass = self.results.all_mandatory_ok();
            self.probes_passed = Some(pass);
            event_loop.set_control_flow(ControlFlow::Wait);
            if let Some(root) = &self.root_window {
                root.request_redraw();
            }
            self.log_summary(pass);
        }

        fn run_ime_and_spawn_sub_window(&mut self, event_loop: &dyn ActiveEventLoop) {
            let Some(root) = &self.root_window else {
                self.finish_all_probes(event_loop);
                return;
            };
            let sub_target_size = compute_sub_target_size(root.as_ref());

            self.run_ime_probe();
            self.stage_progress = 5;

            self.sub_target_size = sub_target_size;
            let sub_attrs = WindowAttributes::default()
                .with_title("winit-ohos sub")
                .with_surface_size(sub_target_size)
                .with_surface_resize_increments(PhysicalSize::new(16, 16))
                .with_visible(false)
                .with_background_color(Some(0xff142030));
            match event_loop.create_window(sub_attrs) {
                Ok(sub) => {
                    let sub_id = sub.id();
                    // Both calls must work before the first XComponent surface exists.
                    let hidden = sub.is_visible() == Some(false);
                    sub.set_resizable(false);
                    sub.set_visible(true);
                    let sub_icon =
                        RgbaIcon::new(vec![0xff; 2 * 2 * 4], 2, 2).expect("valid 2x2 RGBA icon");
                    sub.set_window_icon(Some(sub_icon.into()));
                    self.results.sub_attributes_ok = hidden;
                    log::info!(
                        "WINIT_OHOS_PROBE stage=early_attributes hidden={hidden} resizable={} increments={:?} target_size={sub_target_size:?}",
                        sub.is_resizable(),
                        sub.surface_resize_increments()
                    );
                    log::info!(
                        "WINIT_OHOS_PROBE stage=sub_window_created sub_id={sub_id:?} real_window_id={:?}",
                        sub.real_window_id()
                    );
                    self.sub_window_id = Some(sub_id);
                    self.sub_window = Some(sub);
                    let deadline = Instant::now() + Duration::from_millis(3000);
                    event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
                    self.phase = ProbePhase::SubWindowRender {
                        frames: 0,
                        deadline,
                    };
                }
                Err(err) => {
                    log::warn!("WINIT_OHOS_PROBE stage=sub_window created=false err={err}");
                    self.finish_all_probes(event_loop);
                }
            }
        }

        fn begin_close_sub_window(
            &mut self,
            event_loop: &dyn ActiveEventLoop,
            rendered_frames: u32,
        ) {
            if let (Some(sub_id), Some(renderer)) = (self.sub_window_id, self.renderer.as_mut()) {
                renderer.destroy_surface(sub_id);
            }
            self.sub_window = None;
            let deadline = Instant::now() + Duration::from_millis(500);
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
            self.phase = ProbePhase::SubWindowClosing {
                rendered_frames,
                deadline,
            };
        }

        fn render_window(&mut self, window_id: WindowId, event_loop: &dyn ActiveEventLoop) {
            let is_sub = self.sub_window_id == Some(window_id);
            let window_ref = if is_sub {
                self.sub_window.as_deref()
            } else if self
                .root_window
                .as_ref()
                .is_some_and(|w| w.id() == window_id)
            {
                self.root_window.as_deref()
            } else {
                None
            };
            let Some(window) = window_ref else {
                return;
            };

            if !is_sub && !self.results.real_window_id_logged {
                if let Some(real_id) = window.real_window_id() {
                    self.results.real_window_id_logged = true;
                    let cursor_grab_gate_ok = if !self.results.api_caps.api23 {
                        matches!(
                            window.set_cursor_grab(CursorGrabMode::Locked),
                            Err(RequestError::NotSupported(ref err))
                                if !err.to_string().contains("not ready")
                        )
                    } else {
                        !matches!(
                            window.set_cursor_grab(CursorGrabMode::None),
                            Err(RequestError::NotSupported(_))
                        )
                    };
                    self.results.cursor_grab_gate_ok = cursor_grab_gate_ok;
                    log::info!(
                        "WINIT_OHOS_PROBE stage=real_window_id id={real_id} cursor_grab_gate={cursor_grab_gate_ok}"
                    );
                }
            }

            let size = window.surface_size();
            let safe_area = window.safe_area();

            let Some(renderer) = self.renderer.as_mut() else {
                return;
            };
            if !renderer.has_surface(window_id) {
                if let Err(err) = renderer.ensure_surface(window_id, window) {
                    log::error!("WINIT_OHOS_EGL ensure_surface_error={err}");
                    return;
                }
            }

            self.frame_index += 1;
            let snapshot = RenderSnapshot {
                is_sub_window: is_sub,
                frame_index: self.frame_index,
                probes_passed: self.probes_passed,
                stage_progress: self.stage_progress,
                stage_total: TOTAL_STAGES,
                safe_area,
                pointer_pos: if is_sub { None } else { self.pointer_pos },
                pointer_pressed: self.pointer_pressed,
                trail: if is_sub {
                    Vec::new()
                } else {
                    self.trail.clone()
                },
                key_flash_frames: self.key_flash_frames,
            };
            if self.key_flash_frames > 0 {
                self.key_flash_frames -= 1;
            }
            if let Err(err) = renderer.render_frame(window_id, size, &snapshot) {
                log::error!("WINIT_OHOS_EGL render_error={err}");
                return;
            }

            if !is_sub {
                let transition_to_idle = if let ProbePhase::Burst120 {
                    frames,
                    started,
                    last_frame,
                    deltas_ms,
                } = &mut self.phase
                {
                    let now = Instant::now();
                    if started.is_none() {
                        *started = Some(now);
                    }
                    if let Some(prev) = *last_frame {
                        deltas_ms.push(now.duration_since(prev).as_secs_f64() * 1000.0);
                    }
                    *last_frame = Some(now);
                    *frames += 1;

                    if *frames < 120 {
                        if let Some(root) = &self.root_window {
                            root.request_redraw();
                        }
                        None
                    } else {
                        let elapsed_ms =
                            started.map_or(0.0, |t| now.duration_since(t).as_secs_f64() * 1000.0);
                        let fps = if elapsed_ms > 0.0 {
                            (f64::from(*frames - 1) * 1000.0) / elapsed_ms
                        } else {
                            0.0
                        };
                        let p95_ms = percentile_95(deltas_ms);
                        self.results.vsync_ok = *frames == 120 && elapsed_ms > 0.0;
                        self.stage_progress = 3;
                        log::info!(
                            "WINIT_OHOS_PROBE stage=vsync_burst frames={} elapsed_ms={elapsed_ms:.1} fps={fps:.1} p95_ms={p95_ms:.2} real_window_id={:?}",
                            *frames,
                            self.root_window.as_ref().and_then(|w| w.real_window_id()),
                        );
                        Some(())
                    }
                } else {
                    if let ProbePhase::IdleCheck { idle_redraws, .. } = &mut self.phase {
                        *idle_redraws += 1;
                    }
                    None
                };

                if transition_to_idle.is_some() {
                    event_loop.set_control_flow(ControlFlow::Wait);
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(400));
                        proxy.wake_up();
                    });
                    self.phase = ProbePhase::IdleCheck {
                        started: Instant::now(),
                        idle_redraws: 0,
                    };
                }
            } else if let ProbePhase::SubWindowRender { frames, .. } = &mut self.phase {
                // WM applies the content-size correction asynchronously. Require
                // ten actual frames at the requested size within the same deadline.
                if size != self.sub_target_size {
                    return;
                }
                *frames += 1;
                if *frames < 10 {
                    if let Some(sub) = &self.sub_window {
                        sub.request_redraw();
                    }
                } else {
                    let count = *frames;
                    let increments = window.surface_resize_increments();
                    let resizable = window.is_resizable();
                    let visible = window.is_visible();
                    let safe_area_ok = safe_area.top + safe_area.bottom <= size.height
                        && safe_area.left + safe_area.right <= size.width;
                    self.results.sub_attributes_ok &= !resizable
                        && visible == Some(true)
                        && increments == Some(PhysicalSize::new(16, 16))
                        && safe_area_ok;
                    log::info!(
                        "WINIT_OHOS_PROBE stage=late_attributes size={size:?} resizable={resizable} visible={visible:?} increments={increments:?} safe_area={safe_area:?} safe_area_ok={safe_area_ok}"
                    );
                    self.begin_close_sub_window(event_loop, count);
                }
            }
        }
    }

    impl ApplicationHandler for DemoApp {
        fn new_events(&mut self, event_loop: &dyn ActiveEventLoop, cause: StartCause) {
            if matches!(cause, StartCause::ResumeTimeReached { .. }) {
                match self.phase {
                    ProbePhase::WaitUntilCheck => {
                        self.results.wait_until_ok = true;
                        log::info!("WINIT_OHOS_PROBE stage=wait_until resumed=true");
                        self.run_ime_and_spawn_sub_window(event_loop);
                    }
                    ProbePhase::SubWindowRender { frames, deadline }
                        if Instant::now() >= deadline =>
                    {
                        log::warn!(
                            "WINIT_OHOS_PROBE stage=sub_window_timeout rendered_frames={frames}"
                        );
                        self.begin_close_sub_window(event_loop, frames);
                    }
                    ProbePhase::SubWindowClosing {
                        rendered_frames,
                        deadline,
                    } if Instant::now() >= deadline => {
                        log::info!(
                            "WINIT_OHOS_PROBE stage=sub_window rendered_frames={rendered_frames} destroyed_event=false"
                        );
                        self.finish_all_probes(event_loop);
                    }
                    _ => {}
                }
            }
        }

        fn resumed(&mut self, _event_loop: &dyn ActiveEventLoop) {
            log::info!("WINIT_OHOS_EVENT resumed");
        }

        fn suspended(&mut self, _event_loop: &dyn ActiveEventLoop) {
            log::info!("WINIT_OHOS_EVENT suspended");
        }

        fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
            if let ProbePhase::IdleCheck {
                started,
                idle_redraws,
            } = self.phase
            {
                let idle_ms = started.elapsed().as_millis();
                self.results.idle_proxy_ok = idle_redraws == 0;
                self.stage_progress = 4;
                log::info!(
                    "WINIT_OHOS_PROBE stage=idle_and_proxy idle_ms={idle_ms} idle_redraws={idle_redraws} proxy_woke=true"
                );
                let deadline = Instant::now() + Duration::from_millis(250);
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
                self.phase = ProbePhase::WaitUntilCheck;
            } else {
                log::info!("WINIT_OHOS_EVENT proxy_wake_up");
            }
        }

        fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
            if self.root_window.is_none() {
                let active_app_ok =
                    event_loop.openharmony_app().module_name() == self.expected_module;
                let root = event_loop
                    .create_window(WindowAttributes::default().with_title("winit-ohos demo"))
                    .expect("create root window");

                let popup_attrs = WindowAttributes::default().with_window_type(WindowType::Popup);
                let child_popup_attrs = WindowAttributes::default()
                    .with_window_type(WindowType::Popup)
                    .with_independent_window(false);
                let popup_rejected = matches!(
                    event_loop.create_window(popup_attrs),
                    Err(CreateWindowError::PopupNotSupported)
                ) && matches!(
                    event_loop.create_window(child_popup_attrs),
                    Err(CreateWindowError::PopupNotSupported)
                );

                let dialog_attrs = WindowAttributes::default().with_window_type(WindowType::Dialog);
                let dialog_rejected = matches!(
                    event_loop.create_window(dialog_attrs),
                    Err(CreateWindowError::DialogNotSupported)
                );

                let independent_popup_attrs = WindowAttributes::default()
                    .with_window_type(WindowType::Popup)
                    .with_independent_window(true);
                let independent_popup_rejected = matches!(
                    event_loop.create_window(independent_popup_attrs),
                    Err(CreateWindowError::InvalidAttribute(_))
                );
                let transfer_type_ok =
                    DataTransferType::new("image/png").matches(&TypeHint::Image {
                        extension_hint: None,
                    });

                let cursor_source = CustomCursorSource::from_rgba(vec![255; 4 * 4 * 4], 4, 4, 1, 1)
                    .expect("valid 4x4 RGBA cursor");
                let custom_cursor = event_loop.create_custom_cursor(cursor_source);
                let custom_cursor_ok = match &custom_cursor {
                    Ok(cursor) => {
                        root.set_cursor(Cursor::Custom(cursor.clone()));
                        true
                    }
                    Err(_) => false,
                };

                root.set_title("winit-ohos demo (active)");
                root.set_content_protected(false);
                root.focus_window();

                let monitors: Vec<_> = event_loop.available_monitors().collect();
                let primary = event_loop.primary_monitor();
                let current = root.current_monitor();
                let monitors_ok = !monitors.is_empty() && primary.is_some();
                let primary_modes: Vec<_> = primary
                    .as_ref()
                    .map(|m| m.video_modes().collect())
                    .unwrap_or_default();
                let primary_rate = primary
                    .as_ref()
                    .and_then(|m| m.current_video_mode())
                    .and_then(|mode| mode.refresh_rate_millihertz());
                let video_modes_count = primary_modes.len();
                let video_modes_ok = !primary_modes.is_empty()
                    && primary_modes.windows(2).all(|pair| {
                        pair[0].refresh_rate_millihertz() <= pair[1].refresh_rate_millihertz()
                    })
                    && primary_rate.is_none_or(|rate| {
                        primary_modes
                            .iter()
                            .any(|mode| mode.refresh_rate_millihertz() == Some(rate))
                    });

                let window_app_ok = root.openharmony_app().module_name() == self.expected_module;
                self.results.window_ok =
                    active_app_ok && window_app_ok && root.surface_size().width > 0;
                self.results.popup_rejected = popup_rejected;
                self.results.dialog_rejected = dialog_rejected;
                self.results.independent_popup_rejected = independent_popup_rejected;
                self.results.transfer_type_ok = transfer_type_ok;
                self.results.custom_cursor_ok = custom_cursor_ok;
                self.results.monitors_ok = monitors_ok;
                self.results.video_modes_ok = video_modes_ok;
                self.stage_progress = 2;

                let caps = self.results.api_caps;
                log::info!(
                    "WINIT_OHOS_PROBE stage=window active_app_ok={active_app_ok} window_app_ok={window_app_ok} min_api={} api_level={} api23={} api26={} module={:?} size={:?} outer={:?} scale={} safe_area={:?} theme={:?} content_rect={:?} real_window_id={:?} monitors={} primary={} current_mon={} primary_mhz={:?} video_modes_count={video_modes_count} video_modes_ok={video_modes_ok} popup_rejected={popup_rejected} dialog_rejected={dialog_rejected} independent_popup_rejected={independent_popup_rejected} transfer_type={transfer_type_ok} custom_cursor={custom_cursor_ok}",
                    caps.minimum_api_level,
                    caps.api_level,
                    caps.api23,
                    caps.api26,
                    root.openharmony_app().module_name(),
                    root.surface_size(),
                    root.outer_size(),
                    root.scale_factor(),
                    root.safe_area(),
                    root.theme(),
                    root.content_rect(),
                    root.real_window_id(),
                    monitors.len(),
                    primary.is_some(),
                    current.is_some(),
                    primary_rate,
                );

                self.root_window = Some(root);
            }

            let root_pair = self.root_window.as_ref().map(|w| w.id());
            let sub_pair = self.sub_window.as_ref().map(|w| w.id());

            self.ensure_renderer();

            if let Some(root_id) = root_pair {
                if let (Some(renderer), Some(root)) =
                    (self.renderer.as_mut(), self.root_window.as_deref())
                {
                    if let Err(err) = renderer.ensure_surface(root_id, root) {
                        log::error!("WINIT_OHOS_EGL root ensure_surface_error={err}");
                    }
                    root.request_redraw();
                }
            }
            if let Some(sub_id) = sub_pair {
                if let (Some(renderer), Some(sub)) =
                    (self.renderer.as_mut(), self.sub_window.as_deref())
                {
                    if let Err(err) = renderer.ensure_surface(sub_id, sub) {
                        log::error!("WINIT_OHOS_EGL sub ensure_surface_error={err}");
                    }
                    sub.request_redraw();
                }
            }
        }

        fn destroy_surfaces(&mut self, _event_loop: &dyn ActiveEventLoop) {
            if let Some(renderer) = self.renderer.as_mut() {
                renderer.destroy_all_surfaces();
            }
            log::info!("WINIT_OHOS_EVENT destroy_surfaces");
        }

        fn window_event(
            &mut self,
            event_loop: &dyn ActiveEventLoop,
            window_id: WindowId,
            event: WindowEvent,
        ) {
            if self.root_window.is_none() {
                self.results.early_window_events += 1;
            }
            match event {
                WindowEvent::RedrawRequested => {
                    self.render_window(window_id, event_loop);
                }
                WindowEvent::CloseRequested => {
                    log::info!("WINIT_OHOS_EVENT close_requested window={window_id:?}");
                    if self.sub_window_id == Some(window_id) {
                        self.sub_window = None;
                    } else {
                        event_loop.exit();
                    }
                }
                WindowEvent::Destroyed => {
                    log::info!("WINIT_OHOS_EVENT destroyed window={window_id:?}");
                    if let Some(renderer) = self.renderer.as_mut() {
                        renderer.destroy_surface(window_id);
                    }
                    if self.sub_window_id == Some(window_id) {
                        self.sub_window = None;
                        if let ProbePhase::SubWindowClosing {
                            rendered_frames, ..
                        } = self.phase
                        {
                            log::info!(
                                "WINIT_OHOS_PROBE stage=sub_window rendered_frames={rendered_frames} destroyed_event=true"
                            );
                            self.results.sub_window_ok = rendered_frames == 10;
                            self.finish_all_probes(event_loop);
                        }
                    }
                }
                WindowEvent::SurfaceResized(size) => {
                    log::info!(
                        "WINIT_OHOS_EVENT surface_resized window={window_id:?} size={size:?}"
                    );
                    if let Some(root) = &self.root_window {
                        if root.id() == window_id {
                            root.request_redraw();
                        }
                    }
                }
                WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                    log::info!("WINIT_OHOS_EVENT scale_factor_changed scale={scale_factor}");
                    if let Some(root) = &self.root_window {
                        root.request_redraw();
                    }
                }
                WindowEvent::ThemeChanged(theme) => {
                    log::info!("WINIT_OHOS_EVENT theme_changed theme={theme:?}");
                    if let Some(root) = &self.root_window {
                        root.request_redraw();
                    }
                }
                WindowEvent::Focused(focused) => {
                    log::info!("WINIT_OHOS_EVENT focused={focused} window={window_id:?}");
                    if self
                        .root_window
                        .as_ref()
                        .is_some_and(|w| w.id() == window_id)
                    {
                        self.focused = focused;
                        if focused
                            && matches!(self.phase, ProbePhase::Done)
                            && !self.results.ime_ok
                            && !self.ime_probed_while_focused
                        {
                            self.ime_probed_while_focused = true;
                            if self.run_ime_probe() {
                                let pass = self.results.all_mandatory_ok();
                                self.probes_passed = Some(pass);
                                self.log_summary(pass);
                                if let Some(root) = &self.root_window {
                                    root.request_redraw();
                                }
                            }
                        }
                    }
                }
                WindowEvent::Occluded(occluded) => {
                    log::info!("WINIT_OHOS_EVENT occluded={occluded} window={window_id:?}");
                }
                WindowEvent::PointerEntered { position, kind, .. } => {
                    self.pointer_pos = Some((position.x, position.y));
                    log::info!(
                        "WINIT_OHOS_EVENT pointer_entered pos=({:.1},{:.1}) kind={kind:?}",
                        position.x,
                        position.y
                    );
                    if let Some(root) = &self.root_window {
                        root.request_redraw();
                    }
                }
                WindowEvent::PointerLeft { position, kind, .. } => {
                    log::info!("WINIT_OHOS_EVENT pointer_left pos={position:?} kind={kind:?}");
                    if let Some(root) = &self.root_window {
                        root.request_redraw();
                    }
                }
                WindowEvent::PointerMoved {
                    position, source, ..
                } => {
                    self.pointer_pos = Some((position.x, position.y));
                    self.push_trail((position.x, position.y));
                    let should_log = self
                        .last_move_log
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(100));
                    if should_log {
                        self.last_move_log = Some(Instant::now());
                        log::info!(
                            "WINIT_OHOS_EVENT pointer_moved pos=({:.1},{:.1}) source={source:?}",
                            position.x,
                            position.y
                        );
                    }
                    if let Some(root) = &self.root_window {
                        root.request_redraw();
                    }
                }
                WindowEvent::PointerButton {
                    state,
                    position,
                    button,
                    ..
                } => {
                    self.pointer_pos = Some((position.x, position.y));
                    self.pointer_pressed = state == ElementState::Pressed;
                    self.push_trail((position.x, position.y));
                    log::info!(
                        "WINIT_OHOS_EVENT pointer_button state={state:?} pos=({:.1},{:.1}) button={button:?}",
                        position.x,
                        position.y
                    );
                    if let Some(root) = &self.root_window {
                        root.request_redraw();
                    }
                }
                WindowEvent::MouseWheel {
                    delta,
                    phase,
                    source,
                    ..
                } => {
                    log::info!(
                        "WINIT_OHOS_EVENT mouse_wheel delta={delta:?} phase={phase:?} source={source:?}"
                    );
                    if let Some(root) = &self.root_window {
                        root.request_redraw();
                    }
                }
                WindowEvent::KeyboardInput {
                    event: key,
                    is_synthetic,
                    ..
                } => {
                    self.key_flash_frames = 8;
                    log::info!(
                        "WINIT_OHOS_EVENT keyboard state={:?} physical={:?} logical={:?} synthetic={is_synthetic}",
                        key.state,
                        key.physical_key,
                        key.logical_key
                    );
                    if let Some(root) = &self.root_window {
                        root.request_redraw();
                    }
                }
                WindowEvent::Ime(ime) => {
                    let edits = self
                        .root_window
                        .as_deref()
                        .map(|w| w.take_ime_edits().len())
                        .unwrap_or(0);
                    log::info!("WINIT_OHOS_EVENT ime={ime:?} native_edits={edits}");
                }
                _ => {}
            }
        }

        fn device_event(
            &mut self,
            _event_loop: &dyn ActiveEventLoop,
            device_id: Option<winit::event::DeviceId>,
            event: winit::event::DeviceEvent,
        ) {
            log::info!("WINIT_OHOS_DEVICE_EVENT device_id={device_id:?} event={event:?}");
        }
    }

    fn compute_sub_target_size(root: &dyn Window) -> PhysicalSize<u32> {
        let scale = root.scale_factor().max(1.0);
        let root_size = root.surface_size();
        let align_up_16 = |px: u32| px.div_ceil(16) * 16;
        let max_w = (root_size.width.saturating_sub(160) / 16 * 16).max(416);
        let max_h = (root_size.height.saturating_sub(240) / 16 * 16).max(320);
        let target_w = align_up_16((360.0 * scale).ceil() as u32).min(max_w);
        let target_h = align_up_16((280.0 * scale).ceil() as u32).min(max_h);
        PhysicalSize::new(target_w, target_h)
    }

    fn percentile_95(samples: &[f64]) -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        let mut sorted = samples.to_vec();
        sorted.sort_by(f64::total_cmp);
        let idx = ((sorted.len() * 95) / 100).min(sorted.len() - 1);
        sorted[idx]
    }

    #[ability]
    fn openharmony_app(app: OpenHarmonyApp) {
        ohos_hilog_binding::log::init_once(
            ohos_hilog_binding::log::Config::default().with_max_level(log::LevelFilter::Info),
        );

        let backend = OhosEventLoop::from_openharmony_app(app).expect("create OHOS event loop");
        let mut event_loop = EventLoop::from_backend(Box::new(backend));

        let backend_module = event_loop.backend().openharmony_app().module_name();
        let backend_base = event_loop.backend().openharmony_app().base_path();
        let app_ok = backend_module.is_some() || backend_base.is_some();
        let rwh_ok = event_loop
            .display_handle()
            .is_ok_and(|h| matches!(h.as_raw(), RawDisplayHandle::Ohos(_)));
        let run_on_demand_none = event_loop.run_on_demand_ext().is_none();
        let pump_events_none = event_loop.pump_events_ext().is_none();
        let event_loop = match event_loop.into_never_return() {
            Ok(_) => panic!("winit-ohos must not implement never_return"),
            Err(el) => el,
        };
        let provider_ok = app_ok && rwh_ok && run_on_demand_none && pump_events_none;
        let caps = api_capabilities();
        let api_caps_ok = caps.minimum_api_level == MIN_API
            && caps.api_level >= caps.minimum_api_level
            && caps.api23 == (caps.compiled_api23 && caps.api_level >= 23)
            && caps.api26 == (caps.compiled_api26 && caps.api_level >= 26);
        log::info!(
            "WINIT_OHOS_PROBE stage=provider app_ok={app_ok} module={backend_module:?} rwh_ok={rwh_ok} run_on_demand_none={run_on_demand_none} pump_events_none={pump_events_none} never_return_err=true api_caps_ok={api_caps_ok} min_api={} api_level={} api23={} api26={}",
            caps.minimum_api_level,
            caps.api_level,
            caps.api23,
            caps.api26,
        );

        let proxy = event_loop.create_proxy();
        event_loop
            .run_app(Box::new(DemoApp::new(
                proxy,
                backend_module,
                provider_ok,
                caps,
                api_caps_ok,
            )))
            .expect("register OHOS event loop");
    }
}
