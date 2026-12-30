//! Host-side regression tests using the pinned Winit traits.
#![cfg(not(target_env = "ohos"))]

#[path = "../src/cursor.rs"]
mod cursor;
#[path = "../src/features.rs"]
mod features;
#[path = "../src/placement.rs"]
mod placement;
#[path = "../src/pointer.rs"]
mod pointer;
#[path = "../src/safe_area.rs"]
mod safe_area;
#[path = "../src/transfer.rs"]
mod transfer;

use dpi::PhysicalInsets;
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit_core::cursor::{CursorAnimation, CustomCursor, CustomCursorSource};
use winit_core::data_transfer::{
    DataTransfer, DataTransferSendBuilder, SendData, TransferType, TypeHint, TypedData,
};
use winit_core::event::{DeviceEvent, DeviceId, TouchPhase};
use winit_core::event_loop::DeviceEvents;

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
            transfer::transfer_types(&formats),
            [transfer::DataTransferType::from_hint(TypeHint::UriList).unwrap()]
        );
    }
}

#[test]
fn encoded_formats_report_their_actual_type() {
    for (name, expected_hint) in [
        ("text/plain", TypeHint::Plaintext),
        ("text/html", TypeHint::Html),
        ("text/rtf", TypeHint::Rtf),
        (
            "image/gif",
            TypeHint::Image {
                extension_hint: Some("gif"),
            },
        ),
        (
            "image/png",
            TypeHint::Image {
                extension_hint: Some("png"),
            },
        ),
        (
            "audio/wav",
            TypeHint::Audio {
                extension_hint: Some("wav"),
            },
        ),
    ] {
        let types = transfer::transfer_types(&[name.to_owned()]);
        let [dt] = types.as_slice() else {
            panic!("unexpected types {types:?}")
        };
        assert_eq!(dt.as_str(), name);
        assert_eq!(dt.hint(), Some(expected_hint));
        assert_eq!(
            transfer::DataTransferType::from_hint(expected_hint),
            Some(dt.clone())
        );
    }
    let unknown = transfer::transfer_types(&["application/unknown".into()]);
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0].as_str(), "application/unknown");
    assert_eq!(unknown[0].hint(), None);
}

#[test]
fn data_transfer_type_normalizes_aliases_and_matches_wildcards() {
    let aliases = [
        ("text/uri", "text/uri-list", Some(TypeHint::UriList)),
        ("general.file-uri", "text/uri-list", Some(TypeHint::UriList)),
        (
            "general.plain-text",
            "text/plain",
            Some(TypeHint::Plaintext),
        ),
        ("general.html", "text/html", Some(TypeHint::Html)),
        (
            "general.png",
            "image/png",
            Some(TypeHint::Image {
                extension_hint: Some("png"),
            }),
        ),
        (
            "general.jpeg",
            "image/jpeg",
            Some(TypeHint::Image {
                extension_hint: Some("jpeg"),
            }),
        ),
        (
            "general.gif",
            "image/gif",
            Some(TypeHint::Image {
                extension_hint: Some("gif"),
            }),
        ),
        (
            "general.webp",
            "image/webp",
            Some(TypeHint::Image {
                extension_hint: Some("webp"),
            }),
        ),
        (
            "com.microsoft.bmp",
            "image/bmp",
            Some(TypeHint::Image {
                extension_hint: Some("bmp"),
            }),
        ),
        (
            "general.tiff",
            "image/tiff",
            Some(TypeHint::Image {
                extension_hint: Some("tiff"),
            }),
        ),
        (
            "general.svg",
            "image/svg+xml",
            Some(TypeHint::Image {
                extension_hint: Some("svg"),
            }),
        ),
    ];
    for (raw, canonical, hint) in aliases {
        let dt = transfer::DataTransferType::new(raw);
        assert_eq!(dt.as_str(), canonical);
        assert_eq!(dt.hint(), hint);
        assert!(dt.matches(&transfer::DataTransferType::new(canonical)));
        if let Some(hint) = hint {
            assert_eq!(
                transfer::DataTransferType::from_hint(hint),
                Some(dt.clone())
            );
            assert!(dt.matches(&hint));
        }
    }

    assert_eq!(
        transfer::DataTransferType::from_hint(TypeHint::Image {
            extension_hint: None,
        }),
        None
    );

    let png = transfer::DataTransferType::new("general.png");
    let any_image = TypeHint::Image {
        extension_hint: None,
    };
    let jpeg_hint = TypeHint::Image {
        extension_hint: Some("jpeg"),
    };
    assert!(png.matches(&any_image));
    assert!(TransferType::matches(&any_image, &png));
    assert!(!png.matches(&jpeg_hint));

    let wav = transfer::DataTransferType::new("audio/wav");
    assert!(wav.matches(&TypeHint::Audio {
        extension_hint: None,
    }));

    for (utd, ext) in [
        ("general.mp3", "mp3"),
        ("general.aac", "aac"),
        ("general.flac", "flac"),
        ("general.ogg", "ogg"),
        ("com.microsoft.waveform-audio", "wav"),
    ] {
        let dt = transfer::DataTransferType::new(utd);
        let concrete = TypeHint::Audio {
            extension_hint: Some(ext),
        };
        let any_audio = TypeHint::Audio {
            extension_hint: None,
        };
        assert_eq!(dt.as_str(), utd);
        assert_eq!(dt.hint(), Some(concrete));
        assert!(dt.matches(&any_audio));
        assert!(TransferType::matches(&any_audio, &dt));
        assert!(dt.matches(&concrete));
        assert!(TransferType::matches(&concrete, &dt));
        assert!(!dt.matches(&TypeHint::Audio {
            extension_hint: Some("other"),
        }));
    }

    let hyperlink = transfer::DataTransferType::new("general.hyperlink");
    assert_eq!(hyperlink.as_str(), "general.hyperlink");
    assert_eq!(hyperlink.hint(), Some(TypeHint::UriList));
    assert!(hyperlink.matches(&TypeHint::UriList));
    assert!(TransferType::matches(&TypeHint::UriList, &hyperlink));
    assert!(hyperlink.matches(&transfer::DataTransferType::new("general.hyperlink")));
    assert!(!hyperlink.matches(&transfer::DataTransferType::new("text/uri-list")));
    assert!(!transfer::DataTransferType::new("text/uri-list").matches(&hyperlink));
    assert!(!hyperlink.matches(&TypeHint::Plaintext));

    let custom = transfer::DataTransferType::new("application/x-custom");
    assert_eq!(custom.hint(), None);
    assert!(custom.matches(&transfer::DataTransferType::new("application/x-custom")));
    assert!(!custom.matches(&transfer::DataTransferType::new("application/x-other")));
    assert!(!custom.matches(&TypeHint::Plaintext));

    let deduped = transfer::transfer_types(&[
        "".into(),
        "bad\0mime".into(),
        "x".repeat(1025),
        "general.plain-text".into(),
        "text/plain".into(),
        "application/x-custom".into(),
        "text/uri".into(),
        "general.file-uri".into(),
    ]);
    assert_eq!(
        deduped,
        vec![
            transfer::DataTransferType::new("text/plain"),
            transfer::DataTransferType::new("application/x-custom"),
            transfer::DataTransferType::new("text/uri-list"),
        ]
    );
}

