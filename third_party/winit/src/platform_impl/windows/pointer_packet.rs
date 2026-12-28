// OxyBrush patch (#480). Pure packet handling so non-Windows CI can exercise
// the same conversion as the Windows Ink event loop.

/// Recover subpixel accuracy only when the driver agrees with Windows' mapped
/// screen pixel. Device coordinates start at zero even on secondary monitors.
pub(super) fn subpixel_offset(pixel: i32, himetric: i32, device: [i32; 2], display: [i32; 2]) -> f64 {
    let extent = f64::from(device[1]) - f64::from(device[0]);
    let pixels = f64::from(display[1]) - f64::from(display[0]);
    if extent <= 0.0 || pixels <= 0.0 {
        return 0.0;
    }
    let mapped = f64::from(display[0]) + f64::from(himetric) * pixels / extent;
    let offset = mapped - f64::from(pixel);
    if offset.abs() < 1.0 { offset } else { 0.0 }
}

pub(super) fn pen_pressure(reported: bool, pressure: u32) -> Option<f64> {
    (reported && pressure <= 1024).then_some(f64::from(pressure) / 1024.0)
}
