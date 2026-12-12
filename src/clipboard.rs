//! Native pasteboard transfers. Cache metadata only, never the clipboard contents.
use std::{
    fmt,
    future::Future,
    io,
    ops::ControlFlow,
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};

use crate::plugins::clipboard::{
    ClipboardBridgePlugin, ClipboardClient, ClipboardError, ClipboardMimeContent,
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
    formats: Vec<(TypeHint, &'static str)>,
}

impl Offer {
    pub fn current(&self) -> bool {
        ClipboardBridgePlugin.revision() == Ok(self.revision)
    }

    pub fn read() -> Result<Option<Self>, TransferError> {
        // Zero is a possible initial counter on an empty board.
        let revision = ClipboardBridgePlugin.revision();
        let available = native(ClipboardClient::default().read_mime(Vec::new(), true))?.available;
        if available.is_empty() {
            return Ok(None);
        }
        let offer = Self {
            id: crate::transfer::next_id(),
            revision: revision.map_err(error)?,
            formats: crate::transfer::clipboard_formats(&available),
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
        let &(hint, mime) = self
            .formats
            .iter()
            .find(|(hint, _)| ty.matches(hint))
            .ok_or(FetchError::TransferType)?;
        let client = ClipboardClient::default();
        let value: Arc<dyn TypedData> = if hint == TypeHint::UriList {
            let uris = native(client.read_content())?.uris;
            if uris.is_empty() {
                return Err(FetchError::TransferType);
            }
            Arc::new(crate::transfer::Files(uris))
        } else {
            let item = native(client.read_mime(vec![mime.into()], false))?
                .contents
                .pop()
                .ok_or(FetchError::TransferType)?;
            Arc::new(Value(hint, item.data.into()))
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
        let _ = self.formats.iter().try_for_each(|(hint, _)| f(hint));
    }
}

struct Value(TypeHint, Arc<[u8]>);

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Clipboard").field(&self.0).finish()
    }
}

impl TypedData for Value {
    fn type_(&self) -> &dyn TransferType {
        &self.0
    }
    fn try_read(&self) -> Option<Box<dyn io::BufRead>> {
        Some(Box::new(io::Cursor::new(self.1.clone())))
    }
    fn try_as_bytes(&self) -> io::Result<Vec<u8>> {
        Ok(self.1.to_vec())
    }
    fn try_as_string(&self) -> io::Result<String> {
        if matches!(self.0, TypeHint::Image { .. } | TypeHint::Audio { .. }) {
            return Err(io::Error::other("binary clipboard data"));
        }
        String::from_utf8(self.1.to_vec())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
    fn try_as_uris(&self) -> io::Result<Vec<String>> {
        Err(io::Error::other("not a URI list"))
    }
}

pub(crate) fn write(send: &dyn DataTransferSend) -> Result<(), TransferError> {
    let client = ClipboardClient::default();
    let mut contents = Vec::new();
    let types = send.available_types();
    for &ty in &types {
        let Some(hint) = ty.hint() else { continue };
        if types.len() == 1
            && matches!(
                hint,
                TypeHint::Image {
                    extension_hint: None
                }
            )
        {
            if let Some(SendData::Bytes(bytes)) = send.data_for_type(ty) {
                return Ok(native(client.write_encoded_image(&bytes))?);
            }
            continue;
        }
        let Some(mime) = crate::transfer::clipboard_mime(hint) else {
            continue;
        };
        let Some(data) = send.data_for_type(ty) else {
            continue;
        };
        let data = if hint == TypeHint::UriList {
            let mut files = crate::transfer::file_uris(data)?;
            // Multiple files use separate records, other formats share one record.
            if types.len() == 1 {
                return Ok(native(client.write_uris(files))?);
            }
            if files.len() != 1 {
                return Err(
                    NotSupportedError::new("multiple files require a standalone URI list").into(),
                );
            }
            files.remove(0).into_bytes()
        } else {
            match data {
                SendData::String(s) => s.into_bytes(),
                SendData::Bytes(b) => b,
                _ => continue,
            }
        };
        contents.push(ClipboardMimeContent {
            mime: mime.into(),
            data,
        });
    }
    // Passing an empty vector to write_mime would erase unrelated clipboard data.
    if contents.is_empty() {
        return Err(NotSupportedError::new("no supported OHOS clipboard representation").into());
    }
    Ok(native(client.write_mime(contents))?)
}
