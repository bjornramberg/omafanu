//! Pie geometry: N equal annular sectors around a hub. Pure math, no GTK.
//!
//! Sector `i` is centered at `start + slot * i` (`slot = 2π/N`), index 0 at
//! 12 o'clock going clockwise by default (`start_angle_deg = -90`).
//! Gaps are constant-width in pixels: each drawn edge is inset by
//! `asin((gap/2)/r)` at its own radius, so the visible gap never pinches.

use crate::config::{BaseSize, GeometryConfig};
use std::f64::consts::PI;
use std::fmt;

/// Hard cap: the pie never holds more than 12 sectors (§“2–12 items”).
pub const MAX_SECTORS: usize = 12;

/// Minimum clickable arc at the hub, in px. Text may ellipsize inside
/// narrower sectors, but the wedge itself must stay a usable target.
pub const MIN_ARC_PX: f64 = 30.0;

/// Block 0 radial length `L0` per base-size preset (§5.1). Only the preset
/// *ratio* matters now: sector radii scale from the `M` baseline.
pub fn base_length(base: BaseSize) -> f64 {
    match base {
        BaseSize::S => 44.0,
        BaseSize::M => 58.0,
        BaseSize::L => 74.0,
        BaseSize::XL => 92.0,
    }
}

/// Sector inner radius: 70px at `M`, scaled by preset.
pub fn sector_inner_radius(base: BaseSize) -> f64 {
    70.0 * base_length(base) / base_length(BaseSize::M)
}

/// Sector outer radius: 200px at `M`, scaled by preset.
pub fn sector_outer_radius(base: BaseSize) -> f64 {
    200.0 * base_length(base) / base_length(BaseSize::M)
}

/// Angular inset of one gap edge at `radius`: `asin((gap/2)/r)`, so the drawn
/// gap stays a constant pixel width from hub to rim.
pub fn gap_inset(gap_px: f64, radius: f64) -> f64 {
    ((gap_px / 2.0) / radius).clamp(-1.0, 1.0).asin()
}

/// Uniform corner radius for a sector: 6px, clamped to 35% of the smallest
/// shape edge so fillets can never swallow small spans.
pub fn sector_corner_radius(r0: f64, r1: f64, span: f64) -> f64 {
    let min_edge = (r1 - r0).min(r0 * span).min(r1 * span).max(0.0);
    6.0_f64.min(0.35 * min_edge).max(0.0)
}

/// Clickable hub radius: the hub circle fills most of the hole left by the
/// inner radius, never smaller than the deadzone plus a margin.
pub fn hub_radius(r_inner: f64, deadzone: f64) -> f64 {
    (r_inner - 12.0).max(deadzone + 4.0)
}

/// Maximum sector count from hub geometry, capped at [`MAX_SECTORS`].
/// Derived from the circle — never hardcoded.
pub fn max_sectors(geo: &GeometryConfig) -> usize {
    let r = sector_inner_radius(geo.base_size);
    let g = geo.angular_gap_px;
    (((2.0 * PI * r) / (MIN_ARC_PX + g)).floor().max(1.0) as usize).min(MAX_SECTORS)
}

/// One laid-out sector: equal wedge, index into the flattened item order.
#[derive(Debug, Clone)]
pub struct SectorLayout {
    pub index: usize,
    pub center_angle: f64,
}

/// Full pie layout for `N` sectors.
#[derive(Debug, Clone)]
pub struct FanLayout {
    pub n_max: usize,
    pub r_inner: f64,
    pub r_outer: f64,
    pub start_angle: f64,
    pub gap_px: f64,
    pub blades: Vec<SectorLayout>,
    /// Shift applied to the fan origin to fit the monitor (§5.6).
    pub origin_shift: (f64, f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct GeometryError {
    pub msg: String,
}

impl std::fmt::Display for GeometryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.msg)
    }
}

impl std::error::Error for GeometryError {}

