//! Winit transfer IDs, file representations and OHOS pasteboard format names.
use std::{
    ops::ControlFlow,
    sync::atomic::{AtomicI64, Ordering},
};
use winit_core::{
    data_transfer::{DataTransfer, DataTransferId, SendData, TransferType, TypeHint, TypedData},
    error::{NotSupportedError, OsError, TransferError},
};

pub(crate) fn next_id() -> DataTransferId {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    DataTransferId::from_raw(NEXT.fetch_add(1, Ordering::Relaxed))
}

#[derive(Clone)]
pub(crate) struct Files(pub(crate) Vec<String>);

impl std::fmt::Debug for Files {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Files")
            .field("count", &self.0.len())
            .finish()
    }
}

impl DataTransfer for Files {
    fn for_each_available_type<'a>(
        &'a self,
        f: &mut dyn FnMut(&'a dyn TransferType) -> ControlFlow<()>,
    ) {
        let _ = f(&TypeHint::UriList);
    }
}
impl TypedData for Files {
    fn type_(&self) -> &dyn TransferType {
        &TypeHint::UriList
    }
    fn try_read(&self) -> Option<Box<dyn std::io::BufRead>> {
        Some(Box::new(std::io::Cursor::new(
            self.0.join("\r\n").into_bytes(),
        )))
    }
    fn try_as_string(&self) -> std::io::Result<String> {
        Ok(self.0.join("\r\n"))
    }
    fn try_as_uris(&self) -> std::io::Result<Vec<String>> {
        Ok(self.0.clone())
    }
}

pub(crate) fn file_uris(data: SendData) -> Result<Vec<String>, TransferError> {
    let uris = match data {
        SendData::Uris(uris) => uris,
        SendData::String(text) => parse_uris(&text),
        SendData::Bytes(bytes) => parse_uris(
            std::str::from_utf8(&bytes).map_err(|error| OsError::new(line!(), file!(), error))?,
        ),
        _ => return Err(NotSupportedError::new("expected a URI list").into()),
    };
    if uris.is_empty()
        || uris
            .iter()
            .any(|uri| !uri.starts_with("file://") || uri.contains(['\0', '\r', '\n']))
    {
        return Err(NotSupportedError::new("OHOS requires nonempty file:// URI lists").into());
    }
    Ok(uris)
}

fn parse_uris(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

const fn image(ext: &'static str) -> TypeHint {
    TypeHint::Image {
        extension_hint: Some(ext),
    }
}

const fn audio(ext: &'static str) -> TypeHint {
    TypeHint::Audio {
        extension_hint: Some(ext),
    }
}

const FORMATS: &[(TypeHint, &str)] = &[
    (TypeHint::Plaintext, "text/plain"),
    (TypeHint::Html, "text/html"),
    (TypeHint::UriList, "text/uri-list"),
    (TypeHint::Rtf, "text/rtf"),
    (audio("wav"), "audio/wav"),
    (audio("mp3"), "audio/mpeg"),
    (audio("ogg"), "audio/ogg"),
    (audio("flac"), "audio/flac"),
    (audio("aac"), "audio/aac"),
    (image("png"), "image/png"),
    (image("jpeg"), "image/jpeg"),
    (image("bmp"), "image/bmp"),
    (image("gif"), "image/gif"),
    (image("webp"), "image/webp"),
    (image("tiff"), "image/tiff"),
    (image("svg"), "image/svg+xml"),
];

pub(crate) fn clipboard_mime(hint: TypeHint) -> Option<&'static str> {
    FORMATS
        .iter()
        .find_map(|&(ty, mime)| (hint == ty).then_some(mime))
}

pub(crate) fn clipboard_formats(available: &[String]) -> Vec<(TypeHint, &'static str)> {
    // The pasteboard advertises UDMF general.file-uri as text/uri. The
    // clipboard plugin expects text/uri-list when reading that record.
    FORMATS
        .iter()
        .copied()
        .filter(|(hint, mime)| {
            available
                .iter()
                .any(|m| m == mime || (*hint == TypeHint::UriList && m == "text/uri"))
        })
        .collect()
}
