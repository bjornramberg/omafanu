//! Gate 2 — radial geometry engine (§5). No GTK.
//!
//! Pure math: base-size presets, step growth, blade radii, `N_max`,
//! equal-`2π` spacing, monitor edge clamping, analytical hit-testing.

use crate::config::{BaseSize, GeometryConfig};
use std::f64::consts::PI;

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

/// Angular half-width of a card corner at radius `r0`, including half the
/// required arc gap: the exact non-overlap condition the layout loop enforces.
pub fn corner_angle(half_w: f64, r0: f64, angular_gap_px: f64) -> f64 {
    half_w.atan2(r0) + (angular_gap_px / 2.0) / r0
}

/// Maximum blade count from circle geometry — never hardcoded (§5.4).
pub fn max_blades(geo: &GeometryConfig) -> usize {
    let r = inner_radius(geo);
    let w = min_inner_arc_width(geo.base_size);
    let g = geo.angular_gap_px;
    ((2.0 * PI * r) / (w + g)).floor().max(1.0) as usize
}

/// Fixed card metrics (device px before scale).
const CARD_GAP: f64 = 8.0;

/// Card width (tangential) per base-size preset: 112px at `M`, scaled by
/// innermost-block length so presets keep their relative feel.
pub fn card_width(base: BaseSize) -> f64 {
    112.0 * base_length(base) / base_length(BaseSize::M)
}

/// Card height (radial) of segment `k`: `54 * (1+p)^k`, preset-independent.
pub fn card_height(step_percent: u32, k: usize) -> f64 {
    54.0 * (1.0 + step_factor(step_percent)).powi(k as i32)
}

/// Radii of one card: radial bounds `[r0, r1]` plus tangential half-width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardRect {
    pub r0: f64,
    pub r1: f64,
    pub half_w: f64,
}

/// One laid-out blade: center angle and spoke-aligned cards.
#[derive(Debug, Clone)]
pub struct BladeLayout {
    pub index: usize,
    pub center_angle: f64,
    pub blocks: Vec<CardRect>,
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
    let start = geo.start_angle_deg.to_radians();

    // Spoke centers stay equally spaced at 360°/N; cards are fixed-size
    // rectangles, so the inner radius pushes out until every card corner
    // clears its neighbors' wedge. Solved by 1px steps (a handful in
    // practice): the exact corner-angle condition has no clean closed form.
    let slot = 2.0 * PI / n as f64;
    let hw = card_width(geo.base_size) / 2.0;
    let mut r_start = geo.inner_deadzone_px + CARD_GAP;
    if n > 1 {
        let half_slot = slot / 2.0;
        let mut guard = 0;
        while corner_angle(hw, r_start, geo.angular_gap_px) > half_slot && guard < 10_000 {
            r_start += 1.0;
            guard += 1;
        }
    }

