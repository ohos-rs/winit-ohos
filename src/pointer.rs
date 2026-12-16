//! Pure device-event gating, raw pointer-motion extraction, and gesture conversions.
use winit_core::{
    event::{DeviceEvent, DeviceId, TouchPhase},
    event_loop::DeviceEvents,
};

pub(crate) fn allows_device_events(allowed: DeviceEvents, focused: bool) -> bool {
    match allowed {
        DeviceEvents::Never => false,
        DeviceEvents::WhenFocused => focused,
        _ => true,
    }
}

pub(crate) fn device_id(raw_device_id: Option<i32>) -> Option<DeviceId> {
    raw_device_id.map(|id| DeviceId::from_raw(i64::from(id)))
}

pub(crate) fn raw_mouse_motion(
    is_mouse_move: bool,
    raw_device_id: Option<i32>,
    raw_delta_x: Option<f32>,
    raw_delta_y: Option<f32>,
) -> Option<(Option<DeviceId>, DeviceEvent)> {
    if !is_mouse_move {
        return None;
    }
    let (dx, dy) = raw_delta_x.zip(raw_delta_y)?;
    let delta = (f64::from(dx), f64::from(dy));
    if delta == (0.0, 0.0) || !delta.0.is_finite() || !delta.1.is_finite() {
        return None;
    }
    Some((
        device_id(raw_device_id),
        DeviceEvent::PointerMotion { delta },
    ))
}

pub(crate) fn axis_pinch_delta(
    active_scale: &mut Option<f64>,
    scale: f64,
    phase: TouchPhase,
) -> f64 {
    match phase {
        TouchPhase::Started => {
            *active_scale = Some(scale);
            scale - 1.0
        }
        TouchPhase::Moved => {
            let prev = active_scale.replace(scale).unwrap_or(1.0);
            scale - prev
        }
        TouchPhase::Ended => {
            let prev = active_scale.take().unwrap_or(1.0);
            scale - prev
        }
        TouchPhase::Cancelled => {
            *active_scale = None;
            0.0
        }
    }
}

pub(crate) fn rotation_delta_degrees(ohos_clockwise_degrees: f32) -> f32 {
    if ohos_clockwise_degrees == 0.0 {
        0.0
    } else {
        -ohos_clockwise_degrees
    }
}