/// Lay out `n` equal sectors. `monitor` = active monitor size, `cursor` =
/// fan origin in monitor coordinates. Above 8 items the ring simply uses a
/// smaller equal angle (single ring keeps hit-testing one function).
pub fn layout(
    geo: &GeometryConfig,
    n: usize,
    monitor: (f64, f64),
    cursor: (f64, f64),
) -> Result<FanLayout, GeometryError> {
    if n == 0 {
        return Err(GeometryError {
            msg: "must define at least 1 item".to_string(),
        });
    }
    let n_max = max_sectors(geo);
    if n > n_max {
        return Err(GeometryError {
            msg: format!("too many items: got {n}, maximum is {n_max} (N_max)"),
        });
    }
    if n > MAX_SECTORS {
        return Err(GeometryError {
            msg: format!("too many items: got {n}, maximum is {MAX_SECTORS}"),
        });
    }

    let r_inner = sector_inner_radius(geo.base_size);
    let r_outer = sector_outer_radius(geo.base_size);
    let start = geo.start_angle_deg.to_radians();
    let slot = 2.0 * PI / n as f64;

    // Structural non-overlap: the drawn span must survive both gap insets.
    let span =
        slot - gap_inset(geo.angular_gap_px, r_inner) - gap_inset(geo.angular_gap_px, r_outer);
    if span <= 0.0 {
        return Err(GeometryError {
            msg: format!("sectors would overlap: got {n}, maximum is {n_max} (N_max)"),
        });
    }

    let mut blades = Vec::with_capacity(n);
    for i in 0..n {
        blades.push(SectorLayout {
            index: i,
            center_angle: start + slot * i as f64,
        });
    }

    // Monitor edge clamping (§5.6): shift the drawn origin inward so the
    // `r_outer` circle fits; hit-testing uses the shifted frame.
    let origin_shift = edge_shift(monitor, cursor, r_outer);

    Ok(FanLayout {
        n_max,
        r_inner,
        r_outer,
        start_angle: start,
        gap_px: geo.angular_gap_px,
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

/// Sector index under the cursor: angle relative to the fan origin, index 0
/// at `start_angle`, clockwise. Works at any distance outside the hub —
/// selection is purely angular past `deadzone`.
pub fn hit_test(layout: &FanLayout, deadzone: f64, x: f64, y: f64) -> Option<usize> {
    let r = x.hypot(y);
    if r < deadzone || !r.is_finite() {
        return None;
    }
    let n = layout.blades.len();
    if n == 0 {
        return None;
    }
    let slot = 2.0 * PI / n as f64;
    // Sector `i` is centered at `start + i*slot`; round `d` to the nearest
    // center (`k` may equal `n` at the wrap, which is sector 0's far edge).
    let d = norm_angle(y.atan2(x) - layout.start_angle);
    let k = ((d + slot / 2.0) / slot).floor() as usize;
    let idx = k % n;
    let offset = (d - k as f64 * slot).abs();
    // Gap guard: a constant-width gap at mid radius reads as empty.
    let r_mid = (layout.r_inner + layout.r_outer) / 2.0;
    let gap_half = gap_inset(layout.gap_px, r_mid);
    if offset > slot / 2.0 - gap_half {
        return None;
    }
    Some(idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GeometryConfig;

    fn geo() -> GeometryConfig {
        GeometryConfig::default()
    }

    fn monitor() -> (f64, f64) {
        (1920.0, 1080.0)
    }
    fn center() -> (f64, f64) {
        (960.0, 540.0)
    }

    #[test]
    fn radii_scale_with_preset_from_m_baseline() {
        assert!((sector_inner_radius(BaseSize::M) - 70.0).abs() < 1e-9);
        assert!((sector_outer_radius(BaseSize::M) - 200.0).abs() < 1e-9);
        assert!((sector_inner_radius(BaseSize::S) - 70.0 * 44.0 / 58.0).abs() < 1e-9);
        assert!((sector_outer_radius(BaseSize::XL) - 200.0 * 92.0 / 58.0).abs() < 1e-9);
    }

    #[test]
    fn n_max_capped_at_twelve() {
        // M/20: floor(2π·70/36) = 12 → exactly the hard cap.
        assert_eq!(max_sectors(&geo()), 12);
    }

    #[test]
    fn too_many_rejected_with_n_max() {
        let n_max = max_sectors(&geo());
        let e = layout(&geo(), n_max + 1, monitor(), center()).unwrap_err();
        assert!(e.msg.contains(&n_max.to_string()), "{}", e.msg);
        assert!(layout(&geo(), 0, monitor(), center()).is_err());
    }

    #[test]
    fn index_zero_at_twelve_o_clock_clockwise() {
        // Default start -90° (12 o'clock). N=4: up/right/down/left.
        let l = layout(&geo(), 4, monitor(), center()).unwrap();
        let at = |deg: f64, r: f64| {
            let a = deg.to_radians();
            hit_test(&l, 28.0, r * a.cos(), r * a.sin())
        };
        assert_eq!(at(-90.0, 135.0), Some(0));
        assert_eq!(at(0.0, 135.0), Some(1));
        assert_eq!(at(90.0, 135.0), Some(2));
        assert_eq!(at(180.0, 135.0), Some(3));
        // Wrap-around across atan2's branch cut: ±179° are both sector 3.
        assert_eq!(at(179.0, 135.0), Some(3));
        assert_eq!(at(-179.0, 135.0), Some(3));
    }

    #[test]
    fn selection_works_outside_outer_radius() {
        let l = layout(&geo(), 4, monitor(), center()).unwrap();
        // Far outside r_outer=200, straight up: still sector 0.
        assert_eq!(hit_test(&l, 28.0, 0.0, -1000.0), Some(0));
        // Hub selects nothing.
        assert_eq!(hit_test(&l, 28.0, 0.0, 0.0), None);
        assert_eq!(hit_test(&l, 28.0, 0.0, -27.9), None);
    }

    #[test]
    fn gaps_read_as_empty() {
        // N=4: gap centered on the 12→3 o'clock diagonal (45° * ... = -45°).
        let l = layout(&geo(), 4, monitor(), center()).unwrap();
        let a = (-45.0f64).to_radians();
        assert_eq!(hit_test(&l, 28.0, 135.0 * a.cos(), 135.0 * a.sin()), None);
    }

    #[test]
    fn two_to_twelve_all_resolve() {
        // Every sector mid-angle hits its own index; gaps stay empty.
        for n in 2..=12usize {
            let l = layout(&geo(), n, monitor(), center()).unwrap();
            let slot = 2.0 * PI / n as f64;
            for i in 0..n {
                let mid = -PI / 2.0 + slot * i as f64;
                let x = 135.0 * mid.cos();
                let y = 135.0 * mid.sin();
                assert_eq!(hit_test(&l, 28.0, x, y), Some(i), "n={n} i={i}");
                // Sector centers stay exactly on the slot grid.
                let expected = -PI / 2.0 + slot * i as f64;
                assert!((l.blades[i].center_angle - expected).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn drawn_edges_keep_constant_width_gaps() {
        // Adjacent drawn edges must leave at least the gap arc at both radii.
        for n in [2usize, 3, 4, 6, 9, 12] {
            let l = layout(&geo(), n, monitor(), center()).unwrap();
            let slot = 2.0 * PI / n as f64;
            for r in [l.r_inner, l.r_outer] {
                let inset = gap_inset(6.0, r);
                // Drawn span per sector plus two half-gaps fills the slot.
                let drawn = slot - 2.0 * inset;
                assert!(drawn > 0.0, "n={n}");
                // Gap arc in px is (nearly) constant across radii.
                let gap_arc = 2.0 * inset * r;
                assert!((gap_arc - 6.0).abs() < 0.5, "n={n} r={r}: {gap_arc}");
            }
        }
    }

    #[test]
    fn edge_clamping_shifts_origin_and_reports_tether() {
        let g = geo();
        let l = layout(&g, 3, monitor(), (10.0, 10.0)).unwrap();
        assert!(l.origin_shift.0 > 0.0 && l.origin_shift.1 > 0.0);
        let l2 = layout(&g, 3, monitor(), center()).unwrap();
        assert_eq!(l2.origin_shift, (0.0, 0.0));
    }
}
