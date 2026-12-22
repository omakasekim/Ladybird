//! WCAG 2.x relative luminance and contrast ratio, on sRGB-encoded channels in `0.0..=1.0`.
//! One copy for the GUI theme (selection text, chrome colours) and `lb theme` (import checks).

/// The sRGB transfer function, encoded to linear light.
///
/// ```
/// assert_eq!(lb_common::contrast::srgb_to_linear(0.0), 0.0);
/// assert_eq!(lb_common::contrast::srgb_to_linear(1.0), 1.0);
/// ```
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Relative luminance of an sRGB colour (BT.709 weights), 0..=1.
///
/// ```
/// use lb_common::contrast::luminance;
/// assert_eq!(luminance(0.0, 0.0, 0.0), 0.0);
/// assert!((luminance(1.0, 1.0, 1.0) - 1.0).abs() < 1e-6);
/// ```
pub fn luminance(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * srgb_to_linear(r) + 0.7152 * srgb_to_linear(g) + 0.0722 * srgb_to_linear(b)
}

/// Contrast ratio of two relative luminances, 1..=21 (order does not matter).
///
/// ```
/// use lb_common::contrast::ratio;
/// assert!((ratio(1.0, 0.0) - 21.0).abs() < 1e-4);
/// assert_eq!(ratio(0.0, 1.0), ratio(1.0, 0.0));
/// assert_eq!(ratio(0.5, 0.5), 1.0);
/// ```
pub fn ratio(a: f32, b: f32) -> f32 {
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_wcag_reference_values() {
        // #777777 on white is the classic 4.48:1.
        let g = luminance(
            0x77 as f32 / 255.0,
            0x77 as f32 / 255.0,
            0x77 as f32 / 255.0,
        );
        assert!((ratio(g, 1.0) - 4.48).abs() < 0.01);
        assert!((srgb_to_linear(128.0 / 255.0) - 0.215_860_5).abs() < 1e-5);
    }
}
