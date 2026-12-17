use eframe::egui::IconData;

use crate::icon_pixels::render_icon_rgba;

/// Builds the 64×64 RGBA window/taskbar icon embedded in the binary.
pub fn window_icon_data() -> IconData {
    const SIZE: u32 = 64;
    IconData {
        rgba: render_icon_rgba(SIZE),
        width: SIZE,
        height: SIZE,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_has_expected_dimensions_and_visible_copper_pixels() {
        let icon = window_icon_data();
        assert_eq!(icon.width, 64);
        assert_eq!(icon.height, 64);
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);

        let copper_pixels = icon
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] >= 0xC0 && px[1] >= 0x70 && px[3] == 255)
            .count();
        assert!(
            copper_pixels > 200,
            "expected geometric copper emblem pixels, found {copper_pixels}"
        );
    }
}
