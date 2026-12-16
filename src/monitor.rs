//! Cache owned display snapshots for monitor queries and frame pacing.
use dpi::{PhysicalPosition, PhysicalSize};
use std::{
    borrow::Cow,
    num::NonZeroU32,
    sync::{Arc, Mutex},
    time::Instant,
};
use winit_core::monitor::{MonitorHandle, MonitorHandleProvider, VideoMode};

#[derive(Debug)]
struct Monitor {
    id: u32,
    name: String,
    position: Option<PhysicalPosition<i32>>,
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
        self.position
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
        let rates = crate::placement::merge_refresh_rates(
            openharmony_ability::display_supported_refresh_rates(self.id),
            self.rate,
        );
        if rates.is_empty() {
            return Box::new(self.current_video_mode().into_iter());
        }
        let size = self.size;
        Box::new(rates.into_iter().map(move |rate| {
            VideoMode::new(size, None, NonZeroU32::new(rate.saturating_mul(1000)))
        }))
    }
}

struct Displays {
    captured: Instant,
    primary: u64,
    monitors: Vec<Arc<Monitor>>,
}

static CACHE: Mutex<Option<Displays>> = Mutex::new(None);

pub(crate) fn invalidate() {
    *CACHE.lock().unwrap() = None;
}

fn cached<T>(read: impl FnOnce(&Displays) -> T) -> T {
    let mut cache = CACHE.lock().unwrap();
    if cache
        .as_ref()
        .is_some_and(|c| c.captured.elapsed().as_secs() >= 5)
    {
        *cache = None;
    }
    read(cache.get_or_insert_with(|| {
        use ohos_display_binding as display;
        let primary = display::primary_display()
            .map(|d| u64::from(d.id))
            .or_else(|_| display::default_display_id())
            .unwrap_or_default();
        let monitors = display::all_displays()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.is_alive)
            .map(|d| {
                Arc::new(Monitor {
                    id: d.id,
                    name: d.name,
                    position: display::display_position(d.id.into())
                        .ok()
                        .map(|(x, y)| PhysicalPosition::new(x, y)),
                    size: PhysicalSize::new(d.width.max(0) as u32, d.height.max(0) as u32),
                    scale: if d.density_pixels.is_finite() && d.density_pixels > 0.0 {
                        d.density_pixels.into()
                    } else {
                        1.0
                    },
                    rate: d.refresh_rate,
                })
            })
            .collect();
        Displays {
            captured: Instant::now(),
            primary,
            monitors,
        }
    }))
}

impl Displays {
    fn find(&self, id: Option<u64>) -> Option<&Arc<Monitor>> {
        let by_id = |id| self.monitors.iter().find(|m| m.native_id() == id);
        id.and_then(by_id)
            .or_else(|| by_id(self.primary))
            .or_else(|| self.monitors.first())
    }
}

pub(crate) fn all() -> Vec<MonitorHandle> {
    cached(|displays| {
        displays
            .monitors
            .iter()
            .map(|m| MonitorHandle(m.clone()))
            .collect()
    })
}

pub(crate) fn current(display: Option<u64>) -> Option<MonitorHandle> {
    cached(|displays| displays.find(display).map(|m| MonitorHandle(m.clone())))
}

pub(crate) fn refresh_rate_hz(display: Option<u64>) -> u32 {
    cached(|displays| {
        displays
            .find(display)
            .map_or(60, |m| if m.rate == 0 { 60 } else { m.rate })
    })
}

pub(crate) fn has_multiple() -> bool {
    cached(|displays| displays.monitors.len() > 1)
}
