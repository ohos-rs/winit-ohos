//! Winit transfer IDs, typed payloads, and OHOS MIME/UDMF format mapping.
use std::{
    collections::HashSet,
    ops::ControlFlow,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc,
    },
};
use winit_core::{
    data_transfer::{
        DataTransfer, DataTransferId, DataTransferSend, SendData, TransferType, TypeHint, TypedData,
    },
    error::{NotSupportedError, OsError, TransferError},
};

pub(crate) fn next_id() -> DataTransferId {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    DataTransferId::from_raw(NEXT.fetch_add(1, Ordering::Relaxed))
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
    (image("webp"), "image/webp"),
    (image("gif"), "image/gif"),
    (image("bmp"), "image/bmp"),
    (image("tiff"), "image/tiff"),
    (image("svg"), "image/svg+xml"),
];

fn canonical_format(format: &str) -> &str {
    match format {
        "text/uri" | "general.file-uri" => "text/uri-list",
        "general.plain-text" => "text/plain",
        "general.html" => "text/html",
        "general.png" => "image/png",
        "general.jpeg" => "image/jpeg",
        "general.gif" => "image/gif",
        "general.webp" => "image/webp",
        "com.microsoft.bmp" => "image/bmp",
        "general.tiff" => "image/tiff",
        "general.svg" => "image/svg+xml",
        other => other,
    }
}

pub(crate) fn native_udmf_type(format: &str) -> &str {
    match canonical_format(format) {
        "text/plain" => "general.plain-text",
        "text/html" => "general.html",
        "text/uri-list" => "general.file-uri",
        "image/png" => "general.png",
        "image/jpeg" => "general.jpeg",
        "image/gif" => "general.gif",
        "image/webp" => "general.webp",
        "image/bmp" => "com.microsoft.bmp",
        "image/tiff" => "general.tiff",
        "image/svg+xml" => "general.svg",
        other => other,
    }
}

pub(crate) fn is_valid_format(format: &str) -> bool {
    !format.is_empty() && format.len() <= 1024 && !format.contains('\0')
}

fn format_hint(mime: &str) -> Option<TypeHint> {
    match mime {
        "general.hyperlink" => Some(TypeHint::UriList),
        "general.aac" => Some(audio("aac")),
        "general.flac" => Some(audio("flac")),
        "general.mp3" => Some(audio("mp3")),
        "general.ogg" => Some(audio("ogg")),
        "com.microsoft.waveform-audio" => Some(audio("wav")),
        _ => FORMATS
            .iter()
            .find_map(|&(hint, candidate)| (candidate == mime).then_some(hint)),
    }
}

/// Canonical MIME or OpenHarmony UDMF data transfer type identifier.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DataTransferType {
    mime: Arc<str>,
    hint: Option<TypeHint>,
}

impl DataTransferType {
    /// Creates a normalized transfer type from a MIME type or OHOS UDMF identifier.
    pub fn new(format: impl AsRef<str>) -> Self {
        let mime = canonical_format(format.as_ref());
        Self {
            mime: Arc::from(mime),
            hint: format_hint(mime),
        }
    }

    /// Maps a cross-platform [`TypeHint`] to its canonical [`DataTransferType`], if supported.
    pub fn from_hint(hint: TypeHint) -> Option<Self> {
        clipboard_mime(hint).map(|mime| Self {
            mime: Arc::from(mime),
            hint: Some(hint),
        })
    }

    /// Returns the canonical MIME or UDMF format string.
    pub fn as_str(&self) -> &str {
        &self.mime
    }
}

impl TransferType for DataTransferType {
    fn hint(&self) -> Option<TypeHint> {
        self.hint
    }

    fn matches(&self, other: &dyn TransferType) -> bool {
        if let Some(other_dt) = other.cast_ref::<Self>() {
            self.mime == other_dt.mime
        } else if let (Some(a), Some(b)) = (self.hint, other.hint()) {
            a.matches(&b)
        } else {
            false
        }
    }
}

pub(crate) fn transfer_types(available: &[String]) -> Vec<DataTransferType> {
    let mut out = Vec::new();
    for format in available {
        if !is_valid_format(format) {
            continue;
        }
        let dt = DataTransferType::new(format);
        if !out.contains(&dt) {
            out.push(dt);
        }
    }
    out
}

