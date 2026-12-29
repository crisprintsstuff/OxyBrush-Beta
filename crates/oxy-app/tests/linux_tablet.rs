// Exercise the vendored tablet-v2 packet handling on every CI host.
use winit::{dpi, event};
#[path = "../../../third_party/winit/src/platform_impl/linux/wayland/seat/pen_frame.rs"]
mod pen_frame;

use event::{DeviceId, ElementState::*, MouseButton::*, WindowEvent::*};
use pen_frame::PenFrame;

fn flush(pen: &mut PenFrame) -> Vec<event::WindowEvent> {
    let mut events = Vec::new();
    pen.flush(DeviceId::dummy(), 1.5, |event| events.push(event));
    events
}

#[test]
fn wayland_pen_contact_uses_the_same_frames_pressure_and_scaled_position() {
    let mut pen = PenFrame::default();
    pen.button(Left, Pressed);
    pen.position = Some((12.5, 40.0));
    pen.pressure = Some(16384);
    assert!(matches!(flush(&mut pen).as_slice(), [
        TouchpadPressure { pressure, .. },
        CursorMoved { position, .. },
        MouseInput { button: Left, state: Pressed, .. }
    ] if *pressure == 16384.0 / 65535.0 && (position.x, position.y) == (18.75, 60.0)));

    pen.position = Some((15.0, 45.0));
    pen.pressure = Some(65535);
    assert!(matches!(flush(&mut pen).as_slice(), [TouchpadPressure { pressure: 1.0, .. }, CursorMoved { .. }]));
    pen.pressure = Some(0);
    assert!(matches!(flush(&mut pen).as_slice(), [TouchpadPressure { pressure: 0.0, .. }]));
    pen.button(Left, Released);
    assert!(matches!(flush(&mut pen).as_slice(), [MouseInput { state: Released, button: Left, .. }]));
    assert!(flush(&mut pen).is_empty());
}

#[test]
fn hover_and_a_pressureless_tap_do_not_inject_zero_force_or_lose_button_edges() {
    let mut pen = PenFrame::default();
    pen.position = Some((20.0, 23.0));
    pen.pressure = Some(0);
    assert!(matches!(flush(&mut pen).as_slice(), [CursorMoved { .. }]));
    pen.button(Left, Pressed);
    pen.button(Left, Released);
    assert!(matches!(
        flush(&mut pen).as_slice(),
        [MouseInput { state: Pressed, button: Left, .. }, MouseInput { state: Released, button: Left, .. }]
    ));
}

#[test]
fn losing_proximity_releases_a_drag_and_resets_the_pen_position() {
    let mut pen = PenFrame::default();
    pen.position = Some((5.0, 7.0));
    pen.side_button(0x14b, Pressed);
    pen.side_button(0x14c, Pressed);
    pen.side_button(0x14c, Pressed);
    pen.side_button(0x999, Pressed);
    pen.button(Left, Pressed);
    assert!(matches!(
        flush(&mut pen).as_slice(),
        [
            CursorMoved { .. },
            MouseInput { button: Right, state: Pressed, .. },
            MouseInput { button: Middle, state: Pressed, .. },
            MouseInput { button: Left, state: Pressed, .. }
        ]
    ));
    pen.side_button(0x14b, Released);
    pen.leaving = true;
    assert!(matches!(
        flush(&mut pen).as_slice(),
        [
            MouseInput { button: Right, state: Released, .. },
            MouseInput { button: Middle, state: Released, .. },
            MouseInput { button: Left, state: Released, .. },
            CursorLeft { .. }
        ]
    ));
    pen.button(Left, Pressed);
    assert!(flush(&mut pen).is_empty());
    pen.position = Some((100.0, 10.0));
    assert!(matches!(
        flush(&mut pen).as_slice(),
        [CursorMoved { .. }, MouseInput { button: Left, state: Pressed, .. }]
    ));
}
