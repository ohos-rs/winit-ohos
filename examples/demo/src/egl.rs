use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;

use winit::dpi::{PhysicalInsets, PhysicalSize};
use winit::raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

type EGLDisplay = *mut c_void;
type EGLConfig = *mut c_void;
type EGLContext = *mut c_void;
type EGLSurface = *mut c_void;
type EGLNativeDisplayType = *mut c_void;
type EGLNativeWindowType = *mut c_void;
type EGLint = i32;
type EGLBoolean = u32;
type EGLenum = u32;

const EGL_TRUE: EGLBoolean = 1;
const EGL_NONE: EGLint = 0x3038;
const EGL_RED_SIZE: EGLint = 0x3024;
const EGL_GREEN_SIZE: EGLint = 0x3023;
const EGL_BLUE_SIZE: EGLint = 0x3022;
const EGL_ALPHA_SIZE: EGLint = 0x3021;
const EGL_SURFACE_TYPE: EGLint = 0x3033;
const EGL_WINDOW_BIT: EGLint = 0x0004;
const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
const EGL_OPENGL_ES3_BIT: EGLint = 0x00000040;
const EGL_CONTEXT_CLIENT_VERSION: EGLint = 0x3098;
const EGL_OPENGL_ES_API: EGLenum = 0x30A0;
const EGL_SUCCESS: EGLint = 0x3000;

const GL_COLOR_BUFFER_BIT: u32 = 0x00004000;
const GL_SCISSOR_TEST: u32 = 0x0C11;

