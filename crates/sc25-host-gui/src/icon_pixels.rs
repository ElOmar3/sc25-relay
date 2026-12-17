/// Renders the geometric SC25 Host icon (copper hexagon + bridge node on Carbon OLED `#08090B`)
/// into a tightly packed RGBA8 buffer of `size * size * 4` bytes.
#[allow(dead_code)]
pub fn render_icon_rgba(size: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (size as usize) * (size as usize) * 4];
    let s = size as f32;
    let half = s * 0.5;
    let radius = s * 0.21;

    for y in 0..size {
        for x in 0..size {
            let fx = (x as f32) + 0.5;
            let fy = (y as f32) + 0.5;

            // Signed distance to rounded square background.
            let qx = (fx - half).abs() - (half - radius - 1.0);
            let qy = (fy - half).abs() - (half - radius - 1.0);
            let outside = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - radius;

            if outside > 0.75 {
                continue;
            }

            let alpha_bg = ((0.75 - outside).clamp(0.0, 1.0) * 255.0) as u8;

            // Base Carbon OLED fill (#08090B) with subtle 1.5px border (#22262E).
            let mut r: f32 = 0x08 as f32;
            let mut g: f32 = 0x09 as f32;
            let mut b: f32 = 0x0B as f32;

            let border_w = (s * 0.045).max(1.2);
            if outside > -border_w {
                r = 0x22 as f32;
                g = 0x26 as f32;
                b = 0x2E as f32;
            }

            // Normalized coordinates centered in [-1.0, 1.0].
            let nx = (fx - half) / (s * 0.5);
            let ny = (fy - half) / (s * 0.5);

            // Outer copper hexagon (pointy-top): max(|x|*sqrt(3)/2 + |y|*0.5, |y|).
            let ax = nx.abs();
            let ay = ny.abs();
            let hex_d = (ax * 0.866_025_4 + ay * 0.5).max(ax);

            // Copper ring (outer 0.58, inner 0.34).
            let outer_edge = hex_d - 0.58;
            let inner_edge = 0.34 - hex_d;
            let ring_d = outer_edge.max(inner_edge);

            let aa = 2.0 / s;
            if ring_d < aa {
                let cov = ((aa - ring_d) / (2.0 * aa)).clamp(0.0, 1.0);
                // Top facet highlight (#EB9E58), body copper (#E08E45), bottom shade (#B86B2B).
                let (cr, cg, cb) = if ny < -0.10 {
                    (0xEB as f32, 0x9E as f32, 0x58 as f32)
                } else if ny > 0.20 {
                    (0xC2 as f32, 0x73 as f32, 0x30 as f32)
                } else {
                    (0xE0 as f32, 0x8E as f32, 0x45 as f32)
                };
                r = r * (1.0 - cov) + cr * cov;
                g = g * (1.0 - cov) + cg * cov;
                b = b * (1.0 - cov) + cb * cov;
            }

            // Inner glowing live-status diamond / node (#34D399 green core or bright copper core).
            // Use bright copper core (#F1B072) so the brand icon stays purely Carbon + Copper.
            let core_d = nx.hypot(ny) - 0.16;
            if core_d < aa {
                let cov = ((aa - core_d) / (2.0 * aa)).clamp(0.0, 1.0);
                r = r * (1.0 - cov) + (0xF1 as f32) * cov;
                g = g * (1.0 - cov) + (0xB0 as f32) * cov;
                b = b * (1.0 - cov) + (0x72 as f32) * cov;
            }

            let idx = ((y as usize) * (size as usize) + (x as usize)) * 4;
            pixels[idx] = r.round().clamp(0.0, 255.0) as u8;
            pixels[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            pixels[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            pixels[idx + 3] = alpha_bg;
        }
    }

    pixels
}
