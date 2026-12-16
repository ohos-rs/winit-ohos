//! Owned drag payloads; never retain callback-scoped native pointers.
use crate::transfer::{next_id, IncomingEntry, IncomingOffer, RequestedFormat};
use openharmony_ability::{DragEntry, DragInputData, DragPhase, DragResponse};
use std::sync::Arc;
use winit_core::{
    data_transfer::{DataTransfer, DataTransferId, TransferType},
    error::{FetchError, OsError, TransferError, UnknownTransfer},
    event::WindowEvent,
    event_loop::{AsyncRequestSerial, DndAction},
    window::WindowId,
};

#[derive(Debug)]
struct Incoming {
    id: DataTransferId,
    window: WindowId,
    offer: IncomingOffer,
    dropped: bool,
    response: DragResponse,
    accepted: Option<openharmony_ability::DragOperation>,
    requests: Vec<(AsyncRequestSerial, RequestedFormat)>,
}

fn incoming_offer(drag: &DragInputData, fallback: Option<&IncomingOffer>) -> IncomingOffer {
    let entries = drag
        .records
        .iter()
        .flat_map(|record| record.entries.iter())
        .map(|entry| match entry {
            DragEntry::FileUri { uri, .. } => IncomingEntry::FileUri(uri.clone()),
            DragEntry::Hyperlink { url, .. } => IncomingEntry::Hyperlink(url.clone()),
            DragEntry::PlainText(text) => IncomingEntry::PlainText(text.clone()),
            DragEntry::Html(html) => IncomingEntry::Html(html.clone()),
            DragEntry::Bytes { format, data } => IncomingEntry::Bytes {
                format: format.clone(),
                data: Arc::from(data.as_slice()),
            },
        })
        .collect();
    IncomingOffer::with_fallback(
        drag.available_types.clone(),
        entries,
        drag.file_uris.clone(),
        fallback,
    )
}

#[derive(Debug, Default)]
pub(crate) struct DragDrop {
    incoming: Option<Incoming>,
    pending: std::collections::VecDeque<(WindowId, WindowEvent)>,
}

impl DragDrop {
    pub fn event(
        &mut self,
        window: WindowId,
        drag: &DragInputData,
        offset: dpi::PhysicalPosition<i32>,
    ) -> Vec<WindowEvent> {
        let position = dpi::PhysicalPosition::new(
            f64::from(drag.window_x) - f64::from(offset.x),
            f64::from(drag.window_y) - f64::from(offset.y),
        );
        if drag.phase == DragPhase::Enter {
            let id = next_id();
            // Only one platform drag can be active. Release abandoned payloads.
            self.incoming = Some(Incoming {
                id,
                dropped: false,
                window,
                offer: incoming_offer(drag, None),
                response: drag.response.clone(),
                accepted: None,
                requests: Vec::new(),
            });
            return vec![WindowEvent::DragEntered {
                id,
                position: Some(position),
            }];
        }
        let Some(incoming) = self
            .incoming
            .as_mut()
            .filter(|v| v.window == window && !v.dropped)
        else {
            return Vec::new();
        };
        let id = incoming.id;
        incoming.response = drag.response.clone();
        match drag.phase {
            DragPhase::Move => {
                if let Some(operation) = incoming.accepted {
                    drag.response.accept_operation(operation);
                }
                vec![WindowEvent::DragPosition {
                    id,
                    position,
                    proposed_action: incoming.accepted.map(winit_operation),
                }]
            }
            DragPhase::Drop => {
                let Some(operation) = incoming.accepted else {
                    drag.response.reject();
                    self.incoming = None;
                    return vec![WindowEvent::DragLeft { id }];
                };
                let offer = incoming_offer(drag, Some(&incoming.offer));
                let resolved = offer.has_payload().then(|| {
                    incoming
                        .requests
                        .drain(..)
                        .map(|(serial, req)| {
                            offer.resolve(&req).map(|value| {
                                (
                                    window,
                                    WindowEvent::DataTransferReceived { id, serial, value },
                                )
                            })
                        })
                        .collect::<Option<Vec<_>>>()
                });
                let Some(Some(resolved)) = resolved else {
                    drag.response.reject();
                    self.incoming = None;
                    return vec![WindowEvent::DragLeft { id }];
                };
                drag.response.accept_operation(operation);
                incoming.dropped = true;
                incoming.offer = offer;
                self.pending.extend(resolved);
                vec![WindowEvent::DragDropped {
                    id,
                    proposed_action: Some(winit_operation(operation)),
                }]
            }
            DragPhase::Leave => {
                self.incoming = None;
                vec![WindowEvent::DragLeft { id }]
            }
            DragPhase::Enter => unreachable!(),
        }
    }

    pub fn finish(&mut self, window: WindowId) {
        if self.incoming.as_ref().is_some_and(|v| v.window == window) {
            self.incoming = None;
        }
    }

