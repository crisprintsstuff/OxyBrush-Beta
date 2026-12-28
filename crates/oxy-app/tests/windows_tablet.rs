// Run the vendored Windows packet math on every CI host.
#[path = "../../../third_party/winit/src/platform_impl/windows/pointer_packet.rs"]
mod pointer_packet;

use pointer_packet::{pen_pressure, subpixel_offset};

#[test]
fn tablet_mapping_falls_back_to_the_os_pixel_for_unknown_or_inconsistent_devices() {
    assert_eq!(subpixel_offset(200, 0, [0, 0], [0, 0]), 0.0);
    assert_eq!(subpixel_offset(200, 400, [0, 1000], [20, 20]), 0.0);
    assert_eq!(subpixel_offset(200, 400, [1000, 0], [0, 500]), 0.0);
    assert_eq!(subpixel_offset(200, 400, [0, 1000], [1920, 2420]), 0.0);
    assert_eq!(subpixel_offset(200, 0, [0, 1000], [0, 500]), 0.0);
    assert_eq!(subpixel_offset(200, 401, [0, 1000], [0, 500]), 0.5);
    assert_eq!(subpixel_offset(-300, 401, [0, 1000], [-500, 0]), 0.5);
    assert_eq!(subpixel_offset(-299, 401, [0, 1000], [-500, 0]), -0.5);
}

#[test]
fn tablet_missing_pressure_is_distinct_from_a_measured_zero() {
    assert_eq!(pen_pressure(false, 0), None);
    assert_eq!(pen_pressure(false, 512), None);
    assert_eq!(pen_pressure(true, 0), Some(0.0));
    assert_eq!(pen_pressure(true, 128), Some(0.125));
    assert_eq!(pen_pressure(true, 1024), Some(1.0));
    assert_eq!(pen_pressure(true, 1025), None);
}
