//! Rounded-rectangle coverage shared by firmware and sim.
//!
//! Material You styling uses large corner radii everywhere, but the
//! panel is a plain RGB565 framebuffer: no GPU, no animation.  This
//! module is the single source of truth for *which* pixels a rounded
//! rect covers and with what alpha, so firmware (RGB565 blend) and
//! sim (RGB888 blend) render identical shapes.  Edge pixels get
//! partial alpha from a signed-distance estimate (1px transition),
//! which keeps corners from looking jagged without supersampling.
//!
//! Coordinates are pixel indices relative to the rect's top-left;
//! `w`/`h`/`radius` are pixels.  Radius is clamped to half the
//! smaller side, so `radius >= h / 2` gives a pill.

/// Signed distance to the rounded-rect boundary in half-pixels
/// (negative inside), clamped to `-3..=1` (`-3` = deeper).  Computed in doubled
/// coordinates so pixel centers are integers.
///
/// The two alpha formulas below only distinguish d2 values
/// -2/-1/0/>=1 (fill: 255/255/128/0, stroke: 127/255/127/0),
/// so the exact distance is never needed: `d2 <= t` is decided
/// by squaring the threshold instead of a square root
/// (`isqrt(Q) <= m` iff `Q < (m+1)^2` for `m >= 0`).  The old
/// binary-search isqrt cost ~31 multiply iterations per corner
/// pixel and was the largest single cost of a page transition
/// on device (home screen: ~20k corner pixels per frame).
/// Results are pixel-identical to the exact-distance version;
/// the exhaustive equivalence test below pins that.
fn signed_distance2_clamped(x: i32, y: i32, w: i32, h: i32, radius: i32) -> i32 {
    let r = radius.clamp(0, w.min(h) / 2);
    // Doubled pixel-center position and doubled half extents.
    let px = 2 * x + 1;
    let py = 2 * y + 1;
    let qx = (px - w).abs() - (w - 2 * r);
    let qy = (py - h).abs() - (h - 2 * r);
    let ox = i64::from(qx.max(0));
    let oy = i64::from(qy.max(0));
    let q = ox * ox + oy * oy;
    let inside = qx.max(qy).min(0);
    // d2 = isqrt(q) + inside - 2r; d2 <= t iff isqrt(q) <= m.
    for t in [-3, -2, -1, 0] {
        let m = i64::from(2 * r - inside + t);
        if m >= 0 && q < (m + 1) * (m + 1) {
            return t;
        }
    }
    1
}

/// Fill coverage alpha (0..=255) of pixel `(x, y)` for a rounded
/// rect of `w`×`h` with corner `radius`.
pub fn rounded_fill_alpha(x: i32, y: i32, w: i32, h: i32, radius: i32) -> u16 {
    if w <= 0 || h <= 0 || x < 0 || y < 0 || x >= w || y >= h {
        return 0;
    }
    if radius <= 0 {
        return 255;
    }
    let d2 = signed_distance2_clamped(x, y, w, h, radius);
    // alpha = clamp(0.5 - d_px) * 255, d_px = d2 / 2.
    (128 - 128 * d2).clamp(0, 255) as u16
}

