use std::time::{Duration, Instant};
use winit_core::cursor::{CursorAnimation, CursorIcon, CustomCursor, CustomCursorProvider};

// Values from @ohos.multimodalInput.pointer.PointerStyle.
pub(crate) fn style(icon: CursorIcon) -> i32 {
    match icon {
        CursorIcon::Default => 0,
        CursorIcon::EResize => 1,
        CursorIcon::WResize => 2,
        CursorIcon::SResize => 3,
        CursorIcon::NResize => 4,
        CursorIcon::EwResize => 5,
        CursorIcon::NsResize => 6,
        CursorIcon::NeResize => 7,
        CursorIcon::NwResize => 8,
        CursorIcon::SeResize => 9,
        CursorIcon::SwResize => 10,
        CursorIcon::NeswResize => 11,
        CursorIcon::NwseResize => 12,
        CursorIcon::Crosshair => 13,
        CursorIcon::Copy => 14,
        CursorIcon::NotAllowed | CursorIcon::NoDrop => 15,
        // 16 COLOR_SUCKER, 17 HAND_GRABBING, 18 HAND_OPEN, 19 HAND_POINTING,
        // 20 HELP, 21 MOVE, 22 RESIZE_LEFT_RIGHT, 23 RESIZE_UP_DOWN,
        // 24 SCREENSHOT_CHOOSE, 25 SCREENSHOT_CURSOR, 26 TEXT_CURSOR,
        // 27 ZOOM_IN, 28 ZOOM_OUT, 39 HORIZONTAL_TEXT_CURSOR, 42 LOADING,
        // 43 RUNNING.
        CursorIcon::Grabbing => 17,
        CursorIcon::Grab => 18,
        CursorIcon::Pointer => 19,
        CursorIcon::Help => 20,
        CursorIcon::Move | CursorIcon::AllScroll => 21,
        CursorIcon::ColResize => 22,
        CursorIcon::RowResize => 23,
        CursorIcon::Text => 26,
        CursorIcon::ZoomIn => 27,
        CursorIcon::ZoomOut => 28,
        CursorIcon::VerticalText => 39,
        CursorIcon::Wait => 42,
        CursorIcon::Progress => 43,
        _ => 0,
    }
}

#[derive(Debug)]
pub(crate) struct ImageCursor(pub winit_core::cursor::CursorImage);
impl winit_core::cursor::CustomCursorProvider for ImageCursor {
    fn is_animated(&self) -> bool {
        false
    }
}

#[derive(Debug)]
pub(crate) struct AnimatedCursor(pub CursorAnimation);

impl CustomCursorProvider for AnimatedCursor {
    fn is_animated(&self) -> bool {
        true
    }
}

impl AnimatedCursor {
    pub fn frame(&self, start: Instant, now: Instant) -> (CustomCursor, Option<Instant>) {
        let frames = self.0.cursors();
        let period = self.0.duration().as_nanos();
        let phase = now.saturating_duration_since(start).as_nanos() % period;
        let count = frames.len() as u128;
        let index = phase * count / period;
        let next = ((index + 1) * period).div_ceil(count);
        // Sample the original timeline even when a slow bridge skips frames.
        let delay = Duration::from_nanos((next - phase).min(u64::MAX as u128) as u64)
            .max(Duration::from_millis(8));
        let deadline = if count == 1 {
            None
        } else {
            now.checked_add(delay)
        };
        (frames[index as usize].clone(), deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_ohos_pointer_styles() {
        assert_eq!(style(CursorIcon::Text), 26);
        assert_eq!(style(CursorIcon::VerticalText), 39);
        assert_eq!(style(CursorIcon::Grabbing), 17);
        assert_eq!(style(CursorIcon::Grab), 18);
        assert_eq!(style(CursorIcon::Pointer), 19);
        assert_eq!(style(CursorIcon::Help), 20);
        assert_eq!(style(CursorIcon::Move), 21);
        assert_eq!(style(CursorIcon::AllScroll), 21);
        assert_eq!(style(CursorIcon::ColResize), 22);
        assert_eq!(style(CursorIcon::RowResize), 23);
        assert_eq!(style(CursorIcon::ZoomIn), 27);
        assert_eq!(style(CursorIcon::ZoomOut), 28);
        assert_eq!(style(CursorIcon::Wait), 42);
        assert_eq!(style(CursorIcon::Progress), 43);
        assert_eq!(style(CursorIcon::NeResize), 7);
        assert_eq!(style(CursorIcon::NwResize), 8);
        assert_eq!(style(CursorIcon::SeResize), 9);
        assert_eq!(style(CursorIcon::SwResize), 10);
        assert_eq!(style(CursorIcon::Cell), 0);
        assert_eq!(style(CursorIcon::ContextMenu), 0);
        assert_eq!(style(CursorIcon::Alias), 0);
    }
}
