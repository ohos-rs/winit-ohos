//! Host-side regression tests using the pinned Winit traits.
#![cfg(not(target_env = "ohos"))]

#[path = "../src/cursor.rs"]
mod cursor;
#[path = "../src/transfer.rs"]
mod transfer;

use std::sync::Arc;
use std::time::{Duration, Instant};
use winit_core::cursor::{CursorAnimation, CustomCursor, CustomCursorSource};
use winit_core::data_transfer::{DataTransfer, SendData, TypeHint, TypedData};

fn frame(value: u8) -> CustomCursor {
    let CustomCursorSource::Image(image) =
        CustomCursorSource::from_rgba(vec![value; 4], 1, 1, 0, 0).unwrap()
    else {
        unreachable!()
    };
    CustomCursor(Arc::new(cursor::ImageCursor(image)))
}

#[test]
fn cursor_skips_late_frames_without_drifting() {
    let frames = vec![frame(1), frame(2), frame(3)];
    let start = Instant::now();
    let make_time = |ms| start + Duration::from_millis(ms);
    let animation = cursor::AnimatedCursor(
        CursorAnimation::new(Duration::from_millis(300), frames.clone()).unwrap(),
    );
    for (at, index, next) in [(0, 0, 100), (100, 1, 200), (830, 2, 900), (900, 0, 1000)] {
        let (image, deadline) = animation.frame(start, make_time(at));
        assert_eq!(image, frames[index]);
        assert_eq!(deadline, Some(make_time(next)));
    }
    assert_eq!(
        frames[0]
            .cast_ref::<cursor::ImageCursor>()
            .unwrap()
            .0
            .width(),
        1
    );
}

#[test]
fn single_frame_does_not_arm_a_timer() {
    let animation = cursor::AnimatedCursor(
        CursorAnimation::new(Duration::from_millis(100), vec![frame(0)]).unwrap(),
    );
    let now = Instant::now();
    assert!(animation.frame(now, now).1.is_none());
}

#[test]
fn uri_lists_round_trip_as_utf8_and_keep_order() {
    let text = "# files\r\nfile:///a%20b\r\n\r\nfile:///文档";
    let files =
        transfer::Files(transfer::file_uris(SendData::Bytes(text.as_bytes().to_vec())).unwrap());
    assert!(files.has_type(&TypeHint::UriList));
    assert_eq!(
        files.try_as_uris().unwrap(),
        ["file:///a%20b", "file:///文档"]
    );
    assert_eq!(
        files.try_as_bytes().unwrap(),
        "file:///a%20b\r\nfile:///文档".as_bytes()
    );
    assert_ne!(transfer::next_id(), transfer::next_id());
}

#[test]
fn invalid_file_lists_are_rejected_before_writing() {
    for data in [
        SendData::Uris(vec![]),
        SendData::Bytes(vec![0xff]),
        SendData::String("# comment".into()),
        SendData::String("https://example.com".into()),
        SendData::Uris(vec!["file:///a\0b".into()]),
        SendData::Uris(vec!["file:///a\r\nfile:///b".into()]),
    ] {
        assert!(transfer::file_uris(data).is_err());
    }
}

#[test]
fn native_uri_alias_does_not_duplicate_the_offer() {
    for formats in [
        vec!["text/uri".to_owned()],
        vec!["text/uri-list".to_owned()],
        vec!["text/uri".to_owned(), "text/uri-list".to_owned()],
    ] {
        assert_eq!(
            transfer::clipboard_formats(&formats),
            [(TypeHint::UriList, "text/uri-list")]
        );
    }
}

#[test]
fn encoded_formats_report_their_actual_type() {
    for name in [
        "text/plain",
        "text/html",
        "text/rtf",
        "image/gif",
        "image/png",
        "audio/wav",
    ] {
        let formats = transfer::clipboard_formats(&[name.to_owned()]);
        let [(ty, mime)] = formats.as_slice() else {
            panic!("unexpected formats {formats:?}")
        };
        assert_eq!(*mime, name);
        assert_eq!(transfer::clipboard_mime(*ty), Some(name));
    }
    assert!(transfer::clipboard_formats(&["application/unknown".into()]).is_empty());
}

#[path = "../src/placement.rs"]
mod placement;

mod child_windows {
    use super::placement::*;
    use dpi::{LogicalPosition, LogicalSize, PhysicalPosition as Pos, PhysicalSize as Size};
    use winit_core::window::{
        WindowAnchor, WindowConstraintAdjustment as Adjust, WindowGravity, WindowPositioner,
    };

    fn anchor(adjust: Adjust) -> WindowPositioner {
        WindowPositioner::new(
            WindowAnchor::BottomRight,
            (
                LogicalPosition::new(80., 65.).into(),
                LogicalSize::new(40., 17.5).into(),
            ),
            Pos::new(6, 5).into(),
            WindowGravity::BottomRight,
            adjust,
        )
    }

    #[test]
    fn anchor_is_relative_to_parent_content_in_physical_pixels() {
        let origin = absolute(Pos::new(624, 362), Pos::new(0, 70));
        let size = Size::new(520, 360);
        let (offset, extent) = place(&anchor(Adjust::empty()), 2., size, origin, None);
        assert_eq!(extent, size);
        assert_eq!(offset, Pos::new(246, 170));
        let screen = absolute(origin, offset);
        assert_eq!(screen, Pos::new(870, 602));
        assert_eq!(relative(origin, screen), offset);
        assert_eq!(absolute(Pos::new(540, 370), offset), Pos::new(786, 540));
    }

    #[test]
    fn anchor_constraints_use_display_edges_even_for_an_offset_parent() {
        let origin = Pos::new(500, 300);
        let size = Size::new(520, 360);
        let rules = anchor(Adjust::SLIDE_X | Adjust::RESIZE_Y);
        let (offset, extent) = place(&rules, 2., size, origin, Some(Size::new(1000, 700)));
        assert_eq!(absolute(origin, offset), Pos::new(480, 470));
        assert_eq!(extent, Size::new(520, 230));
        assert_eq!(
            place(&rules, 2., size, origin, None),
            (Pos::new(246, 170), size)
        );
    }

    #[test]
    fn parent_offsets_allow_negative_coordinates_and_saturate_at_limits() {
        let origin = Pos::new(100, -100);
        assert_eq!(relative(origin, Pos::new(25, -150)), Pos::new(-75, -50));
        assert_eq!(
            absolute(origin, Pos::new(i32::MAX, i32::MIN)),
            Pos::new(i32::MAX, i32::MIN)
        );
    }
}
