//! Convert window-relative avoid areas to surface-relative edge insets.
use dpi::PhysicalInsets;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RawAvoidArea {
    pub(crate) visible: bool,
    pub(crate) is_cutout: bool,
    pub(crate) is_keyboard: bool,
    pub(crate) top: (i32, i32, i32, i32),
    pub(crate) left: (i32, i32, i32, i32),
    pub(crate) bottom: (i32, i32, i32, i32),
    pub(crate) right: (i32, i32, i32, i32),
}

fn spans_overlap(start: i32, len: i32, other_start: i32, other_len: i32) -> bool {
    if len <= 0 || other_len <= 0 {
        return false;
    }
    let start = i64::from(start);
    let end = start + i64::from(len);
    let other_start = i64::from(other_start);
    let other_end = other_start + i64::from(other_len);
    other_end > start && other_start < end
}

fn near_inset(surface_start: i32, surface_len: i32, avoid_start: i32, avoid_len: i32) -> u32 {
    if surface_len <= 0 || avoid_len <= 0 {
        return 0;
    }
    let start = i64::from(surface_start);
    let len = i64::from(surface_len);
    let end = start + len;
    let avoid_start = i64::from(avoid_start);
    let avoid_end = avoid_start + i64::from(avoid_len);
    if avoid_end > start && avoid_start < end {
        (avoid_end - start).clamp(0, len) as u32
    } else {
        0
    }
}

fn far_inset(surface_start: i32, surface_len: i32, avoid_start: i32, avoid_len: i32) -> u32 {
    if surface_len <= 0 || avoid_len <= 0 {
        return 0;
    }
    let start = i64::from(surface_start);
    let len = i64::from(surface_len);
    let end = start + len;
    let avoid_start = i64::from(avoid_start);
    let avoid_end = avoid_start + i64::from(avoid_len);
    if avoid_end > start && avoid_start < end {
        (end - avoid_start).clamp(0, len) as u32
    } else {
        0
    }
}

pub(crate) fn compute_safe_area(
    content: (i32, i32, i32, i32),
    areas: impl IntoIterator<Item = RawAvoidArea>,
) -> PhysicalInsets<u32> {
    let (content_left, content_top, content_width, content_height) = content;
    if content_width <= 0 || content_height <= 0 {
        return PhysicalInsets::default();
    }

    let mut top = 0_u32;
    let mut left = 0_u32;
    let mut bottom = 0_u32;
    let mut right = 0_u32;

    for area in areas {
        if area.is_keyboard || (!area.visible && !area.is_cutout) {
            continue;
        }
        if spans_overlap(content_left, content_width, area.top.0, area.top.2) {
            top = top.max(near_inset(
                content_top,
                content_height,
                area.top.1,
                area.top.3,
            ));
        }
        if spans_overlap(content_top, content_height, area.left.1, area.left.3) {
            left = left.max(near_inset(
                content_left,
                content_width,
                area.left.0,
                area.left.2,
            ));
        }
        if spans_overlap(content_left, content_width, area.bottom.0, area.bottom.2) {
            bottom = bottom.max(far_inset(
                content_top,
                content_height,
                area.bottom.1,
                area.bottom.3,
            ));
        }
        if spans_overlap(content_top, content_height, area.right.1, area.right.3) {
            right = right.max(far_inset(
                content_left,
                content_width,
                area.right.0,
                area.right.2,
            ));
        }
    }

    let bottom = bottom.min((content_height as u32).saturating_sub(top));
    let right = right.min((content_width as u32).saturating_sub(left));
    PhysicalInsets::new(top, left, bottom, right)
}