pub(crate) fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        Some("image/tiff")
    } else {
        let trimmed = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let trimmed = trimmed.trim_ascii_start();
        let is_svg = trimmed.starts_with(b"<svg")
            || (trimmed.starts_with(b"<?xml")
                && trimmed[..trimmed.len().min(512)]
                    .windows(4)
                    .any(|window| window == b"<svg"));
        is_svg.then_some("image/svg+xml")
    }
}

pub(crate) struct TransferBytes(pub(crate) DataTransferType, pub(crate) Arc<[u8]>);

impl std::fmt::Debug for TransferBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransferBytes")
            .field("type", &self.0)
            .field("len", &self.1.len())
            .finish()
    }
}

impl TypedData for TransferBytes {
    fn type_(&self) -> &dyn TransferType {
        &self.0
    }

    fn try_read(&self) -> Option<Box<dyn std::io::BufRead>> {
        Some(Box::new(std::io::Cursor::new(self.1.clone())))
    }

    fn try_as_bytes(&self) -> std::io::Result<Vec<u8>> {
        Ok(self.1.to_vec())
    }

    fn try_as_string(&self) -> std::io::Result<String> {
        if matches!(
            self.0.hint(),
            Some(TypeHint::Image { .. } | TypeHint::Audio { .. })
        ) {
            return Err(std::io::Error::other("binary transfer data"));
        }
        String::from_utf8(self.1.to_vec())
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }

    fn try_as_uris(&self) -> std::io::Result<Vec<String>> {
        if self.0.hint() == Some(TypeHint::UriList) || self.0.as_str() == "general.hyperlink" {
            let text = std::str::from_utf8(&self.1)
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
            Ok(text
                .lines()
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_owned)
                .collect())
        } else {
            Err(std::io::Error::other("not a URI list"))
        }
    }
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

#[derive(Clone)]
pub(crate) struct TransferMetadata(pub(crate) Arc<[DataTransferType]>);

impl std::fmt::Debug for TransferMetadata {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransferMetadata")
            .field("types", &self.0)
            .finish()
    }
}

