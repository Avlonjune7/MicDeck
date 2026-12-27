// The shape remains legible without color at 16 px.
pub const BLUE: [u8; 3] = [22, 93, 201];
pub const GREEN: [u8; 3] = [0, 134, 81];
pub const RED: [u8; 3] = [201, 44, 58];

pub fn pixels(n: usize, color: [u8; 3], mark: bool) -> Vec<u8> {
    let mut buf = Vec::with_capacity(n * n * 4);
    for row in 0..n {
        for col in 0..n {
            let mut alpha: u32 = 0;
            let mut white = 0;
            for i in 0..16 {
                let x = ((4 * col + i % 4) as f32 + 0.5) * 8. / n as f32 - 16.;
                let y = ((4 * row + i / 4) as f32 + 0.5) * 8. / n as f32 - 16.;
                if x.hypot(y) > 15.8 {
                    continue;
                }
                alpha += 1;
                let r = x.hypot(y.max(0.));
                let mic = x.hypot(y - y.clamp(-7., 0.)) < 3.6
                    || ((5.8..8.3).contains(&r) && y >= -2.)
                    || (x.abs() < 1.2 && (7.0..11.0).contains(&y))
                    || (x.abs() < 4.6 && (9.6..11.3).contains(&y));
                let ink = if mark && color == RED {
                    (x.abs() - y.abs()).abs() < 2.6 && x.abs() + y.abs() < 16.
                } else if mark && color == BLUE && (x + y).abs() < 4.5 {
                    (x + y).abs() < 1.75 && (x - y).abs() < 20.
                } else {
                    mic
                };
                white += u32::from(ink);
            }
            for c in color {
                buf.push(((u32::from(c) * (alpha - white) + 255 * white) / alpha.max(1)) as u8);
            }
            buf.push((255 * alpha / 16) as u8);
        }
    }
    buf
}
