//! Native pasteboard transfers. Cache metadata only, never the clipboard contents.
use std::{
    collections::HashSet,
    future::Future,
    io,
    ops::ControlFlow,
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};

use crate::{
    plugins::clipboard::{ClipboardClient, ClipboardError, ClipboardMimeContent},
    transfer::{DataTransferType, TransferBytes},
};
use winit_core::{
    data_transfer::{
        DataTransfer, DataTransferId, DataTransferSend, SendData, TransferType, TypeHint, TypedData,
    },
    error::{FetchError, NotSupportedError, OsError, TransferError},
};

fn error(err: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> OsError {
    OsError::new(line!(), file!(), io::Error::other(err))
}

// The pinned plugin performs native calls immediately on first poll. Never
// drive an executor or wait for an ArkTS callback from the UI thread.
fn native<T>(call: impl Future<Output = Result<T, ClipboardError>>) -> Result<T, OsError> {
    match pin!(call).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result.map_err(error),
        Poll::Pending => Err(error("unexpected asynchronous pasteboard operation")),
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Offer {
    pub id: DataTransferId,
    revision: u32,
    types: Vec<DataTransferType>,
}

impl Offer {
    pub fn current(&self) -> bool {
        ClipboardClient::default().revision() == Ok(self.revision)
    }

    pub fn read() -> Result<Option<Self>, TransferError> {
        let client = ClipboardClient::default();
        let revision = client.revision();
        let available = native(client.read_mime(Vec::new(), true))?.available;
        let types = crate::transfer::transfer_types(&available);
        if types.is_empty() {
            return Ok(None);
        }
        let offer = Self {
            id: crate::transfer::next_id(),
            revision: revision.map_err(error)?,
            types,
        };
        if !offer.current() {
            return Err(error("pasteboard changed while listing types").into());
        }
        Ok(Some(offer))
    }

    pub fn fetch(&self, ty: &dyn TransferType) -> Result<Arc<dyn TypedData>, FetchError> {
        if !self.current() {
            return Err(FetchError::UnknownTransfer(self.id));
        }
        let dt = self
            .types
            .iter()
            .find(|dt| dt.matches(ty) || ty.matches(*dt))
            .ok_or(FetchError::TransferType)?;
        let client = ClipboardClient::default();
        let value: Arc<dyn TypedData> = if dt.as_str() == "text/uri-list" {
            let uris = native(client.read_content())?.uris;
            if !uris.is_empty() {
                Arc::new(crate::transfer::Files(uris))
            } else {
                let item = native(client.read_mime(vec![dt.as_str().to_owned()], false))?
                    .contents
                    .pop()
                    .ok_or(FetchError::TransferType)?;
                Arc::new(TransferBytes(dt.clone(), item.data.into()))
            }
        } else {
            let item = native(client.read_mime(vec![dt.as_str().to_owned()], false))?
                .contents
                .pop()
                .ok_or(FetchError::TransferType)?;
            Arc::new(TransferBytes(dt.clone(), item.data.into()))
        };
        if !self.current() {
            return Err(FetchError::UnknownTransfer(self.id));
        }
        Ok(value)
    }
}

impl DataTransfer for Offer {
    fn for_each_available_type<'a>(
        &'a self,
        f: &mut dyn FnMut(&'a dyn TransferType) -> ControlFlow<()>,
    ) {
        let _ = self.types.iter().try_for_each(|dt| f(dt));
    }
}

pub(crate) fn write(send: &dyn DataTransferSend) -> Result<(), TransferError> {
    let client = ClipboardClient::default();
    let mut contents = Vec::new();
    let mut seen_native = HashSet::new();
    let mut uri_files: Option<Vec<String>> = None;
    let types = send.available_types();
    for &ty in &types {
        let custom_dt = ty.cast_ref::<DataTransferType>();
        let hint = custom_dt.map_or_else(|| ty.hint(), |dt| dt.hint());

        if custom_dt.is_some_and(|dt| dt.as_str() == "general.hyperlink") {
            let native_key = "general.hyperlink".to_owned();
            if seen_native.contains(&native_key) {
                continue;
            }
            let Some(data) = send.data_for_type(ty) else {
                continue;
            };
            let data = match data {
                SendData::String(s) => s.into_bytes(),
                SendData::Bytes(b) => b,
                SendData::Uris(uris) => uris.join("\r\n").into_bytes(),
                _ => continue,
            };
            seen_native.insert(native_key);
            contents.push(ClipboardMimeContent {
                mime: "general.hyperlink".into(),
                data,
            });
            continue;
        }

        if let Some(hint) = hint {
            if matches!(
                hint,
                TypeHint::Image {
                    extension_hint: None
                } | TypeHint::Audio {
                    extension_hint: None
                }
            ) {
                match crate::transfer::negotiate_wildcard_media(send, ty, hint) {
                    Ok(items) => {
                        for (mime, data) in items {
                            let native_key = crate::transfer::native_udmf_type(mime).to_owned();
                            if seen_native.insert(native_key) {
                                contents.push(ClipboardMimeContent {
                                    mime: mime.into(),
                                    data,
                                });
                            }
                        }
                    }
                    Err(Some(bytes)) if !bytes.is_empty() && types.len() == 1 => {
                        return Ok(native(client.write_encoded_image(&bytes))?);
                    }
                    Err(_) => {}
                }
                continue;
            }
            let Some(mime) = crate::transfer::clipboard_mime(hint) else {
                continue;
            };
            let mime = custom_dt.map_or(mime, DataTransferType::as_str);
            let native_key = crate::transfer::native_udmf_type(mime).to_owned();
            if seen_native.contains(&native_key) {
                continue;
            }
            let data = if hint == TypeHint::UriList
                && custom_dt.is_none()
                && seen_native.contains("general.hyperlink")
            {
                send.data_for_type(&DataTransferType::new("text/uri-list"))
                    .or_else(|| send.data_for_type(ty))
            } else {
                send.data_for_type(ty)
            };
            let Some(data) = data else {
                continue;
            };
            if hint == TypeHint::UriList {
                let files = crate::transfer::file_uris(data)?;
                seen_native.insert(native_key);
                uri_files = Some(files);
                continue;
            }
            let data = match data {
                SendData::String(s) => s.into_bytes(),
                SendData::Bytes(b) => b,
                _ => continue,
            };
            seen_native.insert(native_key);
            contents.push(ClipboardMimeContent {
                mime: mime.into(),
                data,
            });
        } else if let Some(dt) = custom_dt {
            let mime = dt.as_str();
            if !crate::transfer::is_valid_format(mime) {
                continue;
            }
            let native_key = crate::transfer::native_udmf_type(mime).to_owned();
            if seen_native.contains(&native_key) {
                continue;
            }
            let Some(data) = send.data_for_type(ty) else {
                continue;
            };
            let data = match data {
                SendData::String(s) => s.into_bytes(),
                SendData::Bytes(b) => b,
                SendData::Uris(uris) => uris.join("\r\n").into_bytes(),
                _ => continue,
            };
            seen_native.insert(native_key);
            contents.push(ClipboardMimeContent {
                mime: mime.into(),
                data,
            });
        }
    }

    if let Some(mut files) = uri_files {
        // Multiple files use separate records; other formats share one record.
        if contents.is_empty() {
            return Ok(native(client.write_uris(files))?);
        }
        if files.len() != 1 {
            return Err(
                NotSupportedError::new("multiple files require a standalone URI list").into(),
            );
        }
        contents.push(ClipboardMimeContent {
            mime: "text/uri-list".into(),
            data: files.remove(0).into_bytes(),
        });
    }

    // Passing an empty vector to write_mime would erase unrelated clipboard data.
    if contents.is_empty() {
        return Err(NotSupportedError::new("no supported OHOS clipboard representation").into());
    }
    Ok(native(client.write_mime(contents))?)
}
