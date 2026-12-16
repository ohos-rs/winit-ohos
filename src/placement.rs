//! Winit uses coordinates relative to the parent content area for child roles.
//! The OHOS window manager always moves windows in display coordinates.
use dpi::{PhysicalPosition, PhysicalSize, Position};
use winit_core::window::WindowPositioner;

pub(crate) fn absolute(
    origin: PhysicalPosition<i32>,
    offset: PhysicalPosition<i32>,
) -> PhysicalPosition<i32> {
    PhysicalPosition::new(
        origin.x.saturating_add(offset.x),
        origin.y.saturating_add(offset.y),
    )
}

pub(crate) fn relative(
    origin: PhysicalPosition<i32>,
    position: PhysicalPosition<i32>,
) -> PhysicalPosition<i32> {
    PhysicalPosition::new(
        position.x.saturating_sub(origin.x),
        position.y.saturating_sub(origin.y),
    )
}

pub(crate) fn place(
    positioner: &WindowPositioner,
    scale: f64,
    size: PhysicalSize<u32>,
    origin: PhysicalPosition<i32>,
    display: Option<PhysicalSize<u32>>,
) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let mut rules = *positioner;
    if display.is_none() {
        rules.constraint_adjustment = Default::default();
    }
    let clip = relative(origin, PhysicalPosition::default());
    let (position, size) = winit_common::positioner::place_window(
        &rules,
        scale,
        size.to_logical(scale),
        (
            clip.to_logical(scale),
            display.unwrap_or_default().to_logical(scale),
        ),
    );
    (position.to_physical(scale), size.to_physical(scale))
}

pub(crate) fn window_menu_anchor(
    position: Position,
    content_origin: PhysicalPosition<i32>,
    scale_factor: f64,
) -> (Option<f64>, Option<f64>) {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let surface_px = position.to_physical::<f64>(scale);
    let raw_x = (surface_px.x + f64::from(content_origin.x)) / scale;
    let raw_y = (surface_px.y + f64::from(content_origin.y)) / scale;
    if raw_x.is_finite() && raw_y.is_finite() {
        (Some(raw_x.max(0.0)), Some(raw_y.max(0.0)))
    } else {
        (None, None)
    }
}

pub(crate) fn merge_refresh_rates(
    supported: impl IntoIterator<Item = u32>,
    current: u32,
) -> Vec<u32> {
    let mut rates: Vec<u32> = supported
        .into_iter()
        .chain(std::iter::once(current))
        .filter(|&rate| rate > 0)
        .collect();
    rates.sort_unstable();
    rates.dedup();
    rates
}
