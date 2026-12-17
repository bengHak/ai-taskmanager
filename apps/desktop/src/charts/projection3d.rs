//! Pure-Rust 3D projection camera, damping, O(N) quadrant painter's order,
//! architectural shading, and exact 2D convex-quad picking.
//!
//! Shared cleanly by Chart 2-1 (3D Usage Skyline) and Chart 2-2 (Session 3D Cluster).
use gpui::{Pixels, Point, point, px};

pub const MIN_PITCH: f32 = 0.21; // ~12 deg
pub const MAX_PITCH: f32 = 1.42; // ~81 deg
pub const MIN_ZOOM: f32 = 0.65;
pub const MAX_ZOOM: f32 = 2.40;
const DAMP_TAU_SEC: f32 = 0.075;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }

    pub fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    pub fn cross(self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    pub fn normalize(self) -> Self {
        let len = (self.x * self.x + self.y * self.y + self.z * self.z).sqrt();
        if len > 1e-6 {
            Self::new(self.x / len, self.y / len, self.z / len)
        } else {
            Self::new(0.0, 0.0, 1.0)
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectionMode {
    #[default]
    Isometric,
    Perspective,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraPreset {
    Iso,
    Top,
    Front,
    Side,
}

impl CameraPreset {
    pub const fn angles(self) -> (f32, f32, f32) {
        match self {
            // (yaw_rad, pitch_rad, zoom)
            Self::Iso => (-0.66, 0.58, 1.0),
            Self::Top => (0.0, 1.38, 1.02),
            Self::Front => (-0.08, 0.30, 1.05),
            Self::Side => (-1.48, 0.36, 1.02),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Camera3D {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub persp_blend: f32,
    pub target_yaw: f32,
    pub target_pitch: f32,
    pub target_zoom: f32,
    pub mode: ProjectionMode,
    pub center: Vec3,
    pub distance: f32,
    pub screen_offset: (f32, f32),
}

impl Default for Camera3D {
    fn default() -> Self {
        let (yaw, pitch, zoom) = CameraPreset::Iso.angles();
        Self {
            yaw,
            pitch,
            zoom,
            persp_blend: 0.0,
            target_yaw: yaw,
            target_pitch: pitch,
            target_zoom: zoom,
            mode: ProjectionMode::Isometric,
            center: Vec3::new(0.0, 0.24, 0.0),
            distance: 4.2,
            screen_offset: (0., 0.),
        }
    }
}

impl Camera3D {
    pub fn apply_preset(&mut self, preset: CameraPreset, reduced: bool) {
        let (yaw, pitch, zoom) = preset.angles();
        self.target_yaw = yaw;
        self.target_pitch = pitch.clamp(MIN_PITCH, MAX_PITCH);
        self.target_zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if reduced {
            self.snap();
        }
    }

    pub fn set_mode(&mut self, mode: ProjectionMode, reduced: bool) {
        self.mode = mode;
        if reduced {
            self.persp_blend = match mode {
                ProjectionMode::Isometric => 0.0,
                ProjectionMode::Perspective => 1.0,
            };
        }
    }

    pub fn orbit_drag(&mut self, dx_px: f32, dy_px: f32, reduced: bool) {
        // Orbit the eye opposite the drag so the near side follows the pointer.
        self.target_yaw -= dx_px * 0.0085;
        self.target_pitch = (self.target_pitch + dy_px * 0.0075).clamp(MIN_PITCH, MAX_PITCH);
        if reduced {
            self.snap();
        }
    }

    pub fn zoom_by(&mut self, delta: f32, reduced: bool) {
        self.target_zoom = (self.target_zoom * (1.0 + delta)).clamp(MIN_ZOOM, MAX_ZOOM);
        if reduced {
            self.snap();
        }
    }

    pub fn snap(&mut self) {
        self.yaw = self.target_yaw;
        self.pitch = self.target_pitch;
        self.zoom = self.target_zoom;
        self.persp_blend = match self.mode {
            ProjectionMode::Isometric => 0.0,
            ProjectionMode::Perspective => 1.0,
        };
    }

    /// Advance exponential camera damping; returns `true` only while motion remains.
    pub fn step(&mut self, dt_sec: f32, reduced: bool) -> bool {
        let target_persp = match self.mode {
            ProjectionMode::Isometric => 0.0,
            ProjectionMode::Perspective => 1.0,
        };
        if reduced {
            self.snap();
            return false;
        }
        let blend = 1.0 - (-dt_sec.clamp(0.0, 0.1) / DAMP_TAU_SEC).exp();
        self.yaw += (self.target_yaw - self.yaw) * blend;
        self.pitch += (self.target_pitch - self.pitch) * blend;
        self.zoom += (self.target_zoom - self.zoom) * blend;
        self.persp_blend += (target_persp - self.persp_blend) * blend;

        let moving = (self.target_yaw - self.yaw).abs() > 1e-4
            || (self.target_pitch - self.pitch).abs() > 1e-4
            || (self.target_zoom - self.zoom).abs() > 1e-4
            || (target_persp - self.persp_blend).abs() > 1e-4;
        if !moving {
            self.snap();
        }
        moving
    }

    /// Camera basis `(eye, right, up, forward)` in right-handed Y-up world space.
    pub fn basis(&self) -> (Vec3, Vec3, Vec3, Vec3) {
        let cp = self.pitch.cos();
        let sp = self.pitch.sin();
        let cy = self.yaw.cos();
        let sy = self.yaw.sin();
        let eye_offset = Vec3::new(
            self.distance * cp * sy,
            self.distance * sp,
            self.distance * cp * cy,
        );
        let eye = Vec3::new(
            self.center.x + eye_offset.x,
            self.center.y + eye_offset.y,
            self.center.z + eye_offset.z,
        );
        let forward = self.center.sub(eye).normalize();
        let world_up = Vec3::new(0.0, 1.0, 0.0);
        let right = forward.cross(world_up).normalize();
        let up = right.cross(forward).normalize();
        (eye, right, up, forward)
    }

    /// Project a world-space coordinate into plot-local pixels `(x, y)` plus camera depth.
    pub fn project_local(&self, world: Vec3, width: f32, height: f32) -> ((f32, f32), f32) {
        let (eye, right, up, forward) = self.basis();
        let rel = world.sub(eye);
        let cx = rel.dot(right);
        let cy = rel.dot(up);
        let cz = rel.dot(forward).max(0.25);

        // Smooth blend between orthographic (scale = 1) and perspective (fov ~38 deg).
        let ortho_scale = 1.0 / 2.65;
        let persp_scale = (1.0 / (19.0_f32.to_radians()).tan()) / cz / 2.05;
        let scale_factor = ortho_scale + (persp_scale - ortho_scale) * self.persp_blend;

        let unit = width.min(height * 1.38) * 0.88 * self.zoom;
        let sx = width * 0.5 + cx * scale_factor * unit + self.screen_offset.0;
        let sy = height * 0.54 - cy * scale_factor * unit + self.screen_offset.1;
        ((sx, sy), cz)
    }

    pub fn project_px(
        &self,
        world: Vec3,
        origin: Point<Pixels>,
        width: f32,
        height: f32,
    ) -> (Point<Pixels>, f32) {
        let ((sx, sy), depth) = self.project_local(world, width, height);
        (origin + point(px(sx), px(sy)), depth)
    }

    /// Exact O(N) back-to-front grid traversal order `(reverse_x, reverse_z)` across
    /// all 4 yaw quadrants for axis-aligned prisms on a regular XZ floor grid.
    pub fn grid_painter_order(&self) -> (bool, bool) {
        let (_, _, _, forward) = self.basis();
        // If camera looks toward +X (`forward.x > 0`), farthest columns have largest X -> draw descending.
        (forward.x > 0.0, forward.z > 0.0)
    }

    /// Signs `(+1 or -1)` selecting the two side walls facing toward the camera.
    pub fn visible_face_signs(&self) -> (f32, f32) {
        let (eye, _, _, _) = self.basis();
        let to_eye_x = eye.x - self.center.x;
        let to_eye_z = eye.z - self.center.z;
        (
            if to_eye_x >= 0.0 { 1.0 } else { -1.0 },
            if to_eye_z >= 0.0 { 1.0 } else { -1.0 },
        )
    }
}

/// Architectural 3-face shading multiplier for hex color `0xRRGGBB`.
pub fn shade_rgb(hex: u32, factor: f32) -> u32 {
    let ch = |shift: u32| -> u32 {
        let v = ((hex >> shift) & 0xff) as f32 * factor;
        v.clamp(0.0, 255.0).round() as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Winding-agnostic point-in-convex-quad hit test using 4 2D cross products.
pub fn point_in_convex_quad(p: (f32, f32), quad: [(f32, f32); 4]) -> bool {
    let mut pos = 0u8;
    let mut neg = 0u8;
    for i in 0..4 {
        let a = quad[i];
        let b = quad[(i + 1) % 4];
        let cross = (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
        if cross > 1e-4 {
            pos += 1;
        } else if cross < -1e-4 {
            neg += 1;
        }
    }
    pos == 0 || neg == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orbit_tracks_the_near_side_from_rotated_views_with_and_without_damping() {
        for yaw in [-2.4_f32, -0.66, 0.9, 2.6] {
            for mode in [ProjectionMode::Isometric, ProjectionMode::Perspective] {
                for reduced in [false, true] {
                    let mut cam = Camera3D {
                        target_yaw: yaw,
                        target_pitch: 0.8,
                        mode,
                        ..Camera3D::default()
                    };
                    cam.snap();
                    let front = Vec3::new(yaw.sin(), cam.center.y, yaw.cos());
                    let project = |c: &Camera3D| c.project_local(front, 800., 400.).0;
                    let (x, y) = project(&cam);
                    cam.orbit_drag(-12., 9., reduced);
                    assert!((cam.target_yaw - yaw - 12. * 0.0085).abs() < 1e-6);
                    assert!((cam.target_pitch - 0.8 - 9. * 0.0075).abs() < 1e-6);
                    assert_eq!(cam.step(0.016, reduced), !reduced);
                    let (left, down) = project(&cam);
                    assert!(left < x && down > y);
                    assert_eq!(cam.zoom, 1.);
                    cam.orbit_drag(0., 1000., true);
                    assert_eq!(cam.pitch, MAX_PITCH);
                    cam.orbit_drag(0., -1000., true);
                    assert_eq!(cam.pitch, MIN_PITCH);
                }
            }
        }
    }

    #[test]
    fn grid_painter_order_sorts_back_to_front_in_all_four_yaw_quadrants() {
        let nx = 5usize;
        let nz = 5usize;
        for yaw_deg in [35.0_f32, 130.0, -140.0, -40.0] {
            let mut cam = Camera3D {
                target_yaw: yaw_deg.to_radians(),
                ..Camera3D::default()
            };
            cam.snap();
            let (rev_x, rev_z) = cam.grid_painter_order();

            // Along each axis independently, depth must decrease monotonically as we iterate.
            let xs: Vec<usize> = if rev_x {
                (0..nx).rev().collect()
            } else {
                (0..nx).collect()
            };
            let zs: Vec<usize> = if rev_z {
                (0..nz).rev().collect()
            } else {
                (0..nz).collect()
            };

            let depth_of = |ix: usize, iz: usize| -> f32 {
                let wx = (ix as f32 / (nx - 1) as f32) * 2.0 - 1.0;
                let wz = (iz as f32 / (nz - 1) as f32) * 2.0 - 1.0;
                cam.project_local(Vec3::new(wx, 0.0, wz), 800.0, 400.0).1
            };

            for w in xs.windows(2) {
                assert!(
                    depth_of(w[0], zs[0]) >= depth_of(w[1], zs[0]) - 1e-4,
                    "X painter order violated at yaw={yaw_deg}"
                );
            }
            for w in zs.windows(2) {
                assert!(
                    depth_of(xs[0], w[0]) >= depth_of(xs[0], w[1]) - 1e-4,
                    "Z painter order violated at yaw={yaw_deg}"
                );
            }
        }
    }

    #[test]
    fn convex_quad_hit_test_handles_cw_and_ccw_and_occlusion_order() {
        let cw = [(10.0, 10.0), (50.0, 12.0), (48.0, 40.0), (8.0, 38.0)];
        let ccw = [cw[0], cw[3], cw[2], cw[1]];
        assert!(point_in_convex_quad((25.0, 25.0), cw));
        assert!(point_in_convex_quad((25.0, 25.0), ccw));
        assert!(!point_in_convex_quad((5.0, 5.0), cw));
        assert!(!point_in_convex_quad((60.0, 25.0), ccw));
    }

    #[test]
    fn camera_damping_settles_without_overshoot() {
        let mut cam = Camera3D::default();
        cam.apply_preset(CameraPreset::Front, false);
        let mut moving = true;
        for _ in 0..120 {
            moving = cam.step(0.016, false);
            if !moving {
                break;
            }
        }
        assert!(!moving);
        assert!((cam.yaw - cam.target_yaw).abs() < 1e-5);
        assert!((cam.pitch - cam.target_pitch).abs() < 1e-5);
    }
}
