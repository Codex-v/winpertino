//! Pure dock maths: no Windows calls, so it can be tested.
pub const BASE: f32 = 48.0;
pub const MAX: f32 = 84.0;
pub const GAP: f32 = 10.0;
pub const PAD: f32 = 12.0;
const REACH: f32 = 150.0;

/// `life` is how far each icon has grown in (0..1), so apps appear and leave smoothly.
pub fn bar_width(life: &[f32]) -> f32 {
    life.iter().map(|l| l * (BASE + GAP)).sum::<f32>() - GAP + 2.0 * PAD
}

/// Left edge and size of every icon, plus the bar's left and right edges.
/// Coordinates are relative to the resting bar. `t` is how far magnification has eased in (0..1).
/// The layout is shifted so the point under the cursor never slides away from it.
pub fn magnify(life: &[f32], cursor: f32, t: f32) -> (Vec<(f32, f32)>, f32, f32) {
    let cursor = cursor.clamp(0.0, bar_width(life).max(0.0));
    let (mut rest, mut x) = (PAD, PAD);
    let mut under = cursor; // where the cursor's resting point lands once magnified
    let mut icons = Vec::with_capacity(life.len());
    for l in life {
        let base = BASE * l;
        let d = ((rest + base / 2.0 - cursor).abs() / REACH).min(1.0);
        let size = base + (MAX - BASE) * l * (d * std::f32::consts::FRAC_PI_2).cos().powi(2) * t;
        if cursor >= rest && base > 0.0 {
            let inside = (cursor - rest).min(base);
            under = x + inside * size / base + (cursor - rest - inside);
        }
        icons.push((x, size));
        x += size + GAP * l;
        rest += base + GAP * l;
    }
    let shift = cursor - under;
    icons.iter_mut().for_each(|p| p.0 += shift);
    (icons, shift, x - GAP + PAD + shift)
}

/// Height of the bounce after `s` seconds; lands every half second.
pub fn bounce(s: f32) -> f32 {
    (s * std::f32::consts::TAU).sin().abs() * 24.0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resting_layout_is_unmagnified() {
        let life = [1.0; 5];
        let (icons, l, r) = magnify(&life, 100.0, 0.0);
        assert!(icons.iter().all(|i| (i.1 - BASE).abs() < 1e-3));
        assert!(l.abs() < 1e-3 && (r - bar_width(&life)).abs() < 1e-3);
    }
    #[test]
    fn icon_under_cursor_is_largest_and_stays_there() {
        for i in 0..8 {
            let c = PAD + i as f32 * (BASE + GAP) + BASE / 2.0;
            let (icons, _, _) = magnify(&[1.0; 8], c, 1.0);
            assert!((icons[i].1 - MAX).abs() < 1e-3);
            assert!((icons[i].0 + icons[i].1 / 2.0 - c).abs() < 1e-2);
        }
    }
    #[test]
    fn icons_never_overlap_and_bounce_lands() {
        let (icons, _, _) = magnify(&[1.0; 8], 200.0, 1.0);
        assert!(icons.windows(2).all(|w| w[1].0 - w[0].0 - w[0].1 > GAP - 0.01));
        assert!(bounce(0.5) < 0.1 && bounce(0.25) > 10.0);
    }
    #[test]
    fn leaving_icon_takes_no_space() {
        let (icons, l, r) = magnify(&[1.0, 0.0, 1.0], 30.0, 1.0);
        assert!(icons[1].1 == 0.0 && icons.iter().all(|i| i.0.is_finite()));
        assert!((r - l).is_finite() && (bar_width(&[1.0, 0.0, 1.0]) - bar_width(&[1.0; 2])).abs() < 1e-3);
    }
}
