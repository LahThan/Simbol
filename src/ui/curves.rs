//! Pure geometry for the animated seek wave and the smoothed graphs.

use windows::Foundation::Numerics::Vector2;

/// Points of a sine wave from `x0` to `x1` around `cy`, shifted by `phase`
/// (radians) so it can travel. The swing eases to zero over the last
/// `taper` DIPs so the wave meets the thumb on the centre line.
pub fn wave_points(x0: f32, x1: f32, cy: f32, amp: f32, wavelength: f32, phase: f32, taper: f32) -> Vec<Vector2> {
    const STEP: f32 = 1.5;
    if x1 <= x0 {
        return Vec::new();
    }
    let n = ((x1 - x0) / STEP).ceil() as usize;
    let k = std::f32::consts::TAU / wavelength.max(1.0);
    (0..=n)
        .map(|i| {
            let x = (x0 + i as f32 * STEP).min(x1);
            let t = ((x1 - x) / taper.max(f32::EPSILON)).clamp(0.0, 1.0);
            let ease = t * t * (3.0 - 2.0 * t);
            let y = if amp == 0.0 { cy } else { cy - amp * ease * ((x - x0) * k - phase).sin() };
            Vector2 { x, y }
        })
        .collect()
}

/// A Catmull-Rom curve through `values` (0..=1), sampled `per_seg` times
/// between neighbours. Passes through every value; stays within 0..=1.
pub fn smooth(values: &[f32], per_seg: usize) -> Vec<f32> {
    if values.len() < 2 || per_seg < 2 {
        return values.to_vec();
    }
    let at = |i: isize| values[i.clamp(0, values.len() as isize - 1) as usize];
    let mut out = Vec::with_capacity((values.len() - 1) * per_seg + 1);
    for i in 0..values.len() as isize - 1 {
        let (p0, p1, p2, p3) = (at(i - 1), at(i), at(i + 1), at(i + 2));
        for j in 0..per_seg {
            let t = j as f32 / per_seg as f32;
            let (t2, t3) = (t * t, t * t * t);
            let v = 0.5
                * (2.0 * p1
                    + (p2 - p0) * t
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                    + (3.0 * p1 - p0 - 3.0 * p2 + p3) * t3);
            out.push(v.clamp(0.0, 1.0));
        }
    }
    out.push(values[values.len() - 1]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_moves_with_phase() {
        let a = wave_points(0.0, 100.0, 10.0, 3.0, 20.0, 0.0, 8.0);
        let b = wave_points(0.0, 100.0, 10.0, 3.0, 20.0, 1.0, 8.0);
        assert_eq!(a.len(), b.len());
        assert!(a.iter().zip(&b).any(|(p, q)| (p.y - q.y).abs() > 0.5));
    }

    #[test]
    fn wave_meets_centre_line_at_the_thumb() {
        for phase in [0.0, 0.7, 2.0, 4.5] {
            let pts = wave_points(0.0, 100.0, 10.0, 3.0, 20.0, phase, 8.0);
            let last = pts.last().unwrap();
            assert_eq!(last.x, 100.0);
            assert!((last.y - 10.0).abs() < 1e-3, "phase {phase}: {}", last.y);
        }
    }

    #[test]
    fn flat_wave_when_amplitude_is_zero() {
        assert!(wave_points(0.0, 50.0, 7.0, 0.0, 20.0, 1.3, 8.0).iter().all(|p| p.y == 7.0));
    }

    #[test]
    fn smooth_passes_through_every_value() {
        let v = [0.1, 0.9, 0.2, 0.5];
        let s = smooth(&v, 4);
        assert_eq!(s.len(), 3 * 4 + 1);
        for (i, x) in v.iter().enumerate() {
            assert!((s[i * 4] - x).abs() < 1e-5);
        }
    }

    #[test]
    fn smooth_stays_in_range() {
        let s = smooth(&[0.0, 1.0, 0.0, 1.0, 0.0], 8);
        assert!(s.iter().all(|x| (0.0..=1.0).contains(x)));
    }

    #[test]
    fn smooth_of_short_input_is_unchanged() {
        assert_eq!(smooth(&[0.4], 4), vec![0.4]);
        assert!(smooth(&[], 4).is_empty());
    }
}
