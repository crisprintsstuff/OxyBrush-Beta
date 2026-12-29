//! OxyBrush: one tablet-v2 tool. Down, pressure and motion may arrive in
//! any order within a frame. Deliver the sample before its button edges.
use crate::dpi::LogicalPosition;
use crate::event::{DeviceId, ElementState, MouseButton, WindowEvent};

#[derive(Default)]
pub(super) struct PenFrame {
    pub position: Option<(f64, f64)>,
    pub pressure: Option<u32>,
    pub leaving: bool,
    buttons: Vec<(MouseButton, ElementState)>,
    held: Vec<MouseButton>,
    positioned: bool,
}

impl PenFrame {
    pub fn button(&mut self, button: MouseButton, state: ElementState) {
        self.buttons.push((button, state));
    }

    pub fn side_button(&mut self, code: u32, state: ElementState) {
        // Linux input-event-codes.h: BTN_STYLUS / BTN_STYLUS2. Some
        // drivers expose the corresponding mouse button codes instead.
        match code {
            0x14b | 0x111 => self.button(MouseButton::Right, state),
            0x14c | 0x112 => self.button(MouseButton::Middle, state),
            _ => (),
        }
    }

    pub fn flush(&mut self, device_id: DeviceId, scale: f64, mut emit: impl FnMut(WindowEvent)) {
        // Wait for the tool's coordinates, rather than using a stale mouse
        // location if proximity and position arrive in different frames.
        if !self.positioned && self.position.is_none() {
            if self.leaving {
                emit(WindowEvent::CursorLeft { device_id });
                *self = Self::default();
            }
            return;
        }
        // Never let a zero-pressure hover suppress the next mouse stroke.
        let in_contact = self.held.contains(&MouseButton::Left)
            || self.buttons.contains(&(MouseButton::Left, ElementState::Pressed));
        if let Some(raw) = self.pressure.take().filter(|_| in_contact) {
            let pressure = raw.min(65535) as f32 / 65535.0;
            emit(WindowEvent::TouchpadPressure { device_id, pressure, stage: 0 });
        }
        if let Some(pos) = self.position.take() {
            let position = LogicalPosition::<f64>::from(pos).to_physical(scale);
            emit(WindowEvent::CursorMoved { device_id, position });
            self.positioned = true;
        }
        for (button, state) in self.buttons.drain(..) {
            let held = self.held.contains(&button);
            match state {
                ElementState::Pressed if !held => self.held.push(button),
                ElementState::Released if held => self.held.retain(|b| *b != button),
                _ => continue,
            }
            emit(WindowEvent::MouseInput { device_id, button, state });
        }
        if self.leaving {
            for button in self.held.drain(..) {
                emit(WindowEvent::MouseInput { device_id, button, state: ElementState::Released });
            }
            emit(WindowEvent::CursorLeft { device_id });
            *self = Self::default();
        }
    }
}
