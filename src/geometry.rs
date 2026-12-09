//! Gate 2 — radial geometry engine (§5). No GTK.
//!
//! Pure math: base-size presets, step growth, blade radii, `N_max`,
//! equal-`2π` spacing, monitor edge clamping, analytical hit-testing.

use crate::config::{BaseSize, GeometryConfig};
use std::f64::consts::PI;

/// Target blade arc width at the reference radius, scaled from the `M`
/// baseline of 96px by innermost-block length. Keeps perceived blade width
/// consistent across `S/M/L/XL` instead of a constant angle.
pub fn target_arc_px(base: BaseSize) -> f64 {
    96.0 * base_length(base) / base_length(BaseSize::M)
}

/// Reference radius where blade width is measured: mid-radius of the second
/// block (0-indexed segment 1), the middle of the fan for typical blades.
/// Pure function of geometry, so every blade shares one width.
pub fn reference_radius(geo: &GeometryConfig) -> f64 {
    let l0 = base_length(geo.base_size);
    let p = step_factor(geo.step_percent);
    let r_inner = inner_radius(geo);
    // Block k=0 spans [r_inner, r_inner+L0]; block k=1 starts after the gap.
    let r1_start = r_inner + l0 + geo.radial_gap_px;
    r1_start + block_length(l0, p, 1) / 2.0
}

/// Block 0 radial length `L0` per base-size preset (§5.1).
pub fn base_length(base: BaseSize) -> f64 {
    match base {
        BaseSize::S => 44.0,
        BaseSize::M => 58.0,
        BaseSize::L => 74.0,
        BaseSize::XL => 92.0,
    }
}

/// Minimum usable inner arc width, derived from the preset (§5.4).
/// Chosen as 90% of `L0`: a block must fit roughly its own radial length
/// of arc at the hub to stay clickable.
pub fn min_inner_arc_width(base: BaseSize) -> f64 {
    0.9 * base_length(base)
}

/// Growth factor from `step_percent` (10 | 20 | 30).
pub fn step_factor(step_percent: u32) -> f64 {
    step_percent as f64 / 100.0
}

/// Radial length of block `k`: `L_k = L0 * (1+p)^k` (§5.2).
pub fn block_length(l0: f64, p: f64, k: usize) -> f64 {
    l0 * (1.0 + p).powi(k as i32)
}

/// Hub-adjacent radius: `r_inner = deadzone + g_r` (§5.3).
pub fn inner_radius(geo: &GeometryConfig) -> f64 {
    geo.inner_deadzone_px + geo.radial_gap_px
}

/// Outer radius of a blade with `m` blocks (§5.3).
pub fn blade_outer_radius(geo: &GeometryConfig, m: usize) -> f64 {
    assert!(m >= 1, "blade must contain at least 1 block");
    let l0 = base_length(geo.base_size);
    let p = step_factor(geo.step_percent);
    let lengths: f64 = (0..m).map(|k| block_length(l0, p, k)).sum();
    inner_radius(geo) + lengths + (m - 1) as f64 * geo.radial_gap_px
}

/// Maximum blade count from circle geometry — never hardcoded (§5.4).
pub fn max_blades(geo: &GeometryConfig) -> usize {
    let r = inner_radius(geo);
    let w = min_inner_arc_width(geo.base_size);
    let g = geo.angular_gap_px;
    ((2.0 * PI * r) / (w + g)).floor().max(1.0) as usize
}

/// Radii of one block: annular sector bounds `[r0, r1]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockRadii {
    pub r0: f64,
    pub r1: f64,
}

/// One laid-out blade: center angle, clamped span, block radii.
#[derive(Debug, Clone)]
pub struct BladeLayout {
    pub index: usize,
    pub center_angle: f64,
    pub span: f64,
    pub blocks: Vec<BlockRadii>,
}

/// Full fan layout for `N` blades with `m_i` blocks each.
#[derive(Debug, Clone)]
pub struct FanLayout {
    pub n_max: usize,
    pub r_inner: f64,
    pub r_max: f64,
    pub blades: Vec<BladeLayout>,
    /// Shift applied to the fan origin to fit the monitor (§5.6).
    pub origin_shift: (f64, f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct GeometryError {
    pub msg: String,
}

impl std::fmt::Display for GeometryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.msg)
    }
}