impl DataTransfer for TransferMetadata {
    fn for_each_available_type<'a>(
        &'a self,
        f: &mut dyn FnMut(&'a dyn TransferType) -> ControlFlow<()>,
    ) {
        let _ = self.0.iter().try_for_each(|dt| f(dt));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum IncomingEntry {
    FileUri(String),
    Hyperlink(String),
    PlainText(String),
    Html(String),
    Bytes { format: String, data: Arc<[u8]> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RequestedFormat {
    Type(DataTransferType),
    Hint(TypeHint),
}

impl RequestedFormat {
    pub(crate) fn from_dyn(ty: &dyn TransferType) -> Option<Self> {
        if let Some(dt) = ty.cast_ref::<DataTransferType>() {
            Some(Self::Type(dt.clone()))
        } else {
            ty.hint().map(Self::Hint)
        }
    }

    pub(crate) fn matches_type(&self, dt: &DataTransferType) -> bool {
        match self {
            Self::Type(requested) => dt.matches(requested),
            Self::Hint(hint) => dt.matches(hint),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct IncomingOffer {
    types: Arc<[DataTransferType]>,
    entries: Vec<IncomingEntry>,
    file_uris: Vec<String>,
}

impl IncomingOffer {
    pub(crate) fn new(
        available_types: Vec<String>,
        entries: Vec<IncomingEntry>,
        file_uris: Vec<String>,
    ) -> Self {
        let mut types = transfer_types(&available_types);
        let mut push_type = |format: &str| {
            if !is_valid_format(format) {
                return;
            }
            let dt = DataTransferType::new(format);
            if !types.contains(&dt) {
                types.push(dt);
            }
        };
        for entry in &entries {
            match entry {
                IncomingEntry::FileUri(_) => push_type("text/uri-list"),
                IncomingEntry::Hyperlink(_) => push_type("general.hyperlink"),
                IncomingEntry::PlainText(_) => push_type("text/plain"),
                IncomingEntry::Html(_) => push_type("text/html"),
                IncomingEntry::Bytes { format, data } if !data.is_empty() => push_type(format),
                IncomingEntry::Bytes { .. } => {}
            }
        }
        if !file_uris.is_empty() {
            push_type("text/uri-list");
        }
        Self {
            types: types.into(),
            entries,
            file_uris,
        }
    }

    pub(crate) fn with_fallback(
        mut available_types: Vec<String>,
        mut entries: Vec<IncomingEntry>,
        mut file_uris: Vec<String>,
        fallback: Option<&Self>,
    ) -> Self {
        if let Some(prev) = fallback {
            if available_types.is_empty() {
                available_types.extend(prev.types.iter().map(|dt| dt.as_str().to_owned()));
            }
            if entries.is_empty() {
                entries = prev.entries.clone();
            }
            if file_uris.is_empty() {
                file_uris = prev.file_uris.clone();
            }
        }
        Self::new(available_types, entries, file_uris)
    }

    pub(crate) fn types(&self) -> &[DataTransferType] {
        &self.types
    }

    pub(crate) fn metadata(&self) -> TransferMetadata {
        TransferMetadata(Arc::clone(&self.types))
    }

    pub(crate) fn has_payload(&self) -> bool {
        self.file_uris.iter().any(|uri| !uri.is_empty())
            || self.entries.iter().any(|entry| match entry {
                IncomingEntry::FileUri(value) | IncomingEntry::Hyperlink(value) => {
                    !value.is_empty()
                }
                IncomingEntry::PlainText(_) | IncomingEntry::Html(_) => true,
                IncomingEntry::Bytes { format, data } => {
                    is_valid_format(format) && !data.is_empty()
                }
            })
    }

    pub(crate) fn supports(&self, req: &RequestedFormat) -> bool {
        self.types.iter().any(|dt| req.matches_type(dt))
    }

    pub(crate) fn resolve(&self, req: &RequestedFormat) -> Option<Arc<dyn TypedData>> {
        match req {
            RequestedFormat::Hint(TypeHint::UriList) => self.resolve_uri_list(),
            RequestedFormat::Type(dt) if dt.as_str() == "text/uri-list" => self.resolve_uri_list(),
            RequestedFormat::Type(dt) if dt.as_str() == "general.hyperlink" => {
                let urls: Vec<&str> = self
                    .entries
                    .iter()
                    .filter_map(|entry| match entry {
                        IncomingEntry::Hyperlink(url) if !url.is_empty() => Some(url.as_str()),
                        _ => None,
                    })
                    .collect();
                (!urls.is_empty()).then(|| {
                    Arc::new(TransferBytes(
                        DataTransferType::new("general.hyperlink"),
                        urls.join("\r\n").into_bytes().into(),
                    )) as _
                })
            }
            RequestedFormat::Hint(TypeHint::Plaintext) => self.resolve_plain_text(),
            RequestedFormat::Type(dt) if dt.as_str() == "text/plain" => self.resolve_plain_text(),
            RequestedFormat::Hint(TypeHint::Html) => self.resolve_html(),
            RequestedFormat::Type(dt) if dt.as_str() == "text/html" => self.resolve_html(),
            _ => self.entries.iter().find_map(|entry| match entry {
                IncomingEntry::Bytes { format, data }
                    if is_valid_format(format) && !data.is_empty() =>
                {
                    let dt = DataTransferType::new(format);
                    req.matches_type(&dt)
                        .then(|| Arc::new(TransferBytes(dt, Arc::clone(data))) as _)
                }
                _ => None,
            }),
        }
    }

    fn resolve_uri_list(&self) -> Option<Arc<dyn TypedData>> {
        fn push_unique(uris: &mut Vec<String>, uri: &str) {
            if !uri.is_empty() && !uris.iter().any(|existing| existing == uri) {
                uris.push(uri.to_owned());
            }
        }
        let mut uris = Vec::new();
        for entry in &self.entries {
            match entry {
                IncomingEntry::FileUri(uri) | IncomingEntry::Hyperlink(uri) => {
                    push_unique(&mut uris, uri);
                }
                IncomingEntry::Bytes { format, data }
                    if is_valid_format(format)
                        && !data.is_empty()
                        && DataTransferType::new(format).as_str() == "text/uri-list" =>
                {
                    if let Ok(text) = std::str::from_utf8(data) {
                        for line in text
                            .lines()
                            .filter(|line| !line.is_empty() && !line.starts_with('#'))
                        {
                            push_unique(&mut uris, line);
                        }
                    }
                }
                _ => {}
            }
        }
        if uris.is_empty() {
            for uri in &self.file_uris {
                push_unique(&mut uris, uri);
            }
        }
        (!uris.is_empty()).then(|| Arc::new(Files(uris)) as _)
    }

    fn resolve_plain_text(&self) -> Option<Arc<dyn TypedData>> {
        let texts: Vec<&str> = self
            .entries
            .iter()
            .filter_map(|entry| match entry {
                IncomingEntry::PlainText(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if !texts.is_empty() {
            return Some(Arc::new(TransferBytes(
                DataTransferType::new("text/plain"),
                texts.join("\n").into_bytes().into(),
            )));
        }
        self.entries.iter().find_map(|entry| match entry {
            IncomingEntry::Bytes { format, data }
                if !data.is_empty() && DataTransferType::new(format).as_str() == "text/plain" =>
            {
                Some(Arc::new(TransferBytes(
                    DataTransferType::new("text/plain"),
                    Arc::clone(data),
                )) as _)
            }
            _ => None,
        })
    }

    fn resolve_html(&self) -> Option<Arc<dyn TypedData>> {
        let htmls: Vec<&str> = self
            .entries
            .iter()
            .filter_map(|entry| match entry {
                IncomingEntry::Html(html) => Some(html.as_str()),
                _ => None,
            })
            .collect();
        if !htmls.is_empty() {
            return Some(Arc::new(TransferBytes(
                DataTransferType::new("text/html"),
                htmls.join("\n").into_bytes().into(),
            )));
        }
        self.entries.iter().find_map(|entry| match entry {
            IncomingEntry::Bytes { format, data }
                if !data.is_empty() && DataTransferType::new(format).as_str() == "text/html" =>
            {
                Some(Arc::new(TransferBytes(
                    DataTransferType::new("text/html"),
                    Arc::clone(data),
                )) as _)
            }
            _ => None,
        })
    }
}

impl DataTransfer for IncomingOffer {
    fn for_each_available_type<'a>(
        &'a self,
        f: &mut dyn FnMut(&'a dyn TransferType) -> ControlFlow<()>,
    ) {
        let _ = self.types.iter().try_for_each(|dt| f(dt));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OutgoingEntry {
    FileUri { uri: String, directory: bool },
    Hyperlink(String),
    PlainText(String),
    Html(String),
    Bytes { mime: String, data: Vec<u8> },
}

fn is_valid_uri(uri: &str) -> bool {
    if uri.is_empty() || uri.contains(['\0', '\r', '\n']) {
        return false;
    }
    let Some((scheme, rest)) = uri.split_once(':') else {
        return false;
    };
    if !scheme
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        || !scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
        || rest.is_empty()
    {
        return false;
    }
    if uri.starts_with("file://") {
        return uri.len() > 7;
    }
    true
}

pub(crate) fn uri_list(data: SendData) -> Result<Vec<String>, TransferError> {
    let parse = |text: &str| {
        text.lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_owned)
            .collect()
    };
    let uris = match data {
        SendData::Uris(uris) => uris,
        SendData::String(text) => parse(&text),
        SendData::Bytes(bytes) => parse(
            std::str::from_utf8(&bytes).map_err(|error| OsError::new(line!(), file!(), error))?,
        ),
        _ => return Err(NotSupportedError::new("expected a URI list").into()),
    };
    if uris.is_empty() || uris.len() > 512 || uris.iter().any(|uri| !is_valid_uri(uri)) {
        return Err(NotSupportedError::new("OHOS requires 1 to 512 valid URIs").into());
    }
    Ok(uris)
}

fn text_payload(data: SendData) -> Result<String, TransferError> {
    let text = match data {
        SendData::String(text) => text,
        SendData::Bytes(bytes) => {
            String::from_utf8(bytes).map_err(|error| OsError::new(line!(), file!(), error))?
        }
        _ => return Err(NotSupportedError::new("expected UTF-8 text transfer data").into()),
    };
    if text.contains('\0') {
        return Err(NotSupportedError::new("OHOS text transfer must not contain NUL").into());
    }
    Ok(text)
}

fn binary_payload(data: SendData) -> Result<Vec<u8>, TransferError> {
    let bytes = match data {
        SendData::Bytes(bytes) => bytes,
        SendData::String(text) => text.into_bytes(),
        _ => return Err(NotSupportedError::new("expected binary or text transfer data").into()),
    };
    if bytes.is_empty() {
        return Err(NotSupportedError::new("OHOS binary drag entry must be non-empty").into());
    }
    Ok(bytes)
}

pub(crate) type WildcardMedia = Vec<(&'static str, Vec<u8>)>;

pub(crate) fn negotiate_wildcard_media(
    send: &dyn DataTransferSend,
    ty: &dyn TransferType,
    hint: TypeHint,
) -> Result<WildcardMedia, Option<Vec<u8>>> {
    match hint {
        TypeHint::Image {
            extension_hint: None,
        } => {
            if let Some(data) = send.data_for_type(ty) {
                let SendData::Bytes(bytes) = data else {
                    return Err(None);
                };
                if bytes.is_empty() {
                    return Err(Some(bytes));
                }
                return match sniff_image_mime(&bytes) {
                    Some(mime) => Ok(vec![(mime, bytes)]),
                    None => Err(Some(bytes)),
                };
            }
            let mut resolved = Vec::new();
            for &(concrete, mime) in FORMATS {
                if matches!(
                    concrete,
                    TypeHint::Image {
                        extension_hint: Some(_)
                    }
                ) {
                    if let Some(data) = send.data_for_type(&concrete) {
                        if let Ok(bytes) = binary_payload(data) {
                            resolved.push((mime, bytes));
                        }
                    }
                }
            }
            Ok(resolved)
        }
        TypeHint::Audio {
            extension_hint: None,
        } => {
            let mut resolved = Vec::new();
            for &(concrete, mime) in FORMATS {
                if matches!(
                    concrete,
                    TypeHint::Audio {
                        extension_hint: Some(_)
                    }
                ) {
                    if let Some(data) = send.data_for_type(&concrete) {
                        if let Ok(bytes) = binary_payload(data) {
                            resolved.push((mime, bytes));
                        }
                    }
                }
            }
            Ok(resolved)
        }
        _ => Ok(Vec::new()),
    }
}

pub(crate) fn encode_outgoing_drag_with(
    send: &dyn DataTransferSend,
    is_directory: impl Fn(&str) -> bool,
) -> Result<Vec<Vec<OutgoingEntry>>, TransferError> {
    let mut seen_slots = HashSet::new();
    let mut seen_uri_list = false;
    let mut seen_hyperlink = false;
    let mut multi_uris: Option<Vec<OutgoingEntry>> = None;
    let mut entries = Vec::new();

    for &ty in &send.available_types() {
        let custom_dt = ty.cast_ref::<DataTransferType>();
        let hint = custom_dt.map_or_else(|| ty.hint(), |dt| dt.hint());

        if custom_dt.is_some_and(|dt| dt.as_str() == "general.hyperlink") {
            if seen_hyperlink || seen_slots.contains("general.hyperlink") {
                continue;
            }
            let Some(data) = send.data_for_type(ty) else {
                continue;
            };
            let uris = uri_list(data)?;
            seen_hyperlink = true;
            if uris.len() == 1 {
                let url = uris.into_iter().next().unwrap();
                if seen_slots.insert("general.hyperlink".to_owned()) {
                    entries.push(OutgoingEntry::Hyperlink(url));
                }
            } else {
                if multi_uris.is_some() {
                    return Err(NotSupportedError::new(
                        "multiple URIs require a standalone URI list",
                    )
                    .into());
                }
                multi_uris = Some(uris.into_iter().map(OutgoingEntry::Hyperlink).collect());
            }
            continue;
        }

        if matches!(hint, Some(TypeHint::UriList))
            || custom_dt.is_some_and(|dt| dt.as_str() == "text/uri-list")
        {
            if seen_uri_list {
                continue;
            }
            let data = if custom_dt.is_none() && seen_hyperlink {
                send.data_for_type(&DataTransferType::new("text/uri-list"))
                    .or_else(|| send.data_for_type(ty))
            } else {
                send.data_for_type(ty)
            };
            let Some(data) = data else {
                continue;
            };
            let uris = uri_list(data)?;
            seen_uri_list = true;
            if uris.len() == 1 {
                let uri = uris.into_iter().next().unwrap();
                if uri.starts_with("file://") {
                    if seen_slots.insert("general.file-uri".to_owned()) {
                        let directory = is_directory(&uri);
                        let secondary = if directory {
                            "general.folder"
                        } else {
                            "general.file"
                        };
                        seen_slots.insert(secondary.to_owned());
                        entries.retain(|entry| {
                            !matches!(
                                entry,
                                OutgoingEntry::Bytes { mime, .. }
                                    if native_udmf_type(mime) == secondary
                            )
                        });
                        entries.push(OutgoingEntry::FileUri { uri, directory });
                    }
                } else if seen_slots.insert("general.hyperlink".to_owned()) {
                    entries.push(OutgoingEntry::Hyperlink(uri));
                }
            } else {
                if multi_uris.is_some() {
                    return Err(NotSupportedError::new(
                        "multiple URIs require a standalone URI list",
                    )
                    .into());
                }
                multi_uris = Some(
                    uris.into_iter()
                        .map(|uri| {
                            if uri.starts_with("file://") {
                                let directory = is_directory(&uri);
                                OutgoingEntry::FileUri { uri, directory }
                            } else {
                                OutgoingEntry::Hyperlink(uri)
                            }
                        })
                        .collect(),
                );
            }
            continue;
        }

        if matches!(hint, Some(TypeHint::Plaintext))
            || custom_dt.is_some_and(|dt| dt.as_str() == "text/plain")
        {
            if seen_slots.contains("general.plain-text") {
                continue;
            }
            let Some(data) = send.data_for_type(ty) else {
                continue;
            };
            let text = text_payload(data)?;
            seen_slots.insert("general.plain-text".to_owned());
            entries.push(OutgoingEntry::PlainText(text));
            continue;
        }

        if matches!(hint, Some(TypeHint::Html))
            || custom_dt.is_some_and(|dt| dt.as_str() == "text/html")
        {
            if seen_slots.contains("general.html") {
                continue;
            }
            let Some(data) = send.data_for_type(ty) else {
                continue;
            };
            let html = text_payload(data)?;
            seen_slots.insert("general.html".to_owned());
            entries.push(OutgoingEntry::Html(html));
            continue;
        }

        if let Some(
            hint @ (TypeHint::Image {
                extension_hint: None,
            }
            | TypeHint::Audio {
                extension_hint: None,
            }),
        ) = hint
        {
            match negotiate_wildcard_media(send, ty, hint) {
                Ok(items) => {
                    for (mime, data) in items {
                        let slot = native_udmf_type(mime).to_owned();
                        if seen_slots.insert(slot) {
                            entries.push(OutgoingEntry::Bytes {
                                mime: mime.to_owned(),
                                data,
                            });
                        }
                    }
                }
                Err(Some(_)) => {
                    return Err(NotSupportedError::new("unrecognized encoded image format").into());
                }
                Err(None) => {
                    return Err(NotSupportedError::new("expected encoded image bytes").into());
                }
            }
            continue;
        }

        if let Some(hint) = hint {
            let Some(mime) = clipboard_mime(hint) else {
                continue;
            };
            let mime = custom_dt.map_or(mime, DataTransferType::as_str);
            let slot = native_udmf_type(mime).to_owned();
            if seen_slots.contains(&slot) {
                continue;
            }
            let Some(data) = send.data_for_type(ty) else {
                continue;
            };
            let data = binary_payload(data)?;
            seen_slots.insert(slot);
            entries.push(OutgoingEntry::Bytes {
                mime: mime.to_owned(),
                data,
            });
            continue;
        }

        if let Some(dt) = custom_dt {
            let format = dt.as_str();
            if !is_valid_format(format) {
                return Err(NotSupportedError::new("invalid OHOS drag format identifier").into());
            }
            let slot = native_udmf_type(format).to_owned();
            if seen_slots.contains(&slot) {
                continue;
            }
            let Some(data) = send.data_for_type(ty) else {
                continue;
            };
            let data = binary_payload(data)?;
            seen_slots.insert(slot);
            entries.push(OutgoingEntry::Bytes {
                mime: format.to_owned(),
                data,
            });
        }
    }

    if let Some(multi) = multi_uris {
        if !entries.is_empty() {
            return Err(
                NotSupportedError::new("multiple URIs require a standalone URI list").into(),
            );
        }
        return Ok(multi.into_iter().map(|entry| vec![entry]).collect());
    }

    if entries.is_empty() {
        return Err(NotSupportedError::new("no supported OHOS drag representation").into());
    }
    if entries.len() > 512 {
        return Err(NotSupportedError::new("OHOS drag record exceeds 512 entries").into());
    }
    Ok(vec![entries])
}

pub(crate) fn file_uris(data: SendData) -> Result<Vec<String>, TransferError> {
    let parse = |text: &str| {
        text.lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_owned)
            .collect()
    };
    let uris = match data {
        SendData::Uris(uris) => uris,
        SendData::String(text) => parse(&text),
        SendData::Bytes(bytes) => parse(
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

pub(crate) fn clipboard_mime(hint: TypeHint) -> Option<&'static str> {
    FORMATS
        .iter()
        .find_map(|&(ty, mime)| (hint == ty).then_some(mime))
}
