//! Winit uses coordinates relative to the parent content area for child roles.
//! The OHOS window manager always moves windows in display coordinates.
use dpi::{PhysicalPosition, PhysicalSize};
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