#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetDisplay(display_id: EGLNativeDisplayType) -> EGLDisplay;
    fn eglInitialize(display: EGLDisplay, major: *mut EGLint, minor: *mut EGLint) -> EGLBoolean;
    fn eglBindAPI(api: EGLenum) -> EGLBoolean;
    fn eglChooseConfig(
        display: EGLDisplay,
        attrib_list: *const EGLint,
        configs: *mut EGLConfig,
        config_size: EGLint,
        num_config: *mut EGLint,
    ) -> EGLBoolean;
    fn eglCreateContext(
        display: EGLDisplay,
        config: EGLConfig,
        share_context: EGLContext,
        attrib_list: *const EGLint,
    ) -> EGLContext;
    fn eglCreateWindowSurface(
        display: EGLDisplay,
        config: EGLConfig,
        win: EGLNativeWindowType,
        attrib_list: *const EGLint,
    ) -> EGLSurface;
    fn eglMakeCurrent(
        display: EGLDisplay,
        draw: EGLSurface,
        read: EGLSurface,
        ctx: EGLContext,
    ) -> EGLBoolean;
    fn eglSwapInterval(display: EGLDisplay, interval: EGLint) -> EGLBoolean;
    fn eglSwapBuffers(display: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
    fn eglDestroySurface(display: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
    fn eglDestroyContext(display: EGLDisplay, ctx: EGLContext) -> EGLBoolean;
    fn eglTerminate(display: EGLDisplay) -> EGLBoolean;
    fn eglGetError() -> EGLint;
}

#[link(name = "GLESv3")]
unsafe extern "C" {
    fn glViewport(x: i32, y: i32, width: i32, height: i32);
    fn glEnable(cap: u32);
    fn glDisable(cap: u32);
    fn glScissor(x: i32, y: i32, width: i32, height: i32);
    fn glClearColor(red: f32, green: f32, blue: f32, alpha: f32);
    fn glClear(mask: u32);
}

#[derive(Clone, Debug)]
pub struct RenderSnapshot {
    pub is_sub_window: bool,
    pub frame_index: u64,
    pub probes_passed: Option<bool>,
    pub stage_progress: u32,
    pub stage_total: u32,
    pub safe_area: PhysicalInsets<u32>,
    pub pointer_pos: Option<(f64, f64)>,
    pub pointer_pressed: bool,
    pub trail: Vec<(f64, f64)>,
    pub key_flash_frames: u32,
}

struct WindowSurface {
    surface: EGLSurface,
    native_window: *mut c_void,
}

pub struct EglRenderer {
    display: EGLDisplay,
    config: EGLConfig,
    context: EGLContext,
    surfaces: HashMap<WindowId, WindowSurface>,
}

impl EglRenderer {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let display = eglGetDisplay(ptr::null_mut());
            if display.is_null() {
                return Err(format!("eglGetDisplay failed: 0x{:x}", eglGetError()));
            }
            let mut major = 0;
            let mut minor = 0;
            if eglInitialize(display, &mut major, &mut minor) != EGL_TRUE {
                let err = eglGetError();
                return Err(format!("eglInitialize failed: 0x{err:x}"));
            }
            if eglBindAPI(EGL_OPENGL_ES_API) != EGL_TRUE {
                let err = eglGetError();
                let _ = eglTerminate(display);
                return Err(format!("eglBindAPI failed: 0x{err:x}"));
            }

            let config_attribs = [
                EGL_SURFACE_TYPE,
                EGL_WINDOW_BIT,
                EGL_RENDERABLE_TYPE,
                EGL_OPENGL_ES3_BIT,
                EGL_RED_SIZE,
                8,
                EGL_GREEN_SIZE,
                8,
                EGL_BLUE_SIZE,
                8,
                EGL_ALPHA_SIZE,
                8,
                EGL_NONE,
            ];
            let mut config: EGLConfig = ptr::null_mut();
            let mut num_config = 0;
            if eglChooseConfig(
                display,
                config_attribs.as_ptr(),
                &mut config,
                1,
                &mut num_config,
            ) != EGL_TRUE
                || num_config == 0
                || config.is_null()
            {
                let err = eglGetError();
                let _ = eglTerminate(display);
                return Err(format!("eglChooseConfig failed: 0x{err:x}"));
            }

            let context_attribs = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
            let context =
                eglCreateContext(display, config, ptr::null_mut(), context_attribs.as_ptr());
            if context.is_null() {
                let err = eglGetError();
                let _ = eglTerminate(display);
                return Err(format!("eglCreateContext failed: 0x{err:x}"));
            }

            log::info!("WINIT_OHOS_EGL initialized EGL {major}.{minor}");
            Ok(Self {
                display,
                config,
                context,
                surfaces: HashMap::new(),
            })
        }
    }

    pub fn ensure_surface(
        &mut self,
        window_id: WindowId,
        window: &dyn Window,
    ) -> Result<bool, String> {
        let native_window = match window.window_handle() {
            Ok(handle) => match handle.as_raw() {
                RawWindowHandle::OhosNdk(ohos) => ohos.native_window.as_ptr(),
                other => return Err(format!("unexpected RawWindowHandle: {other:?}")),
            },
            Err(HandleError::Unavailable) => return Ok(false),
            Err(err) => return Err(format!("window_handle failed: {err}")),
        };

        if let Some(existing) = self.surfaces.get(&window_id) {
            if existing.native_window == native_window {
                return Ok(true);
            }
        }
        self.destroy_surface(window_id);

        unsafe {
            let surface =
                eglCreateWindowSurface(self.display, self.config, native_window, ptr::null());
            if surface.is_null() {
                return Err(format!(
                    "eglCreateWindowSurface failed: 0x{:x}",
                    eglGetError()
                ));
            }
            self.surfaces.insert(
                window_id,
                WindowSurface {
                    surface,
                    native_window,
                },
            );
        }
        Ok(true)
    }

    pub fn has_surface(&self, window_id: WindowId) -> bool {
        self.surfaces.contains_key(&window_id)
    }

    pub fn destroy_surface(&mut self, window_id: WindowId) {
        if let Some(entry) = self.surfaces.remove(&window_id) {
            unsafe {
                let _ = eglMakeCurrent(
                    self.display,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                );
                let _ = eglDestroySurface(self.display, entry.surface);
            }
        }
    }

    pub fn destroy_all_surfaces(&mut self) {
        if self.surfaces.is_empty() {
            return;
        }
        unsafe {
            let _ = eglMakeCurrent(
                self.display,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            for (_, entry) in self.surfaces.drain() {
                let _ = eglDestroySurface(self.display, entry.surface);
            }
        }
    }

    pub fn render_frame(
        &mut self,
        window_id: WindowId,
        size: PhysicalSize<u32>,
        state: &RenderSnapshot,
    ) -> Result<(), String> {
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        let Some(entry) = self.surfaces.get(&window_id) else {
            return Ok(());
        };

        let w = size.width as i32;
        let h = size.height as i32;

        unsafe {
            if eglMakeCurrent(self.display, entry.surface, entry.surface, self.context) != EGL_TRUE
            {
                return Err(format!("eglMakeCurrent failed: 0x{:x}", eglGetError()));
            }
            // Let FrameScheduler drive VSync cadence on OHOS without double-blocking the UI thread.
            let _ = eglSwapInterval(self.display, 0);

            glViewport(0, 0, w, h);
            glDisable(GL_SCISSOR_TEST);

            if state.is_sub_window {
                glClearColor(0.08, 0.19, 0.24, 1.0);
            } else if state.key_flash_frames > 0 {
                glClearColor(0.11, 0.14, 0.26, 1.0);
            } else {
                glClearColor(0.07, 0.10, 0.16, 1.0);
            }
            glClear(GL_COLOR_BUFFER_BIT);

            glEnable(GL_SCISSOR_TEST);

            // 1. Safe-area inset border highlights so notch/nav-bar padding is visually verifiable.
            let safe = state.safe_area;
            let top = safe.top.min(size.height) as i32;
            let bottom = safe.bottom.min(size.height) as i32;
            let left = safe.left.min(size.width) as i32;
            let right = safe.right.min(size.width) as i32;
            if top > 0 {
                draw_rect(w, h, 0, 0, w, top, [0.18, 0.27, 0.42, 1.0]);
            }
            if bottom > 0 {
                draw_rect(w, h, 0, h - bottom, w, bottom, [0.18, 0.27, 0.42, 1.0]);
            }
            if left > 0 {
                draw_rect(w, h, 0, 0, left, h, [0.15, 0.24, 0.38, 1.0]);
            }
            if right > 0 {
                draw_rect(w, h, w - right, 0, right, h, [0.15, 0.24, 0.38, 1.0]);
            }

            let content_x = left + 28;
            let content_y = top + 28;
            let content_w = (w - left - right - 56).max(64);

            // 2. Top status banner (green on PASS, red on FAIL, amber while running probes).
            let banner_color = match state.probes_passed {
                Some(true) => [0.15, 0.72, 0.42, 1.0],
                Some(false) => [0.85, 0.25, 0.25, 1.0],
                None => [0.90, 0.62, 0.16, 1.0],
            };
            let banner_h = if state.is_sub_window { 28 } else { 44 };
            draw_rect(
                w,
                h,
                content_x,
                content_y,
                content_w,
                banner_h,
                banner_color,
            );

            // 3. Stage progress meter segments.
            let total = state.stage_total.max(1) as i32;
            let gap = 8;
            let seg_w = ((content_w - gap * (total - 1)) / total).max(8);
            let seg_y = content_y + banner_h + 18;
            for idx in 0..total {
                let completed = (idx as u32) < state.stage_progress;
                let color = if completed {
                    [0.32, 0.80, 0.95, 1.0]
                } else {
                    [0.20, 0.25, 0.35, 1.0]
                };
                draw_rect(
                    w,
                    h,
                    content_x + idx * (seg_w + gap),
                    seg_y,
                    seg_w,
                    20,
                    color,
                );
            }

            // 4. Smoothly sweeping VSync animation bar.
            let track_y = seg_y + 38;
            draw_rect(
                w,
                h,
                content_x,
                track_y,
                content_w,
                26,
                [0.13, 0.17, 0.26, 1.0],
            );
            let block_w = (content_w / 5).max(32);
            let travel = (content_w - block_w).max(1);
            let offset = ((state.frame_index * 11) % (travel as u64 * 2)) as i32;
            let ping_pong = if offset > travel {
                travel * 2 - offset
            } else {
                offset
            };
            let sweep_color = if state.is_sub_window {
                [0.45, 0.92, 0.78, 1.0]
            } else {
                [0.38, 0.68, 1.00, 1.0]
            };
            draw_rect(
                w,
                h,
                content_x + ping_pong,
                track_y + 3,
                block_w,
                20,
                sweep_color,
            );

            // 5. Recent pointer trail + active crosshair at touch/mouse position.
            for &(tx, ty) in &state.trail {
                let x = tx.round() as i32 - 8;
                let y = ty.round() as i32 - 8;
                draw_rect(w, h, x, y, 16, 16, [0.35, 0.78, 0.92, 1.0]);
            }
            if let Some((px, py)) = state.pointer_pos {
                let cx = px.round() as i32;
                let cy = py.round() as i32;
                let cross_color = if state.pointer_pressed {
                    [1.00, 0.38, 0.42, 1.0]
                } else {
                    [0.98, 0.84, 0.28, 1.0]
                };
                draw_rect(w, h, cx - 44, cy - 4, 88, 8, cross_color);
                draw_rect(w, h, cx - 4, cy - 44, 8, 88, cross_color);
                draw_rect(w, h, cx - 14, cy - 14, 28, 28, cross_color);
            }

            glDisable(GL_SCISSOR_TEST);

            if eglSwapBuffers(self.display, entry.surface) != EGL_TRUE {
                return Err(format!("eglSwapBuffers failed: 0x{:x}", eglGetError()));
            }
            let err = eglGetError();
            if err != EGL_SUCCESS {
                return Err(format!("EGL error after swap: 0x{err:x}"));
            }
        }

        Ok(())
    }
}

impl Drop for EglRenderer {
    fn drop(&mut self) {
        self.destroy_all_surfaces();
        unsafe {
            let _ = eglMakeCurrent(
                self.display,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            if !self.context.is_null() {
                let _ = eglDestroyContext(self.display, self.context);
            }
            if !self.display.is_null() {
                let _ = eglTerminate(self.display);
            }
        }
    }
}

unsafe fn draw_rect(vp_w: i32, vp_h: i32, x: i32, y: i32, w: i32, h: i32, color: [f32; 4]) {
    let x0 = x.clamp(0, vp_w);
    let y0 = y.clamp(0, vp_h);
    let x1 = (x + w).clamp(0, vp_w);
    let y1 = (y + h).clamp(0, vp_h);
    let cw = x1 - x0;
    let ch = y1 - y0;
    if cw <= 0 || ch <= 0 {
        return;
    }
    let gl_y = vp_h - y1;
    glScissor(x0, gl_y, cw, ch);
    glClearColor(color[0], color[1], color[2], color[3]);
    glClear(GL_COLOR_BUFFER_BIT);
}