/// Stroke coverage alpha for a 1px outline just inside the rounded
/// rect boundary (same geometry as [`rounded_fill_alpha`]).
pub fn rounded_stroke_alpha(x: i32, y: i32, w: i32, h: i32, radius: i32) -> u16 {
    if w <= 0 || h <= 0 || x < 0 || y < 0 || x >= w || y >= h {
        return 0;
    }
    if radius <= 0 {
        return if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
            255
        } else {
            0
        };
    }
    let d2 = signed_distance2_clamped(x, y, w, h, radius);
    // Band centered at d = -0.5px (d2 = -1), 1px wide.
    (255 - 128 * (d2 + 1).abs()).clamp(0, 255) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_cut_and_center_full() {
        // 64x44 key, radius 12: extreme corners empty, center full.
        assert_eq!(rounded_fill_alpha(0, 0, 64, 44, 12), 0);
        assert_eq!(rounded_fill_alpha(63, 0, 64, 44, 12), 0);
        assert_eq!(rounded_fill_alpha(0, 43, 64, 44, 12), 0);
        assert_eq!(rounded_fill_alpha(32, 22, 64, 44, 12), 255);
        assert_eq!(rounded_fill_alpha(32, 0, 64, 44, 12), 255);
        assert_eq!(rounded_fill_alpha(0, 22, 64, 44, 12), 255);
    }

    #[test]
    fn edge_has_partial_alpha_no_hard_steps() {
        // Along the top-left arc some pixel must be partial (AA),
        // and coverage must grow monotonically toward the center
        // along the diagonal.
        let mut prev = 0u16;
        let mut saw_partial = false;
        for i in 0..12 {
            let a = rounded_fill_alpha(i, i, 64, 44, 12);
            assert!(a >= prev, "diagonal coverage regressed at {i}");
            if a > 0 && a < 255 {
                saw_partial = true;
            }
            prev = a;
        }
        assert!(saw_partial, "arc must have anti-aliased pixels");
        assert_eq!(prev, 255);
    }

    #[test]
    fn pill_radius_clamps() {
        // radius beyond h/2 clamps to a pill: mid-height ends full,
        // corners empty.
        assert_eq!(rounded_fill_alpha(0, 20, 100, 40, 999), 255);
        assert_eq!(rounded_fill_alpha(0, 0, 100, 40, 999), 0);
        assert_eq!(rounded_fill_alpha(50, 0, 100, 40, 999), 255);
    }

    #[test]
    fn stroke_follows_boundary_only() {
        assert_eq!(rounded_stroke_alpha(32, 0, 64, 44, 12), 255);
        assert_eq!(rounded_stroke_alpha(32, 22, 64, 44, 12), 0);
        assert_eq!(rounded_stroke_alpha(0, 0, 64, 44, 12), 0);
        // Somewhere on the arc the stroke is partial (AA).
        let partial = (0..12).any(|i| {
            let a = rounded_stroke_alpha(i, i, 64, 44, 12);
            a > 0 && a < 255
        });
        assert!(partial);
    }

    #[test]
    fn threshold_alpha_matches_exact_distance_exhaustively() {
        // Reference: pre-optimization exact signed distance via
        // binary-search isqrt.  Every pixel of assorted rects
        // (incl. pill/odd sizes) must give identical alpha.
        fn isqrt(n: i64) -> i64 {
            if n <= 0 {
                return 0;
            }
            let (mut lo, mut hi) = (1i64, n.min(1 << 31));
            while lo < hi {
                let mid = (lo + hi + 1) / 2;
                if mid * mid <= n {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            lo
        }
        fn exact_d2(x: i32, y: i32, w: i32, h: i32, radius: i32) -> i32 {
            let r = radius.clamp(0, w.min(h) / 2);
            let qx = (2 * x + 1 - w).abs() - (w - 2 * r);
            let qy = (2 * y + 1 - h).abs() - (h - 2 * r);
            let outside = isqrt(
                i64::from(qx.max(0)) * i64::from(qx.max(0))
                    + i64::from(qy.max(0)) * i64::from(qy.max(0)),
            ) as i32;
            outside + qx.max(qy).min(0) - 2 * r
        }
        for (w, h, r) in [
            (140, 140, 24),
            (56, 56, 16),
            (64, 44, 12),
            (100, 40, 999),
            (92, 48, 24),
            (37, 53, 9),
            (320, 48, 24),
            (10, 10, 5),
            (3, 3, 1),
            (1, 1, 1),
        ] {
            for y in 0..h {
                for x in 0..w {
                    let d2 = exact_d2(x, y, w, h, r);
                    assert_eq!(
                        rounded_fill_alpha(x, y, w, h, r),
                        (128 - 128 * d2).clamp(0, 255) as u16,
                        "fill {w}x{h} r{r} at {x},{y}"
                    );
                    assert_eq!(
                        rounded_stroke_alpha(x, y, w, h, r),
                        (255 - 128 * (d2 + 1).abs()).clamp(0, 255) as u16,
                        "stroke {w}x{h} r{r} at {x},{y}"
                    );
                }
            }
        }
    }

    #[test]
    fn zero_radius_is_plain_rect() {
        assert_eq!(rounded_fill_alpha(0, 0, 10, 10, 0), 255);
        assert_eq!(rounded_stroke_alpha(0, 0, 10, 10, 0), 255);
        assert_eq!(rounded_stroke_alpha(5, 5, 10, 10, 0), 0);
        assert_eq!(rounded_fill_alpha(-1, 0, 10, 10, 4), 0);
        assert_eq!(rounded_fill_alpha(10, 0, 10, 10, 4), 0);
    }
}