impl std::error::Error for GeometryError {}

/// Lay out the fan. `block_counts[i]` = blocks on blade `i`.
/// `monitor` = `(width, height)` of the active monitor; `cursor` = fan
/// origin in monitor coordinates (cursor − monitor origin).
pub fn layout(
    geo: &GeometryConfig,
    block_counts: &[usize],
    monitor: (f64, f64),
    cursor: (f64, f64),
) -> Result<FanLayout, GeometryError> {
    let n = block_counts.len();
    if n == 0 {
        return Err(GeometryError {
            msg: "must define at least 1 blade".to_string(),
        });
    }
    let n_max = max_blades(geo);
    if n > n_max {
        return Err(GeometryError {
            msg: format!("too many blades: got {n}, maximum is {n_max} (N_max)"),
        });
    }
    if block_counts.contains(&0) {
        return Err(GeometryError {
            msg: "every blade must contain at least 1 block".to_string(),
        });
    }

    let r_inner = inner_radius(geo);
    let l0 = base_length(geo.base_size);
    let p = step_factor(geo.step_percent);
    let start = geo.start_angle_deg.to_radians();

    // Arc-capped blade width (§5.5): constant *pixel* width at the reference
    // radius, capped by the non-overlapping slot. Centers stay equally
    // spaced at 360°/N; hit-testing follows `span` automatically.
    let slot = 2.0 * PI / n as f64;
    let theta_slot_max = slot - geo.angular_gap_px / r_inner;
    let theta_blade = (target_arc_px(geo.base_size) / reference_radius(geo)).min(theta_slot_max);
    let span = theta_blade;
    if span <= 0.0 {
        return Err(GeometryError {
            msg: format!("blades would overlap: got {n}, maximum is {n_max} (N_max)"),
        });
    }

    let mut blades = Vec::with_capacity(n);
    let mut r_max = 0.0f64;
    for (i, &m) in block_counts.iter().enumerate() {
        let mut blocks = Vec::with_capacity(m);
        let mut r = r_inner;
        for k in 0..m {
            let len = block_length(l0, p, k);
            blocks.push(BlockRadii { r0: r, r1: r + len });
            r += len + geo.radial_gap_px;
        }
        // r overshoots by one gap; outer edge is the last block's r1.
        let outer = blocks[m - 1].r1;
        r_max = r_max.max(outer);
        blades.push(BladeLayout {
            index: i,
            center_angle: start + slot * i as f64,
            span,
            blocks,
        });
    }

    // Monitor edge clamping (§5.6): shift the drawn origin inward so the
    // `r_max` circle fits; hit-testing uses the shifted frame.
    let origin_shift = edge_shift(monitor, cursor, r_max);

    Ok(FanLayout {
        n_max,
        r_inner,
        r_max,
        blades,
        origin_shift,
    })
}

/// Shift `(dx, dy)` applied to the cursor origin so a circle of radius
/// `r_max` fits inside a `monitor` of `(w, h)`. Zero when it already fits.
pub fn edge_shift(monitor: (f64, f64), cursor: (f64, f64), r_max: f64) -> (f64, f64) {
    let (w, h) = monitor;
    let (cx, cy) = cursor;
    let shift_axis = |c: f64, size: f64| {
        if size >= 2.0 * r_max {
            // Room to fit: clamp into [r_max, size - r_max].
            c.clamp(r_max, size - r_max) - c
        } else {
            // Monitor smaller than the fan: center it.
            size / 2.0 - c
        }
    };
    (shift_axis(cx, w), shift_axis(cy, h))
}

/// Normalize an angle to `[0, 2π)`.
fn norm_angle(mut a: f64) -> f64 {
    while a < 0.0 {
        a += 2.0 * PI;
    }
    while a >= 2.0 * PI {
        a -= 2.0 * PI;
    }
    a
}

/// Signed angular distance in `(-π, π]`.
fn ang_dist(a: f64, center: f64) -> f64 {
    let d = norm_angle(a) - norm_angle(center);
    if d > PI {
        d - 2.0 * PI
    } else if d <= -PI {
        d + 2.0 * PI
    } else {
        d
    }
}

