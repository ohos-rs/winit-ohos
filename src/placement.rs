//! Winit uses coordinates relative to the parent content area for child roles.
//! The OHOS window manager always moves windows in display coordinates.
use dpi::{PhysicalPosition, PhysicalSize, Position, Size};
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

/// Converts an optional Winit surface size into positive physical `(width, height)` bounds
/// suitable for `openharmony_ability::window::WindowCreateParams::size`.
///
/// Returns `None` when unspecified or when either physical dimension is zero so OpenHarmony
/// selects the default outer window size instead of rejecting non-positive dimensions.
pub(crate) fn initial_window_size(surface_size: Option<Size>, scale: f64) -> Option<(i32, i32)> {
    let size = surface_size?.to_physical::<u32>(scale);
    if size.width == 0 || size.height == 0 {
        return None;
    }
    Some((
        i32::try_from(size.width).unwrap_or(i32::MAX),
        i32::try_from(size.height).unwrap_or(i32::MAX),
    ))
}

/// Converts an optional Winit position into display coordinates for
/// `openharmony_ability::window::WindowCreateParams::position`.
///
/// Unparented windows without an explicit position return `None` to allow system placement
/// (including display targeting via `display_id`). Parented child windows default to their
/// parent's content origin (`offset = (0, 0)`), matching popup parent-following semantics.
pub(crate) fn initial_window_position(
    position: Option<Position>,
    origin: PhysicalPosition<i32>,
    has_parent: bool,
    scale: f64,
) -> Option<PhysicalPosition<i32>> {
    let offset = match position {
        Some(pos) => pos.to_physical(scale),
        None if has_parent => PhysicalPosition::default(),
        None => return None,
    };
    Some(absolute(origin, offset))
}

/// Initial visibility and materialization decisions for `Window::new` / `Window::configure`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InitialVisibility {
    /// Initial `WindowState::shown` flag controlling `presentable()` and `is_visible()`.
    pub shown: bool,
    /// Value passed to `WindowCreateParams::show` for non-root windows.
    pub create_show: bool,
    /// Whether a non-root window defers host materialization until `set_visible(true)`.
    pub defer_materialization: bool,
    /// Whether `configure` must call `show_window` once privacy mode finishes applying.
    pub show_after_privacy: bool,
}

/// Resolves initial visibility semantics for OpenHarmony windows.
///
/// OpenHarmony's `UIAbility` already creates and displays the root window (`GLOBAL_WINDOW`)
/// before `can_create_surfaces` runs. Treating `attrs.visible = false` on the root window by
/// minimizing it during `Window::new` yanks a freshly launched Ability off-screen and marks
/// it non-presentable, suppressing `RedrawRequested` and deadlocking frameworks (such as
/// `eframe`/`wgpu`) that create initial windows hidden until first paint. The root therefore
/// always starts shown and presentable while explicit runtime `Window::set_visible(false)`
/// remains available to minimize it later. Non-root windows are created by the app and honor
/// `attrs.visible = false` via deferred host materialization.
pub(crate) fn initial_visibility(
    is_root: bool,
    requested_visible: bool,
    content_protected: bool,
    independent: bool,
) -> InitialVisibility {
    if is_root {
        InitialVisibility {
            shown: true,
            create_show: true,
            defer_materialization: false,
            show_after_privacy: false,
        }
    } else {
        let create_show = requested_visible && (!content_protected || independent);
        InitialVisibility {
            shown: requested_visible,
            create_show,
            defer_materialization: !requested_visible,
            show_after_privacy: requested_visible && !create_show,
        }
    }
}
