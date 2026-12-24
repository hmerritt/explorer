//! CSS uses homogeneous column vectors. Keep all four coordinates until a
//! flattening boundary or the final projection of an individual line/image.
use resvg::tiny_skia::Transform;
use std::{collections::BTreeMap, ops::Mul};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Matrix([[f32; 4]; 4]);
impl Mul for Matrix {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self {
        Self(std::array::from_fn(|r| {
            std::array::from_fn(|c| (0..4).map(|k| self.0[r][k] * rhs.0[k][c]).sum())
        }))
    }
}
impl Matrix {
    pub const ID: Self = Self([
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., 1., 0.],
        [0., 0., 0., 1.],
    ]);
    // The parent has flattened its descendants. Keep the projected X/Y/W,
    // but allow a new inner 3D context to compare its own local depths.
    pub fn with_local_depth(mut self, local: Self) -> Self {
        self.0[2] = local.0[2];
        self
    }
    pub fn shift(x: f32, y: f32, z: f32) -> Self {
        let mut m = Self::ID;
        m.0[0][3] = x;
        m.0[1][3] = y;
        m.0[2][3] = z;
        m
    }
    fn scale(x: f32, y: f32, z: f32) -> Self {
        let mut m = Self::ID;
        m.0[0][0] = x;
        m.0[1][1] = y;
        m.0[2][2] = z;
        m
    }
    fn perspective(d: f32) -> Option<Self> {
        if d < 0. {
            return None;
        }
        let mut m = Self::ID;
        m.0[3][2] = -1. / d.max(1.);
        Some(m)
    }
    fn rotate(x: f32, y: f32, z: f32, degrees: f32) -> Option<Self> {
        let norm = x.hypot(y).hypot(z);
        if norm == 0. {
            return None;
        }
        let (x, y, z) = (x / norm, y / norm, z / norm);
        let (s, c) = degrees.to_radians().sin_cos();
        let d = 1. - c;
        Some(Self([
            [c + x * x * d, x * y * d - z * s, x * z * d + y * s, 0.],
            [x * y * d + z * s, c + y * y * d, y * z * d - x * s, 0.],
            [x * z * d - y * s, y * z * d + x * s, c + z * z * d, 0.],
            [0., 0., 0., 1.],
        ]))
    }
    fn valid(self) -> Option<Self> {
        self.0
            .iter()
            .flatten()
            .all(|v| v.is_finite() && v.abs() <= 1e7)
            .then_some(self)
    }

    // In projected coordinates Z/W is affine in X/W and Y/W. Derive
    // its slopes at the origin once, before page scaling and scrolling.
    pub fn depth(self) -> Option<[f32; 3]> {
        let (x, y, z, plane) = self.project(0., 0., 1.)?;
        let [_, _, row, w] = self.0;
        let dx = (row[0] - z * w[0]) / w[3];
        let dy = (row[1] - z * w[1]) / w[3];
        let inverse = plane.inverse().t;
        let a = dx * inverse.sx + dy * inverse.ky;
        let b = dx * inverse.kx + dy * inverse.sy;
        Some([a, b, z - a * x - b * y])
    }
    pub fn project(self, x: f32, y: f32, scale: f32) -> Option<(f32, f32, f32, Plane)> {
        let [a, b, z, w] = (self * Self::shift(x / scale, y / scale, 0.)).valid()?.0;
        if w[3] < 0.001 {
            return None;
        }
        let (u, v) = (a[3] / w[3], b[3] / w[3]);
        let t = Transform::from_row(
            (a[0] - u * w[0]) / w[3],
            (b[0] - v * w[0]) / w[3],
            (a[1] - u * w[1]) / w[3],
            (b[1] - v * w[1]) / w[3],
            0.,
            0.,
        );
        if [t.sx, t.sy, t.kx, t.ky]
            .iter()
            .any(|n| !n.is_finite() || n.abs() > 32.)
            || (t.sx * t.sy - t.kx * t.ky).abs() < 0.0001
        {
            return None;
        }
        Some((
            u * scale,
            v * scale,
            z[3] / w[3],
            Plane {
                t,
                p: w[0] / w[3] / scale,
                q: w[1] / w[3] / scale,
            },
        ))
    }
}