/// Analytical hit-test in the fan frame (origin already shifted).
/// Returns `(blade_index, block_index)`, or `None` for hub/gap/empty.
pub fn hit_test(layout: &FanLayout, deadzone: f64, x: f64, y: f64) -> Option<(usize, usize)> {
    let r = x.hypot(y);
    if r < deadzone {
        return None;
    }
    if r > layout.r_max {
        return None;
    }
    let theta = y.atan2(x);
    for blade in &layout.blades {
        if ang_dist(theta, blade.center_angle).abs() > blade.span / 2.0 {
            continue;
        }
        for (k, b) in blade.blocks.iter().enumerate() {
            if r >= b.r0 && r <= b.r1 {
                return Some((blade.index, k));
            }
        }
        // Inside this blade's wedge but in a radial gap.
        return None;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GeometryConfig;

    fn geo(base: BaseSize, step: u32) -> GeometryConfig {
        GeometryConfig {
            base_size: base,
            step_percent: step,
            ..Default::default()
        }
    }

    fn monitor() -> (f64, f64) {
        (1920.0, 1080.0)
    }
    fn center() -> (f64, f64) {
        (960.0, 540.0)
    }

    #[test]
    fn n_max_within_bounds_for_all_presets() {
        for base in [BaseSize::S, BaseSize::M, BaseSize::L, BaseSize::XL] {
            for step in [10, 20, 30] {
                let g = geo(base, step);
                let n = max_blades(&g);
                assert!(n >= 1, "{base:?}/{step}");
                // Bigger presets need more arc per blade → fewer blades.
                assert!(n <= 12, "{base:?}/{step}: {n}");
            }
        }
        // Monotonic: XL fits no more blades than S.
        assert!(max_blades(&geo(BaseSize::XL, 20)) <= max_blades(&geo(BaseSize::S, 20)));
    }

    #[test]
    fn equal_spacing_covers_full_circle() {
        let g = geo(BaseSize::M, 20);
        let n = 2; // must satisfy n <= N_max (=3 for M)
        let l = layout(&g, &vec![2; n], monitor(), center()).unwrap();
        let slot = 2.0 * PI / n as f64;
        for (i, b) in l.blades.iter().enumerate() {
            let expected = g.start_angle_deg.to_radians() + slot * i as f64;
            assert!((b.center_angle - expected).abs() < 1e-9);
        }
    }

    #[test]
    fn blades_never_overlap() {
        for base in [BaseSize::S, BaseSize::M, BaseSize::L, BaseSize::XL] {
            for step in [10u32, 20, 30] {
                let g = geo(base, step);
                let n = max_blades(&g).min(8);
                let l = layout(&g, &vec![3; n], monitor(), center()).unwrap();
                for i in 0..n {
                    for j in (i + 1)..n {
                        let a = &l.blades[i];
                        let b = &l.blades[j];
                        // Wedge half-spans plus the angular gap must not overlap.
                        let gap_angle = g.angular_gap_px / l.r_inner;
                        let d = ang_dist(a.center_angle, b.center_angle).abs();
                        assert!(
                            d >= (a.span + b.span) / 2.0 + gap_angle - 1e-9,
                            "{base:?}/{step} blades {i},{j} overlap"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn variable_blade_lengths() {
        let g = geo(BaseSize::M, 20);
        let l = layout(&g, &[1, 3, 2], monitor(), center()).unwrap();
        let out: Vec<f64> = l
            .blades
            .iter()
            .map(|b| b.blocks.last().unwrap().r1)
            .collect();
        assert!(out[1] > out[2] && out[2] > out[0]);
        assert!((l.r_max - out[1]).abs() < 1e-9);
        // Outer radius matches the closed form R(m).
        assert!((out[0] - blade_outer_radius(&g, 1)).abs() < 1e-9);
        assert!((out[1] - blade_outer_radius(&g, 3)).abs() < 1e-9);
    }

    #[test]
    fn too_many_blades_rejected_with_n_max() {
        let g = geo(BaseSize::M, 20);
        let n_max = max_blades(&g);
        let e = layout(&g, &vec![1; n_max + 1], monitor(), center()).unwrap_err();
        assert!(e.msg.contains(&n_max.to_string()), "{}", e.msg);
    }

    #[test]
    fn hit_test_selects_blocks_and_ignores_hub_and_gaps() {
        let g = geo(BaseSize::M, 20);
        let l = layout(&g, &[2], monitor(), center()).unwrap();
        let b = &l.blades[0];
        // Blade 0 points straight up (-90°).
        let mid_block0 = (b.blocks[0].r0 + b.blocks[0].r1) / 2.0;
        assert_eq!(
            hit_test(&l, g.inner_deadzone_px, 0.0, -mid_block0),
            Some((0, 0))
        );
        let mid_block1 = (b.blocks[1].r0 + b.blocks[1].r1) / 2.0;
        assert_eq!(
            hit_test(&l, g.inner_deadzone_px, 0.0, -mid_block1),
            Some((0, 1))
        );
        // Hub selects nothing.
        assert_eq!(hit_test(&l, g.inner_deadzone_px, 0.0, 0.0), None);
        assert_eq!(
            hit_test(&l, g.inner_deadzone_px, 0.0, -(g.inner_deadzone_px - 1.0)),
            None
        );
        // Radial gap between blocks selects nothing.
        let gap_r = (b.blocks[0].r1 + b.blocks[1].r0) / 2.0;
        assert_eq!(hit_test(&l, g.inner_deadzone_px, 0.0, -gap_r), None);
        // Behind the blade (straight down) selects nothing.
        assert_eq!(hit_test(&l, g.inner_deadzone_px, 0.0, mid_block0), None);
    }

    #[test]
    fn edge_clamping_shifts_origin_and_reports_tether() {
        let g = geo(BaseSize::M, 20);
        // Cursor near the top-left corner: circle cannot fit.
        let l = layout(&g, &[2, 2], monitor(), (10.0, 10.0)).unwrap();
        assert!(l.origin_shift.0 > 0.0 && l.origin_shift.1 > 0.0);
        // Centered cursor: no shift.
        let l2 = layout(&g, &[2, 2], monitor(), center()).unwrap();
        assert_eq!(l2.origin_shift, (0.0, 0.0));
    }

    #[test]
    fn step_growth_compounds() {
        let l0 = base_length(BaseSize::M);
        assert!((block_length(l0, 0.2, 0) - l0).abs() < 1e-9);
        assert!((block_length(l0, 0.2, 1) - l0 * 1.2).abs() < 1e-9);
        assert!((block_length(l0, 0.2, 2) - l0 * 1.44).abs() < 1e-6);
    }

    #[test]
    fn reference_radius_is_block_1_mid() {
        // M/20: r_inner=34, L0=58, gap=6, L1=69.6 → 34+58+6+34.8.
        let g = geo(BaseSize::M, 20);
        assert!((reference_radius(&g) - 132.8).abs() < 1e-9);
    }

    #[test]
    fn target_arc_scales_with_preset() {
        assert!((target_arc_px(BaseSize::M) - 96.0).abs() < 1e-9);
        for base in [BaseSize::S, BaseSize::M, BaseSize::L, BaseSize::XL] {
            let expected = 96.0 * base_length(base) / base_length(BaseSize::M);
            assert!((target_arc_px(base) - expected).abs() < 1e-9, "{base:?}");
        }
    }

    #[test]
    fn blade_width_is_arc_capped() {
        let g = geo(BaseSize::M, 20);
        let r_ref = reference_radius(&g);
        // Single blade: slot is huge, so the arc cap binds.
        let l = layout(&g, &[2], monitor(), center()).unwrap();
        let span = l.blades[0].span;
        assert!((span * r_ref - target_arc_px(BaseSize::M)).abs() < 1e-6);
        // ~41° for M, narrower than the old 60° readability cap.
        assert!(span < std::f64::consts::PI / 3.0);
    }

    #[test]
    fn narrow_slot_caps_width_instead() {
        // At N_max the slot (minus gap) binds instead of the arc target.
        for base in [BaseSize::S, BaseSize::M, BaseSize::L, BaseSize::XL] {
            for step in [10u32, 20, 30] {
                let g = geo(base, step);
                let n = max_blades(&g);
                let l = layout(&g, &vec![1; n], monitor(), center()).unwrap();
                let slot_max =
                    2.0 * std::f64::consts::PI / n as f64 - g.angular_gap_px / inner_radius(&g);
                for b in &l.blades {
                    assert!(b.span <= slot_max + 1e-9, "{base:?}/{step}");
                    assert!(
                        b.span <= target_arc_px(base) / reference_radius(&g) + 1e-9,
                        "{base:?}/{step}"
                    );
                }
            }
        }
    }
}