#[test]
fn sniff_image_mime_detects_supported_headers_and_rejects_invalid_bytes() {
    assert_eq!(
        transfer::sniff_image_mime(b"\x89PNG\r\n\x1a\nrest"),
        Some("image/png")
    );
    assert_eq!(
        transfer::sniff_image_mime(b"\xff\xd8\xff\xe0jpeg"),
        Some("image/jpeg")
    );
    assert_eq!(transfer::sniff_image_mime(b"GIF87a..."), Some("image/gif"));
    assert_eq!(transfer::sniff_image_mime(b"GIF89a..."), Some("image/gif"));
    assert_eq!(
        transfer::sniff_image_mime(b"RIFF\x10\0\0\0WEBPVP8 "),
        Some("image/webp")
    );
    assert_eq!(transfer::sniff_image_mime(b"BM\x00\x01"), Some("image/bmp"));
    assert_eq!(transfer::sniff_image_mime(b"II*\0rest"), Some("image/tiff"));
    assert_eq!(transfer::sniff_image_mime(b"MM\0*rest"), Some("image/tiff"));
    assert_eq!(
        transfer::sniff_image_mime(b"  \t\n<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"),
        Some("image/svg+xml")
    );
    assert_eq!(
        transfer::sniff_image_mime(b"\xef\xbb\xbf  <?xml version=\"1.0\"?>\n<svg/>"),
        Some("image/svg+xml")
    );

    assert_eq!(transfer::sniff_image_mime(b""), None);
    assert_eq!(transfer::sniff_image_mime(b"RIFF1234AVI "), None);
    assert_eq!(transfer::sniff_image_mime(b"plain text"), None);
    let mut far_svg = b"<?xml version=\"1.0\"?>".to_vec();
    far_svg.extend(std::iter::repeat_n(b' ', 600));
    far_svg.extend_from_slice(b"<svg/>");
    assert_eq!(transfer::sniff_image_mime(&far_svg), None);
}