/// Homography relative to a projected item origin. Translation is tracked
/// separately so scroll and spread offsets never change the projection.
#[derive(Clone, Copy, Debug)]
pub(super) struct Plane {
    pub t: Transform,
    p: f32,
    q: f32,
}
impl Plane {
    pub fn affine(&self) -> bool {
        self.p == 0. && self.q == 0.
    }
    pub fn identity(&self) -> bool {
        self.affine() && self.t.is_identity()
    }
    pub fn reflected(&self) -> bool {
        self.t.sx * self.t.sy < self.t.kx * self.t.ky
    }
    pub fn map(&self, x: f32, y: f32) -> (f32, f32) {
        let w = 1. + self.p * x + self.q * y;
        (
            (self.t.sx * x + self.t.kx * y) / w,
            (self.t.ky * x + self.t.sy * y) / w,
        )
    }
    pub fn inverse(self) -> Self {
        let t = self.t.invert().expect("checked projection");
        Self {
            t,
            p: -(self.p * t.sx + self.q * t.ky),
            q: -(self.p * t.kx + self.q * t.sy),
        }
    }
    pub fn visible(&self, w: f32, h: f32) -> bool {
        1. + (self.p * w).min(0.) + (self.q * h).min(0.) > 0.01
    }
    pub fn bounds(&self, w: f32, h: f32) -> (f32, f32, f32, f32) {
        let (mut l, mut t, mut r, mut b) = (0f32, 0f32, 0f32, 0f32);
        for (x, y) in [self.map(w, 0.), self.map(0., h), self.map(w, h)] {
            l = l.min(x);
            t = t.min(y);
            r = r.max(x);
            b = b.max(y);
        }
        (l, t, r - l, b - t)
    }
}
fn number(s: &str) -> Option<f32> {
    s.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && v.abs() <= 65536.)
}
fn length(s: &str, full: f32) -> Option<f32> {
    if let Some(p) = s.strip_suffix('%') {
        Some(number(p)? * full / 100.)
    } else {
        number(s.strip_suffix("px").unwrap_or(s))
    }
}
fn angle(s: &str) -> Option<f32> {
    for (suffix, k) in [
        ("grad", 0.9),
        ("deg", 1.),
        ("turn", 360.),
        ("rad", 180. / std::f32::consts::PI),
    ] {
        if let Some(n) = s.strip_suffix(suffix) {
            return Some(number(n)? * k);
        }
    }
    (number(s)? == 0.).then_some(0.)
}

fn depth(s: &str) -> Option<f32> {
    if s.ends_with('%') {
        return None;
    }
    length(s, 0.)
}
fn operation(name: &str, args: &[&str], w: f32, h: f32) -> Option<Matrix> {
    let tx = |x, y| Matrix::shift(x, y, 0.);
    let scale = |x, y| Matrix::scale(x, y, 1.);
    let skew = |x: f32, y: f32| {
        let mut m = Matrix::ID;
        m.0[0][1] = x.to_radians().tan();
        m.0[1][0] = y.to_radians().tan();
        m
    };
    Some(match (name, args) {
        ("perspective", [d]) => Matrix::perspective(depth(d)?)?,
        ("translatez", [z]) => Matrix::shift(0., 0., depth(z)?),
        ("translate3d", [x, y, z]) => Matrix::shift(length(x, w)?, length(y, h)?, depth(z)?),
        ("scalez", [z]) => Matrix::scale(1., 1., number(z)?),
        ("scale3d", [x, y, z]) => Matrix::scale(number(x)?, number(y)?, number(z)?),
        ("rotate" | "rotatez", [a]) => Matrix::rotate(0., 0., 1., angle(a)?)?,
        ("rotatex", [a]) => Matrix::rotate(1., 0., 0., angle(a)?)?,
        ("rotatey", [a]) => Matrix::rotate(0., 1., 0., angle(a)?)?,
        ("rotate3d", [x, y, z, a]) => {
            Matrix::rotate(number(x)?, number(y)?, number(z)?, angle(a)?)?
        }
        ("matrix3d", args) if args.len() == 16 => {
            let mut m = Matrix::ID;
            for (i, n) in args.iter().enumerate() {
                m.0[i % 4][i / 4] = number(n)?;
            }
            m
        }
        ("matrix", [a, b, c, d, x, y]) => Matrix([
            [number(a)?, number(c)?, 0., number(x)?],
            [number(b)?, number(d)?, 0., number(y)?],
            [0., 0., 1., 0.],
            [0., 0., 0., 1.],
        ]),
        ("translate" | "translatex", [x]) => tx(length(x, w)?, 0.),
        ("translatey", [y]) => tx(0., length(y, h)?),
        ("translate", [x, y]) => tx(length(x, w)?, length(y, h)?),
        ("scale", [s]) => scale(number(s)?, number(s)?),
        ("scale", [x, y]) => scale(number(x)?, number(y)?),
        ("scalex", [x]) => scale(number(x)?, 1.),
        ("scaley", [y]) => scale(1., number(y)?),
        ("skew" | "skewx", [a]) => skew(angle(a)?, 0.),
        ("skewy", [a]) => skew(0., angle(a)?),
        ("skew", [a, b]) => skew(angle(a)?, angle(b)?),

        _ => return None,
    })
}

