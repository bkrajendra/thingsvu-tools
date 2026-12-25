// SPDX-License-Identifier: GPL-3.0-or-later
//! Controlled impedance (Phase 16.2): the board's stackup, and the impedance of a track (or an
//! edge-coupled pair) on one of its copper layers from closed-form formulas. Every figure here is
//! approximate (±10%, solder mask not counted) and says so; this is not a field solver (W5).
//!
//! Outer layers are microstrip over the nearest copper layer (Hammerstad and Jensen, with the
//! copper thickness correction). Inner layers are stripline between the copper layers above and
//! below (Wheeler's formula with thickness, and the asymmetric case as two symmetric striplines in
//! parallel). Pairs are edge-coupled: the IPC-2141 coupling factors applied to the single-ended
//! figure. A width for a target is found by bisection.

use serde::Serialize;

use crate::geometry::Nm;

/// The impedance of free space, ohms.
const ETA0: f64 = 376.730_313;

/// One layer of the stackup, top to bottom.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StackLayer {
    Copper {
        name: String,
        thickness_mm: f64,
    },
    Dielectric {
        name: String,
        thickness_mm: f64,
        epsilon_r: f64,
        loss_tangent: f64,
        material: String,
    },
}

/// The board's stackup: its copper and dielectric layers (mask, paste, and silkscreen are left out).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stackup {
    pub layers: Vec<StackLayer>,
    /// `board` (read from KiCad or the file) or `default` (KiCad's two-layer 1.6 mm FR-4, because
    /// the board names no stackup).
    pub source: &'static str,
}

impl Stackup {
    /// KiCad's default for a new two-layer board: 35 µm copper, a 1.51 mm FR-4 core, εr 4.5.
    pub fn default_two_layer() -> Stackup {
        Stackup {
            layers: vec![
                StackLayer::Copper {
                    name: "F.Cu".into(),
                    thickness_mm: 0.035,
                },
                StackLayer::Dielectric {
                    name: "dielectric 1".into(),
                    thickness_mm: 1.51,
                    epsilon_r: 4.5,
                    loss_tangent: 0.02,
                    material: "FR4".into(),
                },
                StackLayer::Copper {
                    name: "B.Cu".into(),
                    thickness_mm: 0.035,
                },
            ],
            source: "default",
        }
    }

