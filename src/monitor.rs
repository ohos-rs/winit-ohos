//! Snapshot the native display list; no FFI-owned memory escapes the query.
use dpi::{PhysicalPosition, PhysicalSize};
use std::{
    borrow::Cow,
    num::NonZeroU32,
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};
use winit_core::monitor::{MonitorHandle, MonitorHandleProvider, VideoMode};

#[derive(Debug)]
struct Monitor {
    id: u32,
    name: String,
    size: PhysicalSize<u32>,
    scale: f64,
    rate: u32,
}

impl MonitorHandleProvider for Monitor {
    fn id(&self) -> u128 {
        self.id.into()
    }
    fn native_id(&self) -> u64 {
        self.id.into()
    }
    fn name(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(&self.name))
    }
    fn position(&self) -> Option<PhysicalPosition<i32>> {
        None
    }
    fn scale_factor(&self) -> f64 {
        self.scale
    }
    fn current_video_mode(&self) -> Option<VideoMode> {
        Some(VideoMode::new(
            self.size,
            None,
            NonZeroU32::new(self.rate.saturating_mul(1000)),
        ))
    }
    fn video_modes(&self) -> Box<dyn Iterator<Item = VideoMode>> {
        Box::new(self.current_video_mode().into_iter())
    }
}

type CachedMonitors = Option<(Instant, u64, Vec<Arc<Monitor>>)>;
static CACHE: OnceLock<Mutex<CachedMonitors>> = OnceLock::new();

pub(crate) fn invalidate() {
    if let Some(cache) = CACHE.get() {
        *cache.lock().unwrap() = None;
    }
}

pub(crate) fn all() -> Vec<MonitorHandle> {
    cached().1.into_iter().map(|m| MonitorHandle(m)).collect()
}

fn cached() -> (u64, Vec<Arc<Monitor>>) {
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    if let Some((time, default_id, monitors)) = &*cache {
        if time.elapsed().as_millis() < 5000 {
            return (*default_id, monitors.clone());
        }
    }
    let mut default_id = 0;
    unsafe {
        ohos_display_sys::OH_NativeDisplayManager_GetDefaultDisplayId(&mut default_id);
    }
    let monitors = query();
    *cache = Some((Instant::now(), default_id, monitors.clone()));
    (default_id, monitors)
}

fn query() -> Vec<Arc<Monitor>> {
    use ohos_display_sys::*;
    let mut ptr = std::ptr::null_mut();
    // NativeDisplayManager owns both the array and its nested fields. Copy the
    // small immutable snapshot before calling its matching destructor.
    unsafe {
        if OH_NativeDisplayManager_CreateAllDisplays(&mut ptr) != 0 || ptr.is_null() {
            return Vec::new();
        }
        let info = &*ptr;
        let displays = if info.displaysLength <= 128 && !info.displaysInfo.is_null() {
            std::slice::from_raw_parts(info.displaysInfo, info.displaysLength as usize)
        } else {
            &[]
        };
        let result = displays
            .iter()
            .filter(|d| d.isAlive)
            .map(|d| {
                let name: Vec<_> = d
                    .name
                    .iter()
                    .take_while(|c| **c != 0)
                    .map(|c| c.to_ne_bytes()[0])
                    .collect();
                Arc::new(Monitor {
                    id: d.id,
                    name: String::from_utf8_lossy(&name).into_owned(),
                    size: PhysicalSize::new(d.width.max(0) as u32, d.height.max(0) as u32),
                    scale: if d.densityPixels > 0.0 {
                        d.densityPixels as f64
                    } else {
                        1.0
                    },
                    rate: d.refreshRate,
                })
            })
            .collect();
        OH_NativeDisplayManager_DestroyAllDisplays(ptr);
        result
    }
}

pub(crate) fn primary() -> Option<MonitorHandle> {
    let (id, monitors) = cached();
    monitors
        .iter()
        .find(|m| u64::from(m.id) == id)
        .cloned()
        .or_else(|| monitors.into_iter().next())
        .map(|m| MonitorHandle(m))
}

/// Returns the cached refresh rate in Hz for `display_id` (falling back to the primary display,
/// or 60 Hz if unknown), without cloning monitor metadata.
pub(crate) fn refresh_rate_hz(display_id: Option<u64>) -> u32 {
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    if cache
        .as_ref()
        .is_none_or(|(time, _, _)| time.elapsed().as_millis() >= 5000)
    {
        let mut default_id = 0;
        unsafe {
            ohos_display_sys::OH_NativeDisplayManager_GetDefaultDisplayId(&mut default_id);
        }
        let monitors = query();
        *cache = Some((Instant::now(), default_id, monitors));
    }
    let Some((_, default_id, monitors)) = cache.as_ref() else {
        return 60;
    };
    let target = display_id.unwrap_or(*default_id);
    monitors
        .iter()
        .find(|m| u64::from(m.id) == target)
        .or_else(|| monitors.iter().find(|m| u64::from(m.id) == *default_id))
        .or_else(|| monitors.first())
        .map_or(60, |m| m.rate.max(60))
}