#[test]
fn incoming_offer_resolves_all_supported_formats_and_custom_mimes() {
    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x01".to_vec();
    let wav_bytes = b"RIFF\x24\0\0\0WAVE".to_vec();
    let rtf_bytes = b"{\\rtf1 hello}".to_vec();
    let custom_bytes = b"\xde\xad\xbe\xef".to_vec();

    let offer = transfer::IncomingOffer::new(
        vec!["general.plain-text".into(), "general.png".into()],
        vec![
            transfer::IncomingEntry::PlainText("first".into()),
            transfer::IncomingEntry::PlainText("second".into()),
            transfer::IncomingEntry::Html("<p>one</p>".into()),
            transfer::IncomingEntry::Html("<p>two</p>".into()),
            transfer::IncomingEntry::FileUri("file:///data/a.txt".into()),
            transfer::IncomingEntry::Hyperlink("https://example.com".into()),
            transfer::IncomingEntry::FileUri("file:///data/a.txt".into()),
            transfer::IncomingEntry::Bytes {
                format: "general.png".into(),
                data: png_bytes.clone().into(),
            },
            transfer::IncomingEntry::Bytes {
                format: "text/rtf".into(),
                data: rtf_bytes.clone().into(),
            },
            transfer::IncomingEntry::Bytes {
                format: "audio/wav".into(),
                data: wav_bytes.clone().into(),
            },
            transfer::IncomingEntry::Bytes {
                format: "application/x-custom".into(),
                data: custom_bytes.clone().into(),
            },
        ],
        vec!["file:///fallback.txt".into()],
    );

    assert!(offer.has_type(&TypeHint::Plaintext));
    assert!(offer.has_type(&TypeHint::Html));
    assert!(offer.has_type(&TypeHint::UriList));
    assert!(offer.has_type(&TypeHint::Image {
        extension_hint: None,
    }));
    assert!(offer.has_type(&TypeHint::Audio {
        extension_hint: None,
    }));
    assert!(offer.has_type(&TypeHint::Rtf));
    assert!(offer.has_type(&transfer::DataTransferType::new("application/x-custom")));
    assert!(!offer.has_type(&transfer::DataTransferType::new("application/x-missing")));
    assert_eq!(offer.types().len(), offer.available_types().len());

    // Multi-record Plaintext & Html join with '\n'.
    let req_plain = transfer::RequestedFormat::from_dyn(&TypeHint::Plaintext).unwrap();
    assert!(offer.supports(&req_plain));
    let plain_data = offer.resolve(&req_plain).unwrap();
    assert_eq!(plain_data.try_as_string().unwrap(), "first\nsecond");
    assert!(plain_data.try_as_uris().is_err());

    let req_html = transfer::RequestedFormat::from_dyn(&TypeHint::Html).unwrap();
    let html_data = offer.resolve(&req_html).unwrap();
    assert_eq!(html_data.try_as_string().unwrap(), "<p>one</p>\n<p>two</p>");

    // UriList combines distinct FileUri + Hyperlink in order.
    let req_uris = transfer::RequestedFormat::from_dyn(&TypeHint::UriList).unwrap();
    let uri_data = offer.resolve(&req_uris).unwrap();
    assert_eq!(
        uri_data.try_as_uris().unwrap(),
        vec!["file:///data/a.txt", "https://example.com"]
    );

    // Explicit general.hyperlink returns only hyperlinks and supports try_as_uris.
    let hyperlink_ty = transfer::DataTransferType::new("general.hyperlink");
    let req_link = transfer::RequestedFormat::from_dyn(&hyperlink_ty).unwrap();
    let link_data = offer.resolve(&req_link).unwrap();
    assert_eq!(
        link_data.try_as_uris().unwrap(),
        vec!["https://example.com"]
    );
    assert_eq!(link_data.try_as_string().unwrap(), "https://example.com");

    // Image wildcard and explicit extension match; binary rejects try_as_string.
    let req_img_any = transfer::RequestedFormat::from_dyn(&TypeHint::Image {
        extension_hint: None,
    })
    .unwrap();
    let img_data = offer.resolve(&req_img_any).unwrap();
    assert_eq!(img_data.try_as_bytes().unwrap(), png_bytes);
    assert!(img_data.try_as_string().is_err());
    let mut streamed = Vec::new();
    img_data
        .try_read()
        .unwrap()
        .read_to_end(&mut streamed)
        .unwrap();
    assert_eq!(streamed, png_bytes);
    assert_eq!(
        img_data
            .type_()
            .cast_ref::<transfer::DataTransferType>()
            .unwrap()
            .as_str(),
        "image/png"
    );

    let req_img_png = transfer::RequestedFormat::from_dyn(&TypeHint::Image {
        extension_hint: Some("png"),
    })
    .unwrap();
    assert_eq!(
        offer.resolve(&req_img_png).unwrap().try_as_bytes().unwrap(),
        png_bytes
    );
    let req_img_jpg = transfer::RequestedFormat::from_dyn(&TypeHint::Image {
        extension_hint: Some("jpeg"),
    })
    .unwrap();
    assert!(!offer.supports(&req_img_jpg));
    assert!(offer.resolve(&req_img_jpg).is_none());

    // RTF, Audio, and custom MIME.
    let req_rtf = transfer::RequestedFormat::from_dyn(&TypeHint::Rtf).unwrap();
    assert_eq!(
        offer.resolve(&req_rtf).unwrap().try_as_string().unwrap(),
        "{\\rtf1 hello}"
    );

    let req_audio = transfer::RequestedFormat::from_dyn(&TypeHint::Audio {
        extension_hint: None,
    })
    .unwrap();
    let audio_data = offer.resolve(&req_audio).unwrap();
    assert_eq!(audio_data.try_as_bytes().unwrap(), wav_bytes);
    assert!(audio_data.try_as_string().is_err());

    let custom_ty = transfer::DataTransferType::new("application/x-custom");
    let req_custom = transfer::RequestedFormat::from_dyn(&custom_ty).unwrap();
    let custom_data = offer.resolve(&req_custom).unwrap();
    assert_eq!(custom_data.try_as_bytes().unwrap(), custom_bytes);
    assert!(custom_data.try_as_string().is_err());

    // Single-record text, hyperlink-only UriList matching, and file_uris fallback.
    let single_text_offer = transfer::IncomingOffer::new(
        vec![],
        vec![transfer::IncomingEntry::PlainText("solo".into())],
        vec![],
    );
    assert_eq!(
        single_text_offer
            .resolve(&req_plain)
            .unwrap()
            .try_as_string()
            .unwrap(),
        "solo"
    );

    let hyperlink_only = transfer::IncomingOffer::new(
        vec![],
        vec![transfer::IncomingEntry::Hyperlink("https://ohos.rs".into())],
        vec![],
    );
    assert_eq!(
        hyperlink_only.types(),
        &[transfer::DataTransferType::new("general.hyperlink")]
    );
    assert!(hyperlink_only.has_type(&TypeHint::UriList));
    assert!(hyperlink_only.supports(&req_uris));
    assert_eq!(
        hyperlink_only
            .resolve(&req_uris)
            .unwrap()
            .try_as_uris()
            .unwrap(),
        vec!["https://ohos.rs"]
    );

    let fallback_uris =
        transfer::IncomingOffer::new(vec![], vec![], vec!["file:///only-fallback".into()]);
    assert!(fallback_uris.has_payload());
    assert_eq!(
        fallback_uris
            .resolve(&req_uris)
            .unwrap()
            .try_as_uris()
            .unwrap(),
        vec!["file:///only-fallback"]
    );

    // Byte-backed text/uri-list resolution.
    let bytes_uri_offer = transfer::IncomingOffer::new(
        vec![],
        vec![transfer::IncomingEntry::Bytes {
            format: "text/uri-list".into(),
            data: b"# comment\r\nfile:///from-bytes\r\n\r\nhttps://bytes.example\r\nfile:///from-bytes\r\n"
                .as_slice()
                .into(),
        }],
        vec![],
    );
    assert!(bytes_uri_offer.has_payload());
    assert!(bytes_uri_offer.has_type(&TypeHint::UriList));
    assert_eq!(
        bytes_uri_offer
            .resolve(&req_uris)
            .unwrap()
            .try_as_uris()
            .unwrap(),
        vec!["file:///from-bytes", "https://bytes.example"]
    );

    // Empty plain-text and HTML entries still carry a payload and resolve to "".
    let empty_text_offer = transfer::IncomingOffer::new(
        vec![],
        vec![transfer::IncomingEntry::PlainText(String::new())],
        vec![],
    );
    assert!(empty_text_offer.has_payload());
    assert_eq!(
        empty_text_offer
            .resolve(&req_plain)
            .unwrap()
            .try_as_string()
            .unwrap(),
        ""
    );
    let empty_html_offer = transfer::IncomingOffer::new(
        vec![],
        vec![transfer::IncomingEntry::Html(String::new())],
        vec![],
    );
    assert!(empty_html_offer.has_payload());
    assert_eq!(
        empty_html_offer
            .resolve(&req_html)
            .unwrap()
            .try_as_string()
            .unwrap(),
        ""
    );

    // Metadata-only offer reports no payload; with_fallback preserves prior Enter data.
    let metadata_only = transfer::IncomingOffer::new(
        vec!["text/plain".into()],
        vec![transfer::IncomingEntry::Bytes {
            format: "text/plain".into(),
            data: Vec::new().into(),
        }],
        vec![],
    );
    assert!(!metadata_only.has_payload());
    let preserved =
        transfer::IncomingOffer::with_fallback(vec![], vec![], vec![], Some(&single_text_offer));
    assert!(preserved.has_payload());
    assert_eq!(
        preserved
            .resolve(&req_plain)
            .unwrap()
            .try_as_string()
            .unwrap(),
        "solo"
    );

    // TransferMetadata exposes types without leaking payload contents in Debug.
    let secret_offer = transfer::IncomingOffer::new(
        vec![],
        vec![
            transfer::IncomingEntry::PlainText("TOP_SECRET_TEXT_PAYLOAD".into()),
            transfer::IncomingEntry::Bytes {
                format: "application/x-secret".into(),
                data: b"TOP_SECRET_BYTES_PAYLOAD".as_slice().into(),
            },
        ],
        vec![],
    );
    let meta = secret_offer.metadata();
    assert!(meta.has_type(&TypeHint::Plaintext));
    assert!(meta.has_type(&transfer::DataTransferType::new("application/x-secret")));
    let debug_text = format!("{meta:?}");
    assert!(debug_text.contains("text/plain"));
    assert!(debug_text.contains("application/x-secret"));
    assert!(!debug_text.contains("TOP_SECRET_TEXT_PAYLOAD"));
    assert!(!debug_text.contains("TOP_SECRET_BYTES_PAYLOAD"));
}