type Css = BTreeMap<String, String>;
pub fn prop<'a>(css: &'a Css, key: &str) -> Option<&'a str> {
    css.get(key)
        .or_else(|| css.get(&format!("-webkit-{key}")))
        .map(String::as_str)
}
fn origin(s: &str, w: f32, h: f32) -> Option<(f32, f32, f32)> {
    let mut parts = s.split_whitespace();
    let mut x = parts.next()?;
    let mut y = parts.next().unwrap_or("center");
    let z = parts.next().map_or(Some(0.), depth)?;
    if parts.next().is_some() {
        return None;
    }
    if matches!(x, "top" | "bottom") || matches!(y, "left" | "right") {
        std::mem::swap(&mut x, &mut y);
    }
    let ox = match x {
        "left" => 0.,
        "center" => w / 2.,
        "right" => w,
        _ => length(x, w)?,
    };
    let oy = match y {
        "top" => 0.,
        "center" => h / 2.,
        "bottom" => h,
        _ => length(y, h)?,
    };

    Some((ox, oy, z))
}
pub(super) fn parse(css: &Css, w: f32, h: f32) -> Option<Matrix> {
    let mut tail = prop(css, "transform").unwrap_or("none").trim();
    if tail == "none" {
        return Some(Matrix::ID);
    }
    if tail.len() > 2048 || tail.is_empty() {
        return None;
    }
    let (ox, oy, oz) = origin(prop(css, "transform-origin").unwrap_or("center"), w, h)?;
    let mut t = Matrix::shift(ox, oy, oz);
    for _ in 0..32 {
        let (name, rest) = tail.split_once('(')?;
        let (args, rest) = rest.split_once(')')?;
        if args.split(',').any(|s| s.trim().is_empty()) {
            return None;
        }
        let args = args
            .split([',', ' ', '\t', '\n', '\r'])
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();

        t = (t * operation(name.trim(), &args, w, h)?).valid()?;
        tail = rest.trim_start();
        if tail.is_empty() {
            return (t * Matrix::shift(-ox, -oy, -oz)).valid();
        }
    }
    None
}
pub(super) fn children(css: &Css, w: f32, h: f32) -> Option<Matrix> {
    let mut m = if super::stacking::preserves_depth(css) {
        Matrix::ID
    } else {
        Matrix::scale(1., 1., 0.)
    };
    if let Some(d) = prop(css, "perspective").filter(|d| *d != "none") {
        let (x, y, _) = origin(prop(css, "perspective-origin").unwrap_or("center"), w, h)?;
        m = m
            * Matrix::shift(x, y, 0.)
            * Matrix::perspective(depth(d)?)?
            * Matrix::shift(-x, -y, 0.);
    }
    m.valid()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn transform(s: &str) -> Matrix {
        parse(
            &Css::from([
                ("transform".into(), s.into()),
                ("transform-origin".into(), "left top".into()),
            ]),
            400.,
            300.,
        )
        .unwrap()
    }
    #[test]
    fn projection_round_trips_and_respects_flattening() {
        let parent = transform("perspective(400px)");
        let child = transform("rotate3d(0,1,0,45deg) translate3d(0,0,20px) scale3d(1,1,2)");
        let flat = parent * children(&Css::new(), 400., 300.).unwrap() * child;
        let nested = parent
            * children(
                &Css::from([("transform-style".into(), "preserve-3d".into())]),
                400.,
                300.,
            )
            .unwrap()
            * child;
        assert!(flat.project(0., 0., 1.).unwrap().3.affine());
        let (x, y, _, p) = nested.project(24., 36., 1.5).unwrap();
        assert!(!p.affine());
        let (u, v) = p.map(100., 30.);
        let (a, b, ..) = nested.project(124., 66., 1.5).unwrap();
        assert!((x + u - a).abs() < 0.001 && (y + v - b).abs() < 0.001);
        let (s, t) = p.inverse().map(u, v);
        assert!((s - 100.).abs() < 0.001 && (t - 30.).abs() < 0.001);
        assert!(
            transform("perspective(100px) translatez(110px)")
                .project(0., 0., 1.)
                .is_none()
        );
        assert!(
            transform("rotatex(180deg)")
                .project(0., 0., 1.)
                .unwrap()
                .3
                .reflected()
        );
        let m = transform("matrix3d(1,0,0,0, 0,1,0,0, 0,0,1,-0.0025, 0,0,0,1) translatez(100px)");
        assert!((m.project(60., 0., 1.).unwrap().0 - 80.).abs() < 0.001);
    }
}
