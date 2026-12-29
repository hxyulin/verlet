//! Flat-shaded drawing with an orthographic camera. Every face is an affine
//! copy of a unit square or octagon, so two retained paths draw the whole arm.
use super::{JOINTS, Link, Trust};
use crate::plot::Color;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, TAU};

type V3 = [f64; 3];
type Point = [f32; 2];

const EPS: f64 = 1e-6;
const X: V3 = [1., 0., 0.];
/// Model units visible across the shorter side at zoom 1.
const EXTENT: f64 = 3.3;
const TARGET: V3 = [0.45, 0., 0.85];
const LIGHT: V3 = [0.35, -0.48, 0.8];

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn scale(a: V3, k: f64) -> V3 {
    a.map(|v| v * k)
}
fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}
fn unit(i: usize) -> V3 {
    std::array::from_fn(|k| f64::from(u8::from(k == i)))
}
/// Right-hand rotation of `v` about a unit axis.
fn rotate(v: V3, axis: V3, angle: f64) -> V3 {
    let (sin, cos) = angle.sin_cos();
    add(
        add(scale(v, cos), scale(cross(axis, v), sin)),
        scale(axis, dot(axis, v) * (1. - cos)),
    )
}

/// A revolute joint in its parent's frame. The link carries `parts`.
pub struct Joint {
    pub name: &'static str,
    /// The axis in the parent frame. Positive angles follow the right-hand rule.
    pub axis_name: &'static str,
    pub positive: &'static str,
    origin: V3,
    axis: V3,
    parts: &'static [Part],
}

struct Part {
    center: V3,
    half: V3,
    /// An octagonal barrel around this local axis instead of a box.
    barrel: Option<usize>,
}

const fn block(center: V3, half: V3) -> Part {
    Part {
        center,
        half,
        barrel: None,
    }
}
const fn barrel(center: V3, half: V3, axis: usize) -> Part {
    Part {
        center,
        half,
        barrel: Some(axis),
    }
}

static BASE: [Part; 1] = [barrel([0., 0., 0.1], [0.46, 0.46, 0.1], 2)];

/// X points forward, Y left and Z up. At zero the arm reaches along X.
pub static ARM: [Joint; JOINTS] = [
    Joint {
        name: "Yaw",
        axis_name: "+Z",
        positive: "turns left",
        origin: [0., 0., 0.2],
        axis: [0., 0., 1.],
        parts: &[
            barrel([0., 0., 0.08], [0.36, 0.36, 0.08], 2),
            block([0., 0.27, 0.42], [0.17, 0.06, 0.26]),
            block([0., -0.27, 0.42], [0.17, 0.06, 0.26]),
        ],
    },
    Joint {
        name: "Shoulder",
        axis_name: "−Y",
        positive: "raises the arm",
        origin: [0., 0., 0.52],
        axis: [0., -1., 0.],
        parts: &[
            barrel([0.; 3], [0.18, 0.2, 0.18], 1),
            block([0.56, 0., 0.], [0.38, 0.1, 0.09]),
        ],
    },
    Joint {
        name: "Elbow",
        axis_name: "−Y",
        positive: "raises the forearm",
        origin: [1.09, 0., 0.],
        axis: [0., -1., 0.],
        parts: &[
            barrel([0.; 3], [0.15, 0.15, 0.15], 1),
            block([0.42, 0., 0.], [0.27, 0.08, 0.07]),
            block([0.73, 0., 0.], [0.04, 0.15, 0.09]),
            block([0.87, 0.11, 0.], [0.1, 0.03, 0.05]),
            block([0.87, -0.11, 0.], [0.1, 0.03, 0.05]),
        ],
    },
];

#[derive(Clone, Copy, Debug)]
struct Frame {
    /// Images of the local X, Y and Z axes.
    basis: [V3; 3],
    origin: V3,
}

impl Frame {
    const WORLD: Self = Self {
        basis: [X, [0., 1., 0.], [0., 0., 1.]],
        origin: [0.; 3],
    };

    fn direction(&self, v: V3) -> V3 {
        (0..3).fold([0.; 3], |sum, i| add(sum, scale(self.basis[i], v[i])))
    }
    fn point(&self, v: V3) -> V3 {
        add(self.origin, self.direction(v))
    }
    fn child(&self, joint: &Joint, angle: f64) -> Self {
        Self {
            basis: std::array::from_fn(|i| self.direction(rotate(unit(i), joint.axis, angle))),
            origin: self.point(joint.origin),
        }
    }
}

/// The moving frame of each link, from the base outwards.
fn frames(links: &[Link; JOINTS]) -> [Frame; JOINTS] {
    let mut parent = Frame::WORLD;
    std::array::from_fn(|i| {
        parent = parent.child(&ARM[i], links[i].angle);
        parent
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub yaw: f64,
    pub pitch: f64,
    pub zoom: f64,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: -1.05,
            pitch: 0.38,
            zoom: 1.,
        }
    }
}