    pub fn discard_window(&mut self, window: WindowId) {
        self.finish(window);
        self.pending.retain(|(w, _)| *w != window);
    }

    pub fn data(&self, id: DataTransferId) -> Result<Box<dyn DataTransfer>, UnknownTransfer> {
        self.incoming
            .as_ref()
            .filter(|v| v.id == id)
            .map(|v| Box::new(v.offer.metadata()) as _)
            .ok_or(UnknownTransfer(id))
    }

    pub fn fetch(
        &mut self,
        id: DataTransferId,
        ty: &dyn TransferType,
    ) -> Result<AsyncRequestSerial, FetchError> {
        let incoming = self
            .incoming
            .as_mut()
            .filter(|v| v.id == id)
            .ok_or(FetchError::UnknownTransfer(id))?;
        let req = RequestedFormat::from_dyn(ty).ok_or(FetchError::TransferType)?;
        if !incoming.offer.types().is_empty() && !incoming.offer.supports(&req) {
            return Err(FetchError::TransferType);
        }
        let serial = AsyncRequestSerial::get();
        // OHOS UDMF often withholds record payloads until DragPhase::Drop.
        if let Some(value) = incoming.offer.resolve(&req) {
            self.pending.push_back((
                incoming.window,
                WindowEvent::DataTransferReceived { id, serial, value },
            ));
        } else if !incoming.dropped {
            incoming.requests.push((serial, req));
        } else {
            return Err(FetchError::TransferType);
        }
        Ok(serial)
    }

    pub fn accept(
        &mut self,
        id: DataTransferId,
        actions: &[DndAction],
    ) -> Result<(), UnknownTransfer> {
        let incoming = self
            .incoming
            .as_mut()
            .filter(|v| v.id == id)
            .ok_or(UnknownTransfer(id))?;
        incoming.accepted = actions.iter().find_map(|action| match action {
            DndAction::Copy => Some(openharmony_ability::DragOperation::Copy),
            DndAction::Move => Some(openharmony_ability::DragOperation::Move),
            _ => None,
        });
        if let Some(operation) = incoming.accepted {
            incoming.response.accept_operation(operation);
        } else {
            incoming.response.reject();
        }
        Ok(())
    }

    pub fn pop_pending(&mut self) -> Option<(WindowId, WindowEvent)> {
        self.pending.pop_front()
    }
}

/// Convert OHOS provider URIs, including bundle authorities, to accessible paths.
pub fn file_path(uri: &str) -> Option<std::path::PathBuf> {
    if !uri.starts_with("file://") {
        return None;
    }
    ohos_fileuri_binding::get_path_from_uri(uri)
        .ok()
        .map(Into::into)
}

/// Encode an accessible local path for a native file drag or clipboard record.
pub fn file_uri(path: &std::path::Path) -> Option<String> {
    ohos_fileuri_binding::get_uri_from_path(path.to_str()?).ok()
}

// Native drag actions and their callbacks belong to the Ability's UI thread.
// Keep them outside Send/Sync window handles and release before surface destruction.
thread_local! {
    // OHOS uses emulated TLS; rustc 1.95 lints the macro-generated fallback.
    #[allow(clippy::missing_const_for_thread_local)]
    static OUTGOING: std::cell::RefCell<Option<Outgoing>> = const { std::cell::RefCell::new(None) };
    #[allow(clippy::missing_const_for_thread_local)]
    static POINTER: std::cell::Cell<(WindowId, i32)> = const { std::cell::Cell::new((WindowId::from_raw(0), 0)) };
}

struct Outgoing {
    id: DataTransferId,
    source: WindowId,
    session: Option<openharmony_ability::NativeDrag>,
    failed: bool,
    actions: Vec<DndAction>,
}

pub(crate) fn set_pointer(window: WindowId, pointer: Option<i32>) {
    POINTER.set((
        window,
        pointer.filter(|id| (0..=9).contains(id)).unwrap_or(0),
    ));
}

