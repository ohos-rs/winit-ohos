//! XComponent metadata that the owned Ability events do not carry.
use std::cell::Cell;

use ohos_arkui_sys as sys;
use openharmony_ability::{
    arkui::{
        arkui_input_binding::{ArkUIInputEvent, UIInputAction, UIInputEvent},
        component::attribute::ArkUIAttributeBasic,
    },
    xcomponent::EventSource,
    OpenHarmonyApp, PointerInputData,
};
use winit_core::event::{DeviceEvent, DeviceId};

pub(crate) fn emulated_touch(app: &OpenHarmonyApp, id: i64, point: i32) -> bool {
    app.with_xcomponent_for(id, |node| {
        let Some(component) = node.raw().native_xcomponent() else {
            return false;
        };
        let mut source = 0;
        // SAFETY: the current component is borrowed during its input callback.
        // This API requires the triggering point ID, not the contact index.
        let result = unsafe {
            ohos_xcomponent_sys::OH_NativeXComponent_GetTouchEventSourceType(
                component.raw(),
                point,
                &mut source,
            )
        };
        result == 0 && EventSource::from(source) == EventSource::Mouse
    })
    .unwrap_or(false)
}

// ArkUI runs node receivers before Ability's global receiver, on the same
// thread. Copy only the missing values for the matching pointer snapshot.
#[derive(Clone, Copy)]
struct Motion {
    node: usize,
    timestamp: i64,
    device: i32,
    delta: (f64, f64),
}
thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static MOTION: Cell<Option<Motion>> = const { Cell::new(None) };
}

unsafe extern "C" fn observe(event: *mut sys::ArkUI_NodeEvent) {
    // SAFETY: ArkUI supplies a live event for this callback. Neither the node
    // nor the borrowed input event is dereferenced after the callback.
    if event.is_null()
        || unsafe { sys::OH_ArkUI_NodeEvent_GetEventType(event) }
            != sys::ArkUI_NodeEventType_NODE_ON_MOUSE
    {
        return;
    }
    MOTION.set(None);
    let raw = unsafe { sys::OH_ArkUI_NodeEvent_GetInputEvent(event) };
    if raw.is_null() {
        return;
    }
    let input = ArkUIInputEvent::from_raw(raw);
    if input.event_type != UIInputEvent::Mouse || input.action != UIInputAction::Move {
        return;
    }
    let delta = (
        f64::from(input.mouse_raw_delta_x()),
        f64::from(input.mouse_raw_delta_y()),
    );
    if delta != (0., 0.) && delta.0.is_finite() && delta.1.is_finite() {
        MOTION.set(Some(Motion {
            node: unsafe { sys::OH_ArkUI_NodeEvent_GetNodeHandle(event) } as usize,
            timestamp: input.event_time(),
            device: input.device_id(),
            delta,
        }));
    }
}

pub(crate) fn attach(app: &OpenHarmonyApp, id: i64) {
    app.with_xcomponent_for(id, |component| {
        // SAFETY: query the named v1 table and use the live UI node only in
        // this closure. The node owns its receivers. No Rust context is retained.
        unsafe {
            let api = sys::OH_ArkUI_QueryModuleInterfaceByName(
                sys::ArkUI_NativeAPIVariantKind_ARKUI_NATIVE_NODE,
                c"ArkUI_NativeNodeAPI_1".as_ptr(),
            )
            .cast::<sys::ArkUI_NativeNodeAPI_1>();
            let Some(api) = api.as_ref() else { return };
            if let (Some(remove), Some(add)) =
                (api.removeNodeEventReceiver, api.addNodeEventReceiver)
            {
                let node = component.raw().raw_handle();
                // Surface recreation can reuse the node. Leave Ability's mouse
                // event registration and its own receiver intact.
                remove(node, Some(observe));
                if add(node, Some(observe)) != 0 {
                    tracing::warn!("OHOS raw mouse motion unavailable");
                }
            }
        }
    });
}

pub(crate) fn take(
    app: &OpenHarmonyApp,
    id: i64,
    pointer: &PointerInputData,
) -> Option<(DeviceId, DeviceEvent)> {
    let motion = MOTION.take()?;
    if pointer.event_type != UIInputEvent::Mouse
        || motion.timestamp != pointer.timestamp
        || motion.node != app.with_xcomponent_for(id, |c| c.raw().raw_handle() as usize)?
    {
        return None;
    }
    Some((
        DeviceId::from_raw(motion.device.into()),
        DeviceEvent::PointerMotion {
            delta: motion.delta,
        },
    ))
}