impl Camera {
    /// Moves the surface nearest the viewer with the pointer.
    pub fn orbit(self, delta: [f32; 2]) -> Self {
        Self {
            yaw: (self.yaw - f64::from(delta[0]) * 0.01).rem_euclid(TAU),
            pitch: (self.pitch + f64::from(delta[1]) * 0.01).clamp(-0.2, FRAC_PI_2 - 0.02),
            ..self
        }
    }
    pub fn magnify(self, factor: f64) -> Self {
        Self {
            zoom: (self.zoom * factor).clamp(0.4, 4.),
            ..self
        }
    }
    fn eye(self) -> V3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        [cp * cy, cp * sy, sp]
    }
}

struct Projection {
    right: V3,
    up: V3,
    eye: V3,
    center: [f64; 2],
    scale: f64,
}

impl Projection {
    fn new(camera: Camera, [x, y, width, height]: [f32; 4]) -> Self {
        let eye = camera.eye();
        let right = [-camera.yaw.sin(), camera.yaw.cos(), 0.];
        let [w, h] = [width, height].map(f64::from);
        Self {
            right,
            up: cross(eye, right),
            eye,
            center: [f64::from(x) + w / 2., f64::from(y) + h / 2.],
            scale: w.min(h) / EXTENT * camera.zoom,
        }
    }
    fn direction(&self, v: V3) -> Point {
        [
            (dot(v, self.right) * self.scale) as f32,
            (-dot(v, self.up) * self.scale) as f32,
        ]
    }
    fn point(&self, v: V3) -> Point {
        let [x, y] = self.direction(add(v, scale(TARGET, -1.)));
        [x + self.center[0] as f32, y + self.center[1] as f32]
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Outline {
    Square,
    Octagon,
}

struct Face {
    outline: Outline,
    center: V3,
    u: V3,
    v: V3,
    normal: V3,
}

impl Face {
    fn corners(&self) -> Vec<V3> {
        let at = |a: f64, b: f64| add(self.center, add(scale(self.u, a), scale(self.v, b)));
        match self.outline {
            Outline::Square => [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
                .map(|(a, b)| at(a, b))
                .to_vec(),
            Outline::Octagon => octagon().map(|[a, b]| at(a, b)).collect(),
        }
    }
    fn transform(&self, view: &Projection) -> [f32; 6] {
        let [ux, uy] = view.direction(self.u);
        let [vx, vy] = view.direction(self.v);
        let [x, y] = view.point(self.center);
        [ux, uy, vx, vy, x, y]
    }
}

fn octagon() -> impl Iterator<Item = [f64; 2]> {
    (0..8).map(|i| {
        let (sin, cos) = (f64::from(i) * FRAC_PI_4).sin_cos();
        [cos, sin]
    })
}

/// A convex body in world space.
struct Solid {
    faces: Vec<Face>,
    corners: Vec<V3>,
    depth: f64,
    trust: Trust,
}

impl Solid {
    fn new(part: &Part, frame: &Frame, eye: V3, trust: Trust) -> Self {
        let mut faces = Vec::new();
        let mut push = |outline, offset: V3, u: V3, v: V3, normal: V3| {
            faces.push(Face {
                outline,
                center: frame.point(add(part.center, offset)),
                u: frame.direction(u),
                v: frame.direction(v),
                normal: frame.direction(normal),
            });
        };
        for i in 0..3 {
            let (j, k) = ((i + 1) % 3, (i + 2) % 3);
            let [a, b, c] = [i, j, k].map(|n| scale(unit(n), part.half[n]));
            let outline = match part.barrel {
                None => Outline::Square,
                Some(axis) if axis == i => Outline::Octagon,
                Some(_) => continue,
            };
            for sign in [-1., 1.] {
                push(outline, scale(a, sign), b, c, scale(unit(i), sign));
            }
            if part.barrel.is_none() {
                continue;
            }
            let (sin, cos) = (FRAC_PI_4 / 2.).sin_cos();
            for n in 0..8 {
                let turn = (f64::from(n) + 0.5) * FRAC_PI_4;
                let out = add(scale(b, turn.cos()), scale(c, turn.sin()));
                let along = add(scale(b, -turn.sin()), scale(c, turn.cos()));
                let normal = add(scale(unit(j), turn.cos()), scale(unit(k), turn.sin()));
                push(
                    Outline::Square,
                    scale(out, cos),
                    a,
                    scale(along, sin),
                    normal,
                );
            }
        }
        Self {
            corners: faces.iter().flat_map(Face::corners).collect(),
            faces,
            depth: dot(frame.point(part.center), eye),
            trust,
        }
    }

    /// Whether a face of either body separates them with `self` on the viewer's
    /// side. Then `other` has to be painted first.
    fn covers(&self, other: &Self, eye: V3) -> bool {
        let beyond = |face: &Face| {
            other
                .corners
                .iter()
                .all(|&p| dot(add(p, scale(face.center, -1.)), face.normal) >= -EPS)
        };
        self.faces
            .iter()
            .any(|f| dot(f.normal, eye) < -EPS && beyond(f))
            || other.faces.iter().any(|f| {
                dot(f.normal, eye) > EPS
                    && self
                        .corners
                        .iter()
                        .all(|&p| dot(add(p, scale(f.center, -1.)), f.normal) >= -EPS)
            })
    }
}

/// Farthest first. Separating faces decide the order of neighbours. Depth
/// breaks ties and the rare cycle.
fn paint_order(solids: &[Solid], eye: V3) -> Vec<usize> {
    let covers: Vec<Vec<bool>> = solids
        .iter()
        .map(|a| solids.iter().map(|b| a.covers(b, eye)).collect())
        .collect();
    let mut left: Vec<usize> = (0..solids.len()).collect();
    let mut order = Vec::with_capacity(solids.len());
    while !left.is_empty() {
        let farthest = |blocked: bool| {
            (0..left.len())
                .filter(|&n| {
                    blocked
                        || left
                            .iter()
                            .all(|&q| !covers[left[n]][q] || covers[q][left[n]])
                })
                .min_by(|&a, &b| solids[left[a]].depth.total_cmp(&solids[left[b]].depth))
        };
        let next = farthest(false)
            .or_else(|| farthest(true))
            .expect("a remaining solid");
        order.push(left.remove(next));
    }
    order
}

fn solids(links: &[Link; JOINTS], eye: V3) -> Vec<Solid> {
    let frames = frames(links);
    let moving = (0..JOINTS).flat_map(|i| {
        let frame = frames[i];
        ARM[i]
            .parts
            .iter()
            .map(move |p| Solid::new(p, &frame, eye, links[i].trust))
    });
    BASE.iter()
        .map(|p| Solid::new(p, &Frame::WORLD, eye, Trust::Known))
        .chain(moving)
        .collect()
}

#[derive(Clone, PartialEq)]
pub struct Palette {
    pub body: Color,
    pub edge: Color,
    pub held: Color,
    pub unknown: Color,
    pub command: Color,
    pub grid: Color,
    pub joints: [Color; JOINTS],
}

#[derive(PartialEq)]
pub struct Scene {
    pub camera: Camera,
    pub measured: [Link; JOINTS],
    pub commanded: [Link; JOINTS],
    pub selected: usize,
    pub palette: Palette,
}

fn edges(solid: &Solid, view: &Projection, mut emit: impl FnMut(Point, Point)) {
    for face in solid.faces.iter().filter(|f| dot(f.normal, view.eye) > EPS) {
        let corners: Vec<_> = face.corners().iter().map(|&p| view.point(p)).collect();
        for (i, &a) in corners.iter().enumerate() {
            emit(a, corners[(i + 1) % corners.len()]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(degrees: [f64; JOINTS]) -> [Link; JOINTS] {
        degrees.map(|d| Link {
            angle: d.to_radians(),
            trust: Trust::Known,
        })
    }
    fn close(a: V3, b: V3) {
        assert!((0..3).all(|i| (a[i] - b[i]).abs() < 1e-9), "{a:?} != {b:?}");
    }

    #[test]
    fn positive_angles_match_the_directions_shown_beside_each_joint() {
        let tip = |angles| frames(&links(angles))[2].point(X);
        close(tip([0.; 3]), [2.09, 0., 0.72]);
        close(tip([90., 0., 0.]), [0., 2.09, 0.72]);
        close(tip([0., 90., 0.]), [0., 0., 0.72 + 2.09]);
        close(tip([0., 0., 90.]), [1.09, 0., 1.72]);
        // The elbow axis moves with both of its parents.
        close(tip([90., 90., -90.]), [0., 1., 0.72 + 1.09]);
    }

    #[test]
    fn the_camera_is_right_handed_and_z_points_up() {
        let view = Projection::new(Camera::default(), [0., 0., 100., 100.]);
        close(cross(view.right, view.up), view.eye);
        assert!(view.direction([0., 0., 1.])[1] < 0.);
    }

    #[test]
    fn neighbours_paint_from_back_to_front_when_centers_disagree() {
        // The long slab's center is nearer than the cube standing in front of it.
        let slab = block([1., 0., 0.], [2., 0.1, 1.]);
        let cube = block([-0.8, -0.3, 0.], [0.1, 0.1, 0.1]);
        let eye = [0.8, -0.6, 0.];
        let solids = [&slab, &cube].map(|p| Solid::new(p, &Frame::WORLD, eye, Trust::Known));
        assert!(solids[0].depth > solids[1].depth);
        assert_eq!(paint_order(&solids, eye), [0, 1]);
        let behind = [-0.8, 0.6, 0.];
        let solids = [&slab, &cube].map(|p| Solid::new(p, &Frame::WORLD, behind, Trust::Known));
        assert_eq!(paint_order(&solids, behind), [1, 0]);
    }
}
// RXUI03-STUB A Scene::paint
