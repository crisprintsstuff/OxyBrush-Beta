//! OxyBrush: tablet-v2 tools are independent of wl_pointer and wl_touch.
//! Use the existing mouse + pressure path so pens can operate panels too.
use std::sync::Mutex;

use sctk::globals::GlobalData;
use sctk::reexports::client::globals::GlobalList;
use sctk::reexports::client::protocol::wl_surface::WlSurface;
use sctk::reexports::client::{delegate_noop, event_created_child, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use sctk::reexports::protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::Shape, wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use sctk::reexports::protocols::wp::tablet::zv2::client::{
    zwp_tablet_manager_v2::ZwpTabletManagerV2,
    zwp_tablet_pad_group_v2::{self as group, ZwpTabletPadGroupV2},
    zwp_tablet_pad_ring_v2::ZwpTabletPadRingV2,
    zwp_tablet_pad_strip_v2::ZwpTabletPadStripV2,
    zwp_tablet_pad_v2::{self as pad, ZwpTabletPadV2},
    zwp_tablet_seat_v2::{self as seat, ZwpTabletSeatV2},
    zwp_tablet_tool_v2::{ButtonState, Event, ZwpTabletToolV2},
    zwp_tablet_v2::{self as tablet, ZwpTabletV2},
};
use sctk::registry::{ProvidesRegistryState, RegistryHandler};

use super::pen_frame::PenFrame;
use crate::event::{DeviceId, ElementState, MouseButton, WindowEvent};
use crate::platform_impl::wayland::{self, state::WinitState};

pub struct TabletManager {
    pub(super) tablets: Option<ZwpTabletManagerV2>,
    cursors: Option<WpCursorShapeManagerV1>,
}

impl TabletManager {
    pub fn new(globals: &GlobalList, qh: &QueueHandle<WinitState>) -> Self {
        // Version 1 of tablet-v2 covers tools and pads, without v2's dial objects.
        let tablets = globals.bind(qh, 1..=1, ()).ok();
        let cursors = tablets.as_ref().and_then(|_| globals.bind(qh, 1..=1, GlobalData).ok());
        Self { tablets, cursors }
    }
}

// Some compositors only advertise the protocol once the first pen appears.
impl RegistryHandler<WinitState> for TabletManager {
    fn new_global(
        state: &mut WinitState,
        _: &Connection,
        qh: &QueueHandle<WinitState>,
        name: u32,
        interface: &str,
        _: u32,
    ) {
        if interface != ZwpTabletManagerV2::interface().name || state.tablet_manager.tablets.is_some() {
            return;
        }
        let Ok(manager) = state.registry().bind_specific::<ZwpTabletManagerV2, _, _>(qh, name, 1..=1, ()) else {
            return;
        };
        for seat in state.seat_state.seats() {
            if let Some(data) = state.seats.get_mut(&seat.id()) {
                data.tablet = Some(manager.get_tablet_seat(&seat, qh, ()));
            }
        }
        state.tablet_manager.cursors = state.registry().bind_one(qh, 1..=1, GlobalData).ok();
        state.tablet_manager.tablets = Some(manager);
    }
}

delegate_noop!(WinitState: ZwpTabletManagerV2);

impl Dispatch<ZwpTabletSeatV2, ()> for WinitState {
    fn event(_: &mut Self, _: &ZwpTabletSeatV2, _: seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}

    event_created_child!(WinitState, ZwpTabletSeatV2, [
        seat::EVT_TABLET_ADDED_OPCODE => (ZwpTabletV2, ()),
        seat::EVT_TOOL_ADDED_OPCODE => (ZwpTabletToolV2, Mutex::new(Tool::default())),
        seat::EVT_PAD_ADDED_OPCODE => (ZwpTabletPadV2, ())
    ]);
}

#[derive(Default)]
struct Tool {
    surface: Option<WlSurface>,
    frame: PenFrame,
}

impl Tool {
    fn flush(&mut self, state: &mut WinitState, id: DeviceId) {
        let Some(surface) = self.surface.as_ref() else { return };
        let window_id = wayland::make_wid(surface);
        let Some(window) = state.windows.get_mut().get(&window_id) else {
            *self = Self::default();
            return;
        };
        let scale = window.lock().unwrap().scale_factor();
        if self.frame.leaving {
            self.surface = None;
        }
        self.frame.flush(id, scale, |event| state.events_sink.push_window_event(event, window_id));
    }
}

impl Dispatch<ZwpTabletToolV2, Mutex<Tool>> for WinitState {
    fn event(
        state: &mut Self,
        tool: &ZwpTabletToolV2,
        event: Event,
        data: &Mutex<Tool>,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let mut pen = data.lock().unwrap();
        let device_id = DeviceId(crate::platform_impl::DeviceId::Wayland(wayland::DeviceId));
        match event {
            Event::ProximityIn { surface, serial, .. } => {
                if pen.surface.is_some() {
                    pen.frame.leaving = true;
                    pen.flush(state, device_id);
                }
                let window_id = wayland::make_wid(&surface);
                if state.windows.get_mut().contains_key(&window_id) {
                    pen.surface = Some(surface);
                    if let Some(manager) = &state.tablet_manager.cursors {
                        let cursor = manager.get_tablet_tool_v2(tool, qh, GlobalData);
                        cursor.set_shape(serial, Shape::Default);
                        cursor.destroy();
                    }
                    state.events_sink.push_window_event(WindowEvent::CursorEntered { device_id }, window_id);
                }
            }
            Event::Removed => {
                pen.frame.leaving = true;
                pen.flush(state, device_id);
                tool.destroy();
            }
            _ if pen.surface.is_none() => (),
            Event::Down { .. } => pen.frame.button(MouseButton::Left, ElementState::Pressed),
            Event::Up => pen.frame.button(MouseButton::Left, ElementState::Released),
            Event::Motion { x, y } => pen.frame.position = Some((x, y)),
            Event::Pressure { pressure } => pen.frame.pressure = Some(pressure),
            Event::Button { button, state: WEnum::Value(value), .. } => {
                let edge = match value {
                    ButtonState::Pressed => ElementState::Pressed,
                    ButtonState::Released => ElementState::Released,
                    _ => return,
                };
                pen.frame.side_button(button, edge);
            }
            Event::ProximityOut => pen.frame.leaving = true,
            Event::Frame { .. } => pen.flush(state, device_id),
            _ => (),
        }
    }
}

// A tablet can advertise a pad alongside the pen. Register all child
// interfaces even though the app leaves pad shortcuts to the driver.
impl Dispatch<ZwpTabletV2, ()> for WinitState {
    fn event(_: &mut Self, device: &ZwpTabletV2, event: tablet::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let tablet::Event::Removed = event {
            device.destroy();
        }
    }
}

impl Dispatch<ZwpTabletPadV2, ()> for WinitState {
    fn event(_: &mut Self, device: &ZwpTabletPadV2, event: pad::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let pad::Event::Removed = event {
            device.destroy();
        }
    }

    event_created_child!(WinitState, ZwpTabletPadV2, [
        pad::EVT_GROUP_OPCODE => (ZwpTabletPadGroupV2, ())
    ]);
}

impl Dispatch<ZwpTabletPadGroupV2, ()> for WinitState {
    fn event(
        _: &mut Self,
        device: &ZwpTabletPadGroupV2,
        event: group::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            group::Event::Ring { ring } => ring.destroy(),
            group::Event::Strip { strip } => strip.destroy(),
            group::Event::Done => device.destroy(),
            _ => (),
        }
    }

    event_created_child!(WinitState, ZwpTabletPadGroupV2, [
        group::EVT_RING_OPCODE => (ZwpTabletPadRingV2, ()),
        group::EVT_STRIP_OPCODE => (ZwpTabletPadStripV2, ())
    ]);
}

delegate_noop!(WinitState: ignore ZwpTabletPadRingV2);
delegate_noop!(WinitState: ignore ZwpTabletPadStripV2);