    let mut blades = Vec::with_capacity(n);
    let mut r_max = 0.0f64;
    for (i, &m) in block_counts.iter().enumerate() {
        let mut blocks = Vec::with_capacity(m);
        let mut r = r_start;
        for k in 0..m {
            let h = card_height(geo.step_percent, k);
            blocks.push(CardRect {
                r0: r,
                r1: r + h,
                half_w: hw,
            });
            r += h + CARD_GAP;
        }
        // r overshoots by one gap; outer edge is the last card's r1.
        let outer = blocks[m - 1].r1;
        r_max = r_max.max(outer);
        blades.push(BladeLayout {
            index: i,
            center_angle: start + slot * i as f64,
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

/// Analytical hit-test in the fan frame (origin already shifted).
/// Returns `(blade_index, block_index)`, or `None` for hub/gap/empty.
///
/// Cards are tested in local spoke coordinates: the cursor offset is rotated
/// by `-center_angle` so the spoke lies on +x, then checked against each
/// card's axis-aligned box (`[r0, r1]` radial, `±half_w` tangential).
pub fn hit_test(layout: &FanLayout, deadzone: f64, x: f64, y: f64) -> Option<(usize, usize)> {
    let r = x.hypot(y);
    if r < deadzone {
        return None;
    }
    if r > layout.r_max {
        return None;
    }
    for blade in &layout.blades {
        let (s, c) = blade.center_angle.sin_cos();
        let lx = x * c + y * s; // radial distance along the spoke
        let ly = -x * s + y * c; // tangential offset from the spoke
        for (k, card) in blade.blocks.iter().enumerate() {
            if lx >= card.r0 && lx <= card.r1 && ly.abs() <= card.half_w {
                return Some((blade.index, k));
            }
        }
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
    fn card_corners_clear_neighbor_wedges() {
        // Push-out guarantee: for every preset/step/N, each card corner stays
        // inside its blade's non-overlapping wedge.
        for base in [BaseSize::S, BaseSize::M, BaseSize::L, BaseSize::XL] {
            for step in [10u32, 20, 30] {
                let g = geo(base, step);
                let n = max_blades(&g);
                let l = layout(&g, &vec![2; n], monitor(), center()).unwrap();
                let half_slot = std::f64::consts::PI / n.max(2) as f64;
                for blade in &l.blades {
                    for card in &blade.blocks {
                        // Binding corners are the inner ones (smallest radius).
                        let corner_angle = card.half_w.atan2(card.r0);
                        let margin = (g.angular_gap_px / 2.0) / card.r0;
                        assert!(
                            corner_angle + margin <= half_slot + 1e-9 || n == 1,
                            "{base:?}/{step} N={n} corner overlaps"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn narrow_slots_push_cards_outward() {
        // S/10 supports N=4; the 8px hub clearance alone would overlap, so the
        // spoke start pushes out exactly as far as the corner condition needs.
        let g = geo(BaseSize::S, 10);
        assert!(max_blades(&g) >= 4);
        let l = layout(&g, &[1; 4], monitor(), center()).unwrap();
        let hw = card_width(BaseSize::S) / 2.0;
        let r0 = l.blades[0].blocks[0].r0;
        assert!(r0 > g.inner_deadzone_px + 8.0);
        let half_slot = std::f64::consts::PI / 4.0;
        assert!(corner_angle(hw, r0, g.angular_gap_px) <= half_slot + 1e-9);
        // Tight: one pixel closer would violate the wedge.
        assert!(corner_angle(hw, r0 - 1.0, g.angular_gap_px) > half_slot);
        // Wide-open N=1 keeps hub clearance.
        let solo = layout(&g, &[1], monitor(), center()).unwrap();
        assert!((solo.blades[0].blocks[0].r0 - (g.inner_deadzone_px + 8.0)).abs() < 1e-9);
    }

    #[test]
    fn hit_test_uses_card_boxes() {
        // M/20 single blade points straight up; card 0 spans r 36..90.
        let g = geo(BaseSize::M, 20);
        let l = layout(&g, &[2], monitor(), center()).unwrap();
        let to_global = |lx: f64, ly: f64| (ly, -lx); // rotate spoke frame by -90 deg
                                                      // Inside the box (tangential edge counts).
        let (x, y) = to_global(60.0, 55.9);
        assert_eq!(hit_test(&l, g.inner_deadzone_px, x, y), Some((0, 0)));
        // Past the tangential edge: nothing.
        let (x, y) = to_global(60.0, 56.1);
        assert_eq!(hit_test(&l, g.inner_deadzone_px, x, y), None);
        // Past the outer edge: nothing.
        let (x, y) = to_global(91.0, 0.0);
        assert_eq!(hit_test(&l, g.inner_deadzone_px, x, y), None);
        // In the radial gap between cards: nothing.
        let gap = (l.blades[0].blocks[0].r1 + l.blades[0].blocks[1].r0) / 2.0;
        let (x, y) = to_global(gap, 0.0);
        assert_eq!(hit_test(&l, g.inner_deadzone_px, x, y), None);
    }

    #[test]
    fn card_metrics_scale_and_grow() {
        // Width 112px at M, scaled by preset; height 54px growing per step.
        assert!((card_width(BaseSize::M) - 112.0).abs() < 1e-9);
        assert!((card_width(BaseSize::S) - 112.0 * 44.0 / 58.0).abs() < 1e-9);
        assert!((card_height(20, 0) - 54.0).abs() < 1e-9);
        assert!((card_height(20, 1) - 54.0 * 1.2).abs() < 1e-9);
        assert!((card_height(30, 2) - 54.0 * 1.3 * 1.3).abs() < 1e-6);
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
        // Every blade starts at the same spoke radius; heights grow per step.
        let r0 = l.blades[0].blocks[0].r0;
        for blade in &l.blades {
            assert!((blade.blocks[0].r0 - r0).abs() < 1e-9);
        }
        let tall = &l.blades[1].blocks;
        assert!((tall[1].r1 - tall[1].r0 - card_height(20, 1)).abs() < 1e-9);
        // Radial gap separates consecutive cards.
        assert!((tall[1].r0 - tall[0].r1 - 8.0).abs() < 1e-9);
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
}