#[test]
fn encode_outgoing_drag_handles_multi_file_hyperlinks_multi_format_and_dedup() {
    // 1. Standalone multi-file URI list -> one single-entry record per file.
    let multi_file = DataTransferSendBuilder::new(vec![
        "file:///data/a.txt".to_owned(),
        "file:///data/b.txt".to_owned(),
    ])
    .with_type(TypeHint::UriList, |uris, _| {
        Some(SendData::Uris(uris.clone()))
    })
    .build();
    assert_eq!(
        transfer::encode_outgoing_drag_with(&*multi_file, |_| false).unwrap(),
        vec![
            vec![transfer::OutgoingEntry::FileUri {
                uri: "file:///data/a.txt".into(),
                directory: false,
            }],
            vec![transfer::OutgoingEntry::FileUri {
                uri: "file:///data/b.txt".into(),
                directory: false,
            }],
        ]
    );

    // 2. Hyperlink URI list -> Hyperlink entries.
    let hyperlink = DataTransferSendBuilder::new("https://example.com/docs".to_owned())
        .with_type(TypeHint::UriList, |url, _| {
            Some(SendData::String(url.clone()))
        })
        .build();
    assert_eq!(
        transfer::encode_outgoing_drag_with(&*hyperlink, |_| false).unwrap(),
        vec![vec![transfer::OutgoingEntry::Hyperlink(
            "https://example.com/docs".into()
        )]]
    );

    // 3. Single-item multi-representation with wildcard image sniffing and custom MIME.
    let png = b"\x89PNG\r\n\x1a\npayload".to_vec();
    let multi_rep = DataTransferSendBuilder::new(png.clone())
        .with_type(TypeHint::UriList, |_, _| {
            Some(SendData::Uris(vec!["file:///tmp/photo.png".into()]))
        })
        .with_type(TypeHint::Plaintext, |_, _| {
            Some(SendData::String("photo".into()))
        })
        .with_type(TypeHint::Html, |_, _| {
            Some(SendData::String("<img src='photo.png'>".into()))
        })
        .with_type(
            TypeHint::Image {
                extension_hint: None,
            },
            |bytes, _| Some(SendData::Bytes(bytes.clone())),
        )
        .with_type(
            transfer::DataTransferType::new("application/x-custom"),
            |_, _| Some(SendData::Bytes(vec![1, 2, 3])),
        )
        .build();
    assert_eq!(
        transfer::encode_outgoing_drag_with(&*multi_rep, |_| false).unwrap(),
        vec![vec![
            transfer::OutgoingEntry::FileUri {
                uri: "file:///tmp/photo.png".into(),
                directory: false,
            },
            transfer::OutgoingEntry::PlainText("photo".into()),
            transfer::OutgoingEntry::Html("<img src='photo.png'>".into()),
            transfer::OutgoingEntry::Bytes {
                mime: "image/png".into(),
                data: png.clone(),
            },
            transfer::OutgoingEntry::Bytes {
                mime: "application/x-custom".into(),
                data: vec![1, 2, 3],
            },
        ]]
    );

    // 4. Duplicate alias deduplication across UDMF/MIME synonyms.
    let dedup = DataTransferSendBuilder::new(png.clone())
        .with_type(TypeHint::Plaintext, |_, _| {
            Some(SendData::String("primary".into()))
        })
        .with_type(
            transfer::DataTransferType::new("general.plain-text"),
            |_, _| Some(SendData::String("duplicate".into())),
        )
        .with_type(
            TypeHint::Image {
                extension_hint: None,
            },
            |bytes, _| Some(SendData::Bytes(bytes.clone())),
        )
        .with_type(transfer::DataTransferType::new("general.png"), |_, _| {
            Some(SendData::Bytes(b"\x89PNG\r\n\x1a\ndup".to_vec()))
        })
        .with_type(TypeHint::UriList, |_, _| {
            Some(SendData::Uris(vec!["file:///one".into()]))
        })
        .with_type(
            transfer::DataTransferType::new("general.file-uri"),
            |_, _| Some(SendData::Uris(vec!["file:///two".into()])),
        )
        .build();
    assert_eq!(
        transfer::encode_outgoing_drag_with(&*dedup, |_| false).unwrap(),
        vec![vec![
            transfer::OutgoingEntry::PlainText("primary".into()),
            transfer::OutgoingEntry::Bytes {
                mime: "image/png".into(),
                data: png.clone(),
            },
            transfer::OutgoingEntry::FileUri {
                uri: "file:///one".into(),
                directory: false,
            },
        ]]
    );

    // 5. Single-item FileUri + Hyperlink + PlainText grouped into ONE record.
    let file_and_link = DataTransferSendBuilder::new(())
        .with_type(
            transfer::DataTransferType::new("general.file-uri"),
            |_, _| Some(SendData::Uris(vec!["file:///tmp/readme.md".into()])),
        )
        .with_type(
            transfer::DataTransferType::new("general.hyperlink"),
            |_, _| Some(SendData::String("https://example.com/readme".into())),
        )
        .with_type(TypeHint::Plaintext, |_, _| {
            Some(SendData::String("README".into()))
        })
        .build();
    assert_eq!(
        transfer::encode_outgoing_drag_with(&*file_and_link, |_| false).unwrap(),
        vec![vec![
            transfer::OutgoingEntry::FileUri {
                uri: "file:///tmp/readme.md".into(),
                directory: false,
            },
            transfer::OutgoingEntry::Hyperlink("https://example.com/readme".into()),
            transfer::OutgoingEntry::PlainText("README".into()),
        ]]
    );

    let link_then_uri_list = DataTransferSendBuilder::new(())
        .with_type(
            transfer::DataTransferType::new("general.hyperlink"),
            |_, _| Some(SendData::String("https://example.com/readme".into())),
        )
        .with_type(TypeHint::UriList, |_, _| {
            Some(SendData::Uris(vec!["file:///tmp/readme.md".into()]))
        })
        .with_type(TypeHint::Plaintext, |_, _| {
            Some(SendData::String("README".into()))
        })
        .build();
    assert_eq!(
        transfer::encode_outgoing_drag_with(&*link_then_uri_list, |_| false).unwrap(),
        vec![vec![
            transfer::OutgoingEntry::Hyperlink("https://example.com/readme".into()),
            transfer::OutgoingEntry::FileUri {
                uri: "file:///tmp/readme.md".into(),
                directory: false,
            },
            transfer::OutgoingEntry::PlainText("README".into()),
        ]]
    );

    // 6. FileUri deduplicates conflicting general.file / general.folder in either order.
    let file_custom_first = DataTransferSendBuilder::new(())
        .with_type(transfer::DataTransferType::new("general.file"), |_, _| {
            Some(SendData::Bytes(vec![9, 9]))
        })
        .with_type(transfer::DataTransferType::new("general.folder"), |_, _| {
            Some(SendData::Bytes(vec![7, 7]))
        })
        .with_type(TypeHint::UriList, |_, _| {
            Some(SendData::Uris(vec!["file:///tmp/doc.txt".into()]))
        })
        .build();
    assert_eq!(
        transfer::encode_outgoing_drag_with(&*file_custom_first, |_| false).unwrap(),
        vec![vec![
            transfer::OutgoingEntry::Bytes {
                mime: "general.folder".into(),
                data: vec![7, 7],
            },
            transfer::OutgoingEntry::FileUri {
                uri: "file:///tmp/doc.txt".into(),
                directory: false,
            },
        ]]
    );

    let file_uri_first = DataTransferSendBuilder::new(())
        .with_type(TypeHint::UriList, |_, _| {
            Some(SendData::Uris(vec!["file:///tmp/doc.txt".into()]))
        })
        .with_type(transfer::DataTransferType::new("general.file"), |_, _| {
            Some(SendData::Bytes(vec![9, 9]))
        })
        .build();
    assert_eq!(
        transfer::encode_outgoing_drag_with(&*file_uri_first, |_| false).unwrap(),
        vec![vec![transfer::OutgoingEntry::FileUri {
            uri: "file:///tmp/doc.txt".into(),
            directory: false,
        }]]
    );

    let dir_custom_first = DataTransferSendBuilder::new(())
        .with_type(transfer::DataTransferType::new("general.folder"), |_, _| {
            Some(SendData::Bytes(vec![8, 8]))
        })
        .with_type(transfer::DataTransferType::new("general.file"), |_, _| {
            Some(SendData::Bytes(vec![6, 6]))
        })
        .with_type(TypeHint::UriList, |_, _| {
            Some(SendData::Uris(vec!["file:///tmp/dir".into()]))
        })
        .build();
    assert_eq!(
        transfer::encode_outgoing_drag_with(&*dir_custom_first, |uri| uri.ends_with("/dir"))
            .unwrap(),
        vec![vec![
            transfer::OutgoingEntry::Bytes {
                mime: "general.file".into(),
                data: vec![6, 6],
            },
            transfer::OutgoingEntry::FileUri {
                uri: "file:///tmp/dir".into(),
                directory: true,
            },
        ]]
    );

    let dir_uri_first = DataTransferSendBuilder::new(())
        .with_type(TypeHint::UriList, |_, _| {
            Some(SendData::Uris(vec!["file:///tmp/dir".into()]))
        })
        .with_type(transfer::DataTransferType::new("general.folder"), |_, _| {
            Some(SendData::Bytes(vec![8, 8]))
        })
        .build();
    assert_eq!(
        transfer::encode_outgoing_drag_with(&*dir_uri_first, |uri| uri.ends_with("/dir")).unwrap(),
        vec![vec![transfer::OutgoingEntry::FileUri {
            uri: "file:///tmp/dir".into(),
            directory: true,
        }]]
    );

    // 7. Wildcard Image and Audio callbacks negotiating concrete extensions via ty.hint().
    let jpeg = b"\xff\xd8\xff\xe0jpg".to_vec();
    let wav = b"RIFF\x24\0\0\0WAVE".to_vec();
    let mp3 = b"ID3\x03\x00".to_vec();
    let negotiated =
        DataTransferSendBuilder::new((png.clone(), jpeg.clone(), wav.clone(), mp3.clone()))
            .with_type(
                TypeHint::Image {
                    extension_hint: None,
                },
                |(png, jpeg, _, _), ty| match ty.hint() {
                    Some(TypeHint::Image {
                        extension_hint: Some("png"),
                    }) => Some(SendData::Bytes(png.clone())),
                    Some(TypeHint::Image {
                        extension_hint: Some("jpeg"),
                    }) => Some(SendData::Bytes(jpeg.clone())),
                    _ => None,
                },
            )
            .with_type(
                TypeHint::Audio {
                    extension_hint: None,
                },
                |(_, _, wav, mp3), ty| match ty.hint() {
                    Some(TypeHint::Audio {
                        extension_hint: Some("wav"),
                    }) => Some(SendData::Bytes(wav.clone())),
                    Some(TypeHint::Audio {
                        extension_hint: Some("mp3"),
                    }) => Some(SendData::Bytes(mp3.clone())),
                    _ => None,
                },
            )
            .build();
    assert_eq!(
        transfer::encode_outgoing_drag_with(&*negotiated, |_| false).unwrap(),
        vec![vec![
            transfer::OutgoingEntry::Bytes {
                mime: "image/png".into(),
                data: png,
            },
            transfer::OutgoingEntry::Bytes {
                mime: "image/jpeg".into(),
                data: jpeg,
            },
            transfer::OutgoingEntry::Bytes {
                mime: "audio/wav".into(),
                data: wav,
            },
            transfer::OutgoingEntry::Bytes {
                mime: "audio/mpeg".into(),
                data: mp3,
            },
        ]]
    );

    // 8. Reject multi-URI mixed with extra formats and invalid URIs.
    let mixed_multi_uri = DataTransferSendBuilder::new(())
        .with_type(TypeHint::UriList, |_, _| {
            Some(SendData::Uris(vec!["file:///a".into(), "file:///b".into()]))
        })
        .with_type(TypeHint::Plaintext, |_, _| {
            Some(SendData::String("extra".into()))
        })
        .build();
    assert!(transfer::encode_outgoing_drag_with(&*mixed_multi_uri, |_| false).is_err());

    let bad_image = DataTransferSendBuilder::new(())
        .with_type(
            TypeHint::Image {
                extension_hint: None,
            },
            |_, _| Some(SendData::Bytes(b"not-an-image".to_vec())),
        )
        .build();
    assert!(transfer::encode_outgoing_drag_with(&*bad_image, |_| false).is_err());

    for invalid in [
        SendData::Uris(vec![]),
        SendData::Uris(vec!["file://".into()]),
        SendData::Uris(vec!["/not/a/uri".into()]),
        SendData::Uris(vec!["1bad:value".into()]),
        SendData::Uris(vec!["https:".into()]),
        SendData::Uris(vec!["https://ok\0bad".into()]),
    ] {
        assert!(transfer::uri_list(invalid).is_err());
    }
    assert_eq!(
        transfer::uri_list(SendData::String(
            "# comment\r\nhttps://example.com\r\n\r\nfile:///data/a\r\n".into()
        ))
        .unwrap(),
        vec!["https://example.com", "file:///data/a"]
    );
}