    pub fn copper_layers(&self) -> Vec<&str> {
        self.layers
            .iter()
            .filter_map(|l| match l {
                StackLayer::Copper { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn thickness_mm(&self) -> f64 {
        self.layers
            .iter()
            .map(|l| match l {
                StackLayer::Copper { thickness_mm, .. } | StackLayer::Dielectric { thickness_mm, .. } => *thickness_mm,
            })
            .sum()
    }

    fn copper_index(&self, layer: &str) -> Option<usize> {
        self.layers
            .iter()
            .position(|l| matches!(l, StackLayer::Copper { name, .. } if name == layer))
    }

    pub fn copper_thickness_mm(&self, layer: &str) -> Option<f64> {
        match self.layers.get(self.copper_index(layer)?)? {
            StackLayer::Copper { thickness_mm, .. } => Some(*thickness_mm),
            _ => None,
        }
    }

    /// The dielectric between copper layer `i` and the next copper layer up (`dir` -1) or down
    /// (`dir` 1): its total thickness and the thickness-weighted εr. None at the outside.
    fn dielectric_from(&self, i: usize, dir: isize) -> Option<(f64, f64)> {
        let mut j = i as isize + dir;
        let (mut h, mut weighted) = (0.0, 0.0);
        while j >= 0 && (j as usize) < self.layers.len() {
            match &self.layers[j as usize] {
                StackLayer::Copper { .. } => {
                    return (h > 0.0).then_some((h, weighted / h));
                }
                StackLayer::Dielectric {
                    thickness_mm,
                    epsilon_r,
                    ..
                } => {
                    h += thickness_mm;
                    weighted += thickness_mm * epsilon_r;
                }
            }
            j += dir;
        }
        None
    }

    /// How a track on `layer` sees its reference copper.
    pub fn geometry(&self, layer: &str) -> Option<LineGeometry> {
        let i = self.copper_index(layer)?;
        let t = self.copper_thickness_mm(layer)?;
        match (self.dielectric_from(i, -1), self.dielectric_from(i, 1)) {
            (None, Some((h, er))) | (Some((h, er)), None) => Some(LineGeometry::Microstrip { h, er, t }),
            (Some((h1, er1)), Some((h2, er2))) => Some(LineGeometry::Stripline {
                h1,
                h2,
                er: (h1 * er1 + h2 * er2) / (h1 + h2),
                t,
            }),
            (None, None) => None,
        }
    }
}

/// The cross-section of a track on one layer, in mm.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LineGeometry {
    /// Over one reference plane `h` below (or above), with air on the other side.
    Microstrip { h: f64, er: f64, t: f64 },
    /// Between two planes, `h1` and `h2` from the track's faces.
    Stripline { h1: f64, h2: f64, er: f64, t: f64 },
}

fn coth(x: f64) -> f64 {
    1.0 / x.tanh()
}

/// Hammerstad and Jensen's microstrip in air: Z0 for width ratio `u` (no thickness).
fn z01(u: f64) -> f64 {
    let f = 6.0 + (2.0 * std::f64::consts::PI - 6.0) * (-(30.666 / u).powf(0.7528)).exp();
    ETA0 / (2.0 * std::f64::consts::PI) * (f / u + (1.0 + 4.0 / (u * u)).sqrt()).ln()
}

/// Hammerstad and Jensen's effective permittivity for width ratio `u`.
fn eps_eff(u: f64, er: f64) -> f64 {
    let a = 1.0
        + ((u.powi(4) + (u / 52.0).powi(2)) / (u.powi(4) + 0.432)).ln() / 49.0
        + (1.0 + (u / 18.1).powi(3)).ln() / 18.7;
    let b = 0.564 * ((er - 0.9) / (er + 3.0)).powf(0.053);
    (er + 1.0) / 2.0 + (er - 1.0) / 2.0 * (1.0 + 10.0 / u).powf(-a * b)
}

/// Microstrip impedance and effective permittivity for a track `w` wide.
fn microstrip(w: f64, h: f64, er: f64, t: f64) -> (f64, f64) {
    let u = w / h;
    let (du1, dur) = if t > 0.0 {
        let tn = t / h;
        let du1 = tn / std::f64::consts::PI
            * (1.0 + 4.0 * std::f64::consts::E / (tn * coth((6.517 * u).sqrt()).powi(2))).ln();
        (du1, 0.5 * (1.0 + 1.0 / (er - 1.0).sqrt().cosh()) * du1)
    } else {
        (0.0, 0.0)
    };
    let (u1, ur) = (u + du1, u + dur);
    let ee = eps_eff(ur, er);
    let z0 = z01(ur) / ee.sqrt();
    let eeff = ee * (z01(u1) / z01(ur)).powi(2);
    (z0, eeff)
}

/// Wheeler's symmetric stripline, the planes `b` apart, with thickness `t`.
fn stripline_symmetric(w: f64, b: f64, er: f64, t: f64) -> f64 {
    let x = t / b;
    let dw = if x > 0.0 {
        let m = 2.0 / (1.0 + 2.0 * x / (3.0 * (1.0 - x)));
        x / (std::f64::consts::PI * (1.0 - x))
            * (1.0 - 0.5 * ((x / (2.0 - x)).powi(2) + (0.0796 * x / (w / b + 1.1 * x)).powf(m)).ln())
    } else {
        0.0
    };
    let wp = w / (b - t) + dw;
    let k = 8.0 / (std::f64::consts::PI * wp);
    ETA0 / (4.0 * std::f64::consts::PI * er.sqrt())
        * (1.0 + 4.0 / (std::f64::consts::PI * wp) * (k + (k * k + 6.27).sqrt())).ln()
}

/// What one track (or pair) gives.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct LineResult {
    /// Single-ended impedance, ohms.
    pub z0: f64,
    /// Effective permittivity (sets the speed: delay per mm = sqrt(eeff) / c).
    pub eps_eff: f64,
    /// Propagation delay, ps per mm.
    pub delay_ps_per_mm: f64,
    /// Differential impedance for the gap given, ohms.
    pub zdiff: Option<f64>,
}

/// The speed of light, mm per ps.
const C_MM_PER_PS: f64 = 0.299_792_458;

impl LineGeometry {
    /// Single-ended (and, with a gap, differential) impedance of a track `w` mm wide.
    pub fn line(&self, w: f64, gap: Option<f64>) -> LineResult {
        let (z0, eeff) = match *self {
            LineGeometry::Microstrip { h, er, t } => microstrip(w, h, er, t),
            LineGeometry::Stripline { h1, h2, er, t } => {
                // Two symmetric striplines in parallel, each with the track centred between its
                // near plane and that plane's mirror image.
                let za = stripline_symmetric(w, 2.0 * h1 + t, er, t);
                let zb = stripline_symmetric(w, 2.0 * h2 + t, er, t);
                (2.0 * za * zb / (za + zb), er)
            }
        };
        let zdiff = gap.map(|s| match *self {
            LineGeometry::Microstrip { h, .. } => 2.0 * z0 * (1.0 - 0.48 * (-0.96 * s / h).exp()),
            LineGeometry::Stripline { h1, h2, t, .. } => {
                let b = h1 + h2 + t;
                2.0 * z0 * (1.0 - 0.374 * (-2.9 * s / b).exp())
            }
        });
        LineResult {
            z0,
            eps_eff: eeff,
            delay_ps_per_mm: eeff.sqrt() / C_MM_PER_PS,
            zdiff,
        }
    }

    /// The width (mm) that gives `target` ohms single-ended, or differential with `gap`; none
    /// when no width between 0.02 mm and 30 times the dielectric does.
    pub fn width_for(&self, target: f64, gap: Option<f64>) -> Option<f64> {
        let z = |w: f64| {
            let r = self.line(w, gap);
            if gap.is_some() {
                r.zdiff.unwrap_or(r.z0)
            } else {
                r.z0
            }
        };
        let h = match *self {
            LineGeometry::Microstrip { h, .. } => h,
            LineGeometry::Stripline { h1, h2, .. } => h1.min(h2),
        };
        let (mut lo, mut hi) = (0.02, 30.0 * h);
        // Impedance falls as the track widens.
        if z(lo) < target || z(hi) > target {
            return None;
        }
        for _ in 0..80 {
            let mid = (lo + hi) / 2.0;
            if z(mid) > target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Some((lo + hi) / 2.0)
    }

    /// The gap (mm) that gives `target` ohms differential with tracks `w` wide; none when no gap
    /// from 0.02 mm to 20 times the dielectric does.
    pub fn gap_for(&self, target: f64, w: f64) -> Option<f64> {
        let z = |s: f64| self.line(w, Some(s)).zdiff.unwrap_or(0.0);
        let h = match *self {
            LineGeometry::Microstrip { h, .. } => h,
            LineGeometry::Stripline { h1, h2, .. } => h1 + h2,
        };
        let (mut lo, mut hi) = (0.02, 20.0 * h);
        // Differential impedance rises as the gap widens.
        if z(lo) > target || z(hi) < target {
            return None;
        }
        for _ in 0..80 {
            let mid = (lo + hi) / 2.0;
            if z(mid) < target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Some((lo + hi) / 2.0)
    }
}

/// Rounds to the nearest µm (mm in, mm out), for results people read.
pub fn um(mm: f64) -> f64 {
    (mm * 1000.0).round() / 1000.0
}

/// A width in mm from nm.
pub fn mm(n: Nm) -> f64 {
    n.0 as f64 / 1e6
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    /// The exact zero-thickness symmetric stripline (Cohn): Z0 = 30π/√εr · K(k)/K(k'), with
    /// k = sech(πw/2b). K by the arithmetic-geometric mean.
    fn cohn(w: f64, b: f64, er: f64) -> f64 {
        fn ellip_k(k: f64) -> f64 {
            let (mut a, mut g) = (1.0, (1.0 - k * k).sqrt());
            for _ in 0..40 {
                let (na, ng) = ((a + g) / 2.0, (a * g).sqrt());
                a = na;
                g = ng;
            }
            std::f64::consts::PI / (2.0 * a)
        }
        let k = 1.0 / (std::f64::consts::PI * w / (2.0 * b)).cosh();
        let kp = (1.0 - k * k).sqrt();
        30.0 * std::f64::consts::PI / er.sqrt() * ellip_k(k) / ellip_k(kp)
    }

    #[test]
    fn air_microstrip_with_equal_width_and_height_is_about_126_ohms() {
        // The standard figure for w/h = 1 in air, thin copper.
        let g = LineGeometry::Microstrip {
            h: 1.0,
            er: 1.0,
            t: 0.0,
        };
        let r = g.line(1.0, None);
        assert!(close(r.z0, 126.5, 1.5), "{}", r.z0);
        assert!(close(r.eps_eff, 1.0, 1e-9));
    }

    #[test]
    fn fifty_ohms_on_a_standard_board_is_about_three_millimetres() {
        // 1.51 mm FR-4 (εr 4.5), 35 µm copper: about 2.8 to 3.0 mm, as every calculator says.
        let g = Stackup::default_two_layer().geometry("F.Cu").unwrap();
        let w = g.width_for(50.0, None).unwrap();
        assert!((2.6..=3.1).contains(&w), "{w}");
        let r = g.line(w, None);
        assert!(close(r.z0, 50.0, 0.01));
        // Microstrip on FR-4: εeff between 3.2 and 3.6, about 6 ps/mm.
        assert!((3.2..=3.6).contains(&r.eps_eff), "{}", r.eps_eff);
        assert!((5.9..=6.4).contains(&r.delay_ps_per_mm), "{}", r.delay_ps_per_mm);
    }

    #[test]
    fn thin_stripline_matches_the_exact_formula() {
        for (w, b) in [(0.1, 0.5), (0.2, 0.5), (0.15, 0.3), (0.4, 1.0)] {
            let wheeler = stripline_symmetric(w, b, 4.2, 0.0);
            let exact = cohn(w, b, 4.2);
            assert!(
                (wheeler - exact).abs() / exact < 0.01,
                "w {w} b {b}: {wheeler} vs {exact}"
            );
        }
    }

    #[test]
    fn a_centred_stripline_is_the_symmetric_one() {
        let g = LineGeometry::Stripline {
            h1: 0.2,
            h2: 0.2,
            er: 4.2,
            t: 0.0175,
        };
        let sym = stripline_symmetric(0.15, 0.4175, 4.2, 0.0175);
        assert!(close(g.line(0.15, None).z0, sym, 1e-9));
        // Off centre, nearer one plane: lower impedance.
        let off = LineGeometry::Stripline {
            h1: 0.1,
            h2: 0.3,
            er: 4.2,
            t: 0.0175,
        };
        assert!(off.line(0.15, None).z0 < sym);
    }

    #[test]
    fn a_pair_is_below_twice_one_track_and_rises_with_the_gap() {
        let g = Stackup::default_two_layer().geometry("F.Cu").unwrap();
        let near = g.line(0.5, Some(0.15)).zdiff.unwrap();
        let far = g.line(0.5, Some(2.0)).zdiff.unwrap();
        let single = g.line(0.5, None).z0;
        assert!(near < far && far < 2.0 * single, "{near} {far} {single}");
        let s = g.gap_for(near, 0.5).unwrap();
        assert!(close(s, 0.15, 0.001), "{s}");
        let w = g.width_for(90.0, Some(0.2)).unwrap();
        assert!(close(g.line(w, Some(0.2)).zdiff.unwrap(), 90.0, 0.01));
    }

    #[test]
    fn geometry_follows_the_stackup() {
        let s = Stackup {
            layers: vec![
                StackLayer::Copper {
                    name: "F.Cu".into(),
                    thickness_mm: 0.035,
                },
                StackLayer::Dielectric {
                    name: "d1".into(),
                    thickness_mm: 0.1,
                    epsilon_r: 4.4,
                    loss_tangent: 0.02,
                    material: "prepreg".into(),
                },
                StackLayer::Copper {
                    name: "In1.Cu".into(),
                    thickness_mm: 0.0152,
                },
                StackLayer::Dielectric {
                    name: "d2".into(),
                    thickness_mm: 0.5,
                    epsilon_r: 4.6,
                    loss_tangent: 0.02,
                    material: "core".into(),
                },
                StackLayer::Copper {
                    name: "In2.Cu".into(),
                    thickness_mm: 0.0152,
                },
                StackLayer::Dielectric {
                    name: "d3".into(),
                    thickness_mm: 0.1,
                    epsilon_r: 4.4,
                    loss_tangent: 0.02,
                    material: "prepreg".into(),
                },
                StackLayer::Copper {
                    name: "B.Cu".into(),
                    thickness_mm: 0.035,
                },
            ],
            source: "board",
        };
        assert_eq!(s.copper_layers(), ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]);
        assert!(matches!(s.geometry("F.Cu"), Some(LineGeometry::Microstrip { h, .. }) if close(h, 0.1, 1e-9)));
        match s.geometry("In1.Cu") {
            Some(LineGeometry::Stripline { h1, h2, er, .. }) => {
                assert!(close(h1, 0.1, 1e-9) && close(h2, 0.5, 1e-9));
                assert!(close(er, (0.1 * 4.4 + 0.5 * 4.6) / 0.6, 1e-9));
            }
            other => panic!("{other:?}"),
        }
        assert!(s.geometry("In9.Cu").is_none());
        assert!(close(s.thickness_mm(), 0.8004, 1e-9));
    }
}