/// Start a native multi-format UDMF drag outside the input callback. Completion reports
/// the native result and selected operation; failed/cancelled drops never become success.
pub fn start_drag_with_options(
    app: &openharmony_ability::OpenHarmonyApp,
    source: WindowId,
    records: Vec<openharmony_ability::DragRecord>,
    actions: Vec<DndAction>,
    preview: Option<openharmony_ability::DragPreview>,
) -> Result<DataTransferId, TransferError> {
    let scheduler = app
        .main_thread()
        .map_err(|error| OsError::new(line!(), file!(), error.reason.clone()))?;
    if records.is_empty()
        || records.len() > 512
        || records.iter().any(|record| record.entries.is_empty())
        || app.native_window_for(source.into_raw() as i64).is_none()
    {
        return Err(OsError::new(
            line!(),
            file!(),
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Drags require 1 to 512 non-empty records and a live source window",
            ),
        )
        .into());
    }
    let id = next_id();
    OUTGOING.with_borrow_mut(|outgoing| {
        if outgoing.is_some() {
            return Err(TransferError::Os(OsError::new(
                line!(),
                file!(),
                std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "An OHOS drag is already active",
                ),
            )));
        }
        *outgoing = Some(Outgoing {
            id,
            source,
            session: None,
            failed: false,
            actions,
        });
        Ok(())
    })?;
    let (window, pointer) = POINTER.get();
    let pointer = if window == source { pointer } else { 0 };
    let app = app.clone();
    // queue_after_input still runs inside XComponent's native mouse callback.
    // StartDrag can synchronously call that callback again; a separate TSFN task
    // is required to release both the native callback and Ability handler borrows.
    let dispatched = scheduler.dispatch(move || {
        // A surface might have disappeared while the action was queued.
        if !OUTGOING.with_borrow(|outgoing| outgoing.as_ref().is_some_and(|drag| drag.id == id)) {
            return;
        }
        let session = app
            .with_xcomponent_for(
                source.into_raw() as i64,
                openharmony_ability::NativeDrag::node_handle,
            )
            .map(|node| {
                openharmony_ability::NativeDrag::start_records(
                    node,
                    pointer,
                    &records,
                    preview,
                    app.create_waker(),
                )
            });
        OUTGOING.with_borrow_mut(|outgoing| {
            if let Some(outgoing) = outgoing.as_mut().filter(|drag| drag.id == id) {
                match session {
                    Some(Ok(session)) => {
                        tracing::info!("OHOS native drag started for {source:?}");
                        outgoing.session = Some(session);
                    }
                    error => {
                        if let Some(Err(error)) = error {
                            tracing::warn!("OHOS drag: {error}");
                        }
                        outgoing.failed = true;
                    }
                }
            }
        });
        crate::frame::main_wake(&app).notify();
    });
    if let Err(error) = dispatched {
        cancel_outgoing(Some(source));
        return Err(OsError::new(line!(), file!(), error.reason.clone()).into());
    }
    Ok(id)
}

/// Start a native file drag outside the input callback. Completion reports the
/// native result and selected operation; failed/cancelled drops never become success.
pub fn start_file_drag(
    app: &openharmony_ability::OpenHarmonyApp,
    source: WindowId,
    uris: Vec<String>,
) -> Result<DataTransferId, TransferError> {
    start_file_drag_with_options(app, source, uris, vec![DndAction::Copy], None)
}

pub fn start_file_drag_with_options(
    app: &openharmony_ability::OpenHarmonyApp,
    source: WindowId,
    uris: Vec<String>,
    actions: Vec<DndAction>,
    preview: Option<openharmony_ability::DragPreview>,
) -> Result<DataTransferId, TransferError> {
    if uris.is_empty() || uris.len() > 512 || uris.iter().any(|uri| !uri.starts_with("file://")) {
        return Err(OsError::new(
            line!(),
            file!(),
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "File drags require 1 to 512 file:// URIs and a live source window",
            ),
        )
        .into());
    }
    let records = uris
        .into_iter()
        .map(|uri| {
            let directory = file_path(&uri).is_some_and(|path| path.is_dir());
            openharmony_ability::DragRecord::file_uri(uri, directory)
        })
        .collect();
    start_drag_with_options(app, source, records, actions, preview)
}

pub(crate) fn drain_outgoing() -> Option<(WindowId, WindowEvent)> {
    let outgoing = OUTGOING.with_borrow_mut(|outgoing| {
        if outgoing.as_ref().is_some_and(|drag| {
            drag.failed || drag.session.as_ref().is_some_and(|session| session.ended())
        }) {
            outgoing.take()
        } else {
            None
        }
    })?;
    let event = match outgoing
        .session
        .as_ref()
        .and_then(|session| session.result())
    {
        Some(openharmony_ability::NativeDragResult::Dropped(operation))
            if !outgoing.failed && outgoing.actions.contains(&winit_operation(operation)) =>
        {
            WindowEvent::OutgoingDragDropped {
                id: outgoing.id,
                action: Some(winit_operation(operation)),
            }
        }
        _ => WindowEvent::OutgoingDragCanceled { id: outgoing.id },
    };
    tracing::info!(
        "OHOS native drag completed for {:?}: {event:?}",
        outgoing.source
    );
    Some((outgoing.source, event))
}

pub(crate) fn cancel_outgoing(window: Option<WindowId>) {
    let old = OUTGOING.with_borrow_mut(|outgoing| {
        if outgoing
            .as_ref()
            .is_some_and(|drag| window.is_none_or(|window| drag.source == window))
        {
            outgoing.take()
        } else {
            None
        }
    });
    drop(old);
}

fn winit_operation(operation: openharmony_ability::DragOperation) -> DndAction {
    match operation {
        openharmony_ability::DragOperation::Copy => DndAction::Copy,
        openharmony_ability::DragOperation::Move => DndAction::Move,
    }
}