#[test]
fn safe_area_handles_system_bars_cutouts_keyboards_subwindows_and_clamping() {
    use safe_area::{compute_safe_area, RawAvoidArea};

    // Edge-to-edge surface overlapping status bar and navigation indicator.
    let status_bar = RawAvoidArea {
        visible: true,
        top: (0, 0, 1260, 136),
        ..Default::default()
    };
    let nav_bar = RawAvoidArea {
        visible: true,
        bottom: (0, 2622, 1260, 98),
        ..Default::default()
    };
    assert_eq!(
        compute_safe_area((0, 0, 1260, 2720), [status_bar, nav_bar]),
        PhysicalInsets::new(136, 0, 98, 0)
    );

    // ArkUI pre-avoided surface shifted below status bar and above nav bar.
    assert_eq!(
        compute_safe_area((0, 136, 1260, 2486), [status_bar, nav_bar]),
        PhysicalInsets::default()
    );

    // Detached camera punch-hole cutout with visible == false.
    let punch_hole = RawAvoidArea {
        visible: false,
        is_cutout: true,
        top: (580, 34, 100, 84),
        ..Default::default()
    };
    assert_eq!(
        compute_safe_area((0, 0, 1260, 2720), [punch_hole]),
        PhysicalInsets::new(118, 0, 0, 0)
    );
    // Once surface starts at y=136 (below y=118), cutout produces 0.
    assert_eq!(
        compute_safe_area((0, 136, 1260, 2584), [punch_hole]),
        PhysicalInsets::default()
    );
    // Empty cutout produces 0.
    assert_eq!(
        compute_safe_area(
            (0, 0, 1260, 2720),
            [RawAvoidArea {
                visible: false,
                is_cutout: true,
                ..Default::default()
            }]
        ),
        PhysicalInsets::default()
    );

    // Non-cutout invisible area and visible keyboard area are ignored.
    let hidden_system = RawAvoidArea {
        visible: false,
        top: (0, 0, 1260, 136),
        ..Default::default()
    };
    let keyboard = RawAvoidArea {
        visible: true,
        is_keyboard: true,
        bottom: (0, 1800, 1260, 920),
        ..Default::default()
    };
    assert_eq!(
        compute_safe_area((0, 0, 1260, 2720), [hidden_system, keyboard]),
        PhysicalInsets::default()
    );

    // Sub-window offset content rect and cross-axis filtering.
    let sub_avoid = RawAvoidArea {
        visible: true,
        top: (0, 0, 420, 60),
        left: (0, 0, 25, 400),
        right: (400, 0, 20, 400),
        // Non-overlapping on horizontal cross-axis (left=500 >= 10+400).
        bottom: (500, 300, 100, 40),
        ..Default::default()
    };
    assert_eq!(
        compute_safe_area((10, 40, 400, 300), [sub_avoid]),
        PhysicalInsets::new(20, 15, 0, 10)
    );

    // Clamping guarantees top + bottom <= height and left + right <= width.
    let overlapping = RawAvoidArea {
        visible: true,
        top: (0, 0, 200, 70),
        bottom: (0, 40, 200, 60),
        left: (0, 0, 120, 100),
        right: (90, 0, 110, 100),
        ..Default::default()
    };
    let clamped = compute_safe_area((0, 0, 200, 100), [overlapping]);
    assert_eq!(clamped, PhysicalInsets::new(70, 120, 30, 80));
    assert!(clamped.top + clamped.bottom <= 100);
    assert!(clamped.left + clamped.right <= 200);

    // Empty content rect returns zero.
    assert_eq!(
        compute_safe_area((0, 0, 0, 100), [status_bar]),
        PhysicalInsets::default()
    );
}

#[test]
fn pointer_device_events_raw_motion_pinch_and_rotation_conversions() {
    assert!(!pointer::allows_device_events(DeviceEvents::Never, false));
    assert!(!pointer::allows_device_events(DeviceEvents::Never, true));
    assert!(!pointer::allows_device_events(
        DeviceEvents::WhenFocused,
        false
    ));
    assert!(pointer::allows_device_events(
        DeviceEvents::WhenFocused,
        true
    ));
    assert!(pointer::allows_device_events(DeviceEvents::Always, false));
    assert!(pointer::allows_device_events(DeviceEvents::Always, true));

    assert_eq!(
        pointer::raw_mouse_motion(true, Some(42), Some(3.5), Some(-2.25)),
        Some((
            Some(DeviceId::from_raw(42)),
            DeviceEvent::PointerMotion {
                delta: (3.5, -2.25),
            },
        ))
    );
    assert_eq!(
        pointer::raw_mouse_motion(true, None, Some(-1.0), Some(0.0)),
        Some((None, DeviceEvent::PointerMotion { delta: (-1.0, 0.0) }))
    );
    assert_eq!(
        pointer::raw_mouse_motion(false, Some(42), Some(3.5), Some(-2.25)),
        None
    );
    assert_eq!(
        pointer::raw_mouse_motion(true, Some(42), Some(0.0), Some(0.0)),
        None
    );
    assert_eq!(
        pointer::raw_mouse_motion(true, Some(42), Some(f32::NAN), Some(1.0)),
        None
    );
    assert_eq!(
        pointer::raw_mouse_motion(true, Some(42), Some(1.0), Some(f32::INFINITY)),
        None
    );
    assert_eq!(
        pointer::raw_mouse_motion(true, Some(42), Some(1.0), None),
        None
    );

    // Pinch delta across Started -> Moved -> Ended.
    let mut scale = None;
    let d1 = pointer::axis_pinch_delta(&mut scale, 1.10, TouchPhase::Started);
    assert!((d1 - 0.10).abs() < 1e-12);
    assert_eq!(scale, Some(1.10));

    let d2 = pointer::axis_pinch_delta(&mut scale, 1.35, TouchPhase::Moved);
    assert!((d2 - 0.25).abs() < 1e-12);
    assert_eq!(scale, Some(1.35));

    let d3 = pointer::axis_pinch_delta(&mut scale, 1.30, TouchPhase::Ended);
    assert!((d3 - (-0.05)).abs() < 1e-12);
    assert_eq!(scale, None);

    // Cancelled resets state and emits 0.0.
    let _ = pointer::axis_pinch_delta(&mut scale, 1.20, TouchPhase::Started);
    assert_eq!(
        pointer::axis_pinch_delta(&mut scale, 1.50, TouchPhase::Cancelled),
        0.0
    );
    assert_eq!(scale, None);

    // Rotation sign: OHOS clockwise positive -> Winit counterclockwise positive.
    assert_eq!(pointer::rotation_delta_degrees(15.0), -15.0);
    assert_eq!(pointer::rotation_delta_degrees(-22.5), 22.5);
    let zero = pointer::rotation_delta_degrees(0.0);
    assert_eq!(zero, 0.0);
    assert!(zero.is_sign_positive());
    let neg_zero = pointer::rotation_delta_degrees(-0.0);
    assert_eq!(neg_zero, 0.0);
    assert!(neg_zero.is_sign_positive());
}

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

    #[test]
    fn window_menu_anchor_converts_surface_positions_to_window_vp() {
        assert_eq!(
            window_menu_anchor(Pos::new(200.0, 100.0).into(), Pos::new(10, 74), 2.0),
            (Some(105.0), Some(87.0))
        );
        assert_eq!(
            window_menu_anchor(
                LogicalPosition::new(100.0, 50.0).into(),
                Pos::new(0, 74),
                2.0,
            ),
            (Some(100.0), Some(87.0))
        );
        assert_eq!(
            window_menu_anchor(Pos::new(-50.0, -10.0).into(), Pos::new(10, 0), 2.0),
            (Some(0.0), Some(0.0))
        );
        assert_eq!(
            window_menu_anchor(
                LogicalPosition::new(f64::NAN, 10.0).into(),
                Pos::new(0, 0),
                2.0,
            ),
            (None, None)
        );
        assert_eq!(
            window_menu_anchor(
                LogicalPosition::new(10.0, f64::INFINITY).into(),
                Pos::new(0, 0),
                2.0,
            ),
            (None, None)
        );
        assert_eq!(
            window_menu_anchor(
                LogicalPosition::new(f64::NEG_INFINITY, 10.0).into(),
                Pos::new(0, 0),
                2.0,
            ),
            (None, None)
        );
        assert_eq!(
            window_menu_anchor(
                LogicalPosition::new(12.0, 24.0).into(),
                Pos::new(4, 6),
                f64::NAN,
            ),
            (Some(16.0), Some(30.0))
        );
        assert_eq!(
            window_menu_anchor(Pos::new(12.0, 24.0).into(), Pos::new(4, 6), 0.0),
            (Some(16.0), Some(30.0))
        );
    }

    #[test]
    fn merge_refresh_rates_filters_sorts_dedups_and_merges_current() {
        assert_eq!(merge_refresh_rates([120, 60, 0, 60], 90), vec![60, 90, 120]);
        assert_eq!(merge_refresh_rates([120, 60], 60), vec![60, 120]);
        assert_eq!(merge_refresh_rates([], 60), vec![60]);
        assert_eq!(merge_refresh_rates([120, 60], 0), vec![60, 120]);
        assert_eq!(merge_refresh_rates([0, 0], 0), Vec::<u32>::new());
    }

    #[test]
    fn initial_window_size_omits_unspecified_or_non_positive_dims_and_clamps() {
        assert_eq!(initial_window_size(None, 2.0), None);
        assert_eq!(initial_window_size(Some(Size::new(0, 0).into()), 2.0), None);
        assert_eq!(
            initial_window_size(Some(Size::new(0, 600).into()), 2.0),
            None
        );
        assert_eq!(
            initial_window_size(Some(Size::new(800, 0).into()), 2.0),
            None
        );
        assert_eq!(
            initial_window_size(Some(LogicalSize::new(0.0, 200.0).into()), 2.0),
            None
        );
        assert_eq!(
            initial_window_size(Some(Size::new(416, 320).into()), 2.0),
            Some((416, 320))
        );
        assert_eq!(
            initial_window_size(Some(LogicalSize::new(400.0, 300.0).into()), 2.0),
            Some((800, 600))
        );
        assert_eq!(
            initial_window_size(Some(Size::new(u32::MAX, 100).into()), 1.0),
            Some((i32::MAX, 100))
        );
    }

    #[test]
    fn initial_window_position_uses_system_placement_unless_parented_or_explicit() {
        let origin = Pos::new(500, 300);
        // Unparented without explicit position defers to OS placement.
        assert_eq!(
            initial_window_position(None, Pos::default(), false, 2.0),
            None
        );
        // Parented child without explicit position starts at parent content origin.
        assert_eq!(
            initial_window_position(None, origin, true, 2.0),
            Some(origin)
        );
        // Explicit positions preserve negative desktop coordinates and parent offsets.
        assert_eq!(
            initial_window_position(
                Some(LogicalPosition::new(-50.0, 25.0).into()),
                Pos::default(),
                false,
                2.0,
            ),
            Some(Pos::new(-100, 50))
        );
        assert_eq!(
            initial_window_position(Some(Pos::new(40, -10).into()), origin, true, 2.0),
            Some(Pos::new(540, 290))
        );
    }

    #[test]
    fn initial_visibility_keeps_root_shown_and_defers_hidden_non_root_windows() {
        // Root window (`GLOBAL_WINDOW`) is already created and shown by the OS UIAbility:
        // `attrs.visible = false` must NOT mark it hidden/unpresentable or defer it.
        for requested_visible in [false, true] {
            for content_protected in [false, true] {
                assert_eq!(
                    initial_visibility(true, requested_visible, content_protected, false),
                    InitialVisibility {
                        shown: true,
                        create_show: true,
                        defer_materialization: false,
                        show_after_privacy: false,
                    }
                );
            }
        }

        // Hidden non-root windows defer host materialization regardless of mode or privacy.
        for independent in [false, true] {
            for content_protected in [false, true] {
                assert_eq!(
                    initial_visibility(false, false, content_protected, independent),
                    InitialVisibility {
                        shown: false,
                        create_show: false,
                        defer_materialization: true,
                        show_after_privacy: false,
                    }
                );
            }
        }

        // Visible non-root sub-window with content protection creates hidden and shows after privacy.
        assert_eq!(
            initial_visibility(false, true, true, false),
            InitialVisibility {
                shown: true,
                create_show: false,
                defer_materialization: false,
                show_after_privacy: true,
            }
        );

        // Visible independent Ability window with content protection shows immediately.
        assert_eq!(
            initial_visibility(false, true, true, true),
            InitialVisibility {
                shown: true,
                create_show: true,
                defer_materialization: false,
                show_after_privacy: false,
            }
        );

        // Normal visible non-root windows show immediately without deferral.
        for independent in [false, true] {
            assert_eq!(
                initial_visibility(false, true, false, independent),
                InitialVisibility {
                    shown: true,
                    create_show: true,
                    defer_materialization: false,
                    show_after_privacy: false,
                }
            );
        }
    }
}

#[test]
fn api_capabilities_match_compiled_feature_tier() {
    let expected_min_api = if cfg!(feature = "api-26") {
        26
    } else if cfg!(feature = "api-23") {
        23
    } else {
        20
    };
    assert_eq!(features::MIN_API, expected_min_api);

    for api in [20, 22, 23, 25, 26, 27] {
        let caps = features::ApiCapabilities::for_api(api);
        assert_eq!(caps.api_level, api);
        assert_eq!(caps.minimum_api_level, features::MIN_API);
        assert_eq!(caps.compiled_api23, cfg!(feature = "api-23"));
        assert_eq!(caps.compiled_api26, cfg!(feature = "api-26"));
        assert_eq!(caps.api23, cfg!(feature = "api-23") && api >= 23);
        assert_eq!(caps.api26, cfg!(feature = "api-26") && api >= 26);
    }
}
