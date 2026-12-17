//! Spatial layout only. Buckets keep their reporting date, hour, offset and metrics.
use super::{Camera3D, CameraPreset, MAX_BAR_HEIGHT, SkylineGrid, Vec3};
use chrono::{DateTime, NaiveDate, Timelike, Utc};

#[derive(Clone, Copy, Debug)]
pub(super) struct Grid {
    pub days: u16,
    pub rows: u8,
    pub pitch: f32,
    pub x: f32,
    pub z: f32,
    pub day: u16,
    pub hour: u8,
    pub current: bool,
}

impl Grid {
    pub fn new(grid: &SkylineGrid, now: DateTime<Utc>) -> Self {
        let zone = grid.timezone_name.parse().unwrap_or(chrono_tz::UTC);
        let now = now.with_timezone(&zone);
        let days = grid.horizon_days.max(1);
        let today = now.date_naive();
        let current = (grid.start..=grid.end).contains(&today);
        let (day, hour) = if current {
            ((today - grid.start).num_days() as u16, now.hour() as u8)
        } else {
            grid.cells
                .last()
                .map_or((days - 1, 23), |cell| (cell.day_index, cell.hour))
        };
        Self::for_axes(days, 24, day, hour, current)
    }

    pub fn for_axes(days: u16, rows: u8, day: u16, hour: u8, current: bool) -> Self {
        debug_assert!(days > 0 && rows > 0 && day < days && hour < rows);
        let pitch = 2.15 / f32::from(days.max(rows.into()).max(5));
        Self {
            days,
            rows,
            pitch,
            x: f32::from(days) * pitch / 2.,
            z: f32::from(rows) * pitch / 2.,
            day,
            hour,
            current,
        }
    }

    // The near corner is (+X, +Z). Rotate the index on each axis independently:
    // crossing midnight on Z never changes the date or synthesizes a record.
    pub fn slot(&self, day: u16, hour: u8) -> (u16, u8) {
        (
            (day + self.days - 1 - self.day) % self.days,
            (hour + self.rows - 1 - self.hour) % self.rows,
        )
    }

    pub fn center(&self, day: u16, hour: u8) -> (f32, f32) {
        let (col, row) = self.slot(day, hour);
        (
            (f32::from(col) + 0.5) * self.pitch - self.x,
            (f32::from(row) + 0.5) * self.pitch - self.z,
        )
    }

    pub fn half_side(&self) -> f32 {
        self.pitch * 0.4
    }

    pub fn front_date(&self, start: NaiveDate) -> NaiveDate {
        start + chrono::Days::new(self.day.into())
    }

    pub fn hour_labels(&self) -> String {
        Self::hour_range(self.hour)
    }

    pub fn hour_range(h: u8) -> String {
        match h {
            23 => "00 → 23".into(),
            0 => "01–23 → 00".into(),
            22 => "23 → 00–22".into(),
            _ => format!("{:02}–23 → 00–{h:02}", h + 1),
        }
    }

    // Fit the projected box, not the unrotated dimensions. One uniform scale
    // keeps the tops square. Apply manual zoom *after* fitting, around the
    // projected midpoint. Neither the user's pose nor the scatter camera changes.
    pub fn fitted(&self, camera: &Camera3D, width: f32, height: f32) -> Camera3D {
        let mut cam = camera.clone();
        cam.zoom = 1.;
        let mut lo = (f32::INFINITY, f32::INFINITY);
        let mut hi = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for x in [-self.x, self.x] {
            for y in [0., MAX_BAR_HEIGHT] {
                for z in [-self.z, self.z] {
                    let ((u, v), _) = cam.project_local(Vec3::new(x, y, z), width, height);
                    lo = (lo.0.min(u), lo.1.min(v));
                    hi = (hi.0.max(u), hi.1.max(v));
                }
            }
        }
        let pad_x = (width * 0.13).min(92.);
        let pad_y = (height * 0.09).clamp(28., 36.);
        let sx = (width - 2. * pad_x).max(1.) / (hi.0 - lo.0).max(1.);
        let sy = (height - 2. * pad_y).max(1.) / (hi.1 - lo.1).max(1.);
        cam.zoom = sx.min(sy) * camera.zoom;
        cam.screen_offset = (
            (width * 0.5 - (lo.0 + hi.0) * 0.5) * cam.zoom,
            (height * 0.54 - (lo.1 + hi.1) * 0.5) * cam.zoom - height * 0.04,
        );
        cam
    }
}

pub(super) fn preset(camera: &mut Camera3D, view: CameraPreset, long_z: bool, reduced: bool) {
    camera.apply_preset(view, false);
    match view {
        CameraPreset::Iso => {
            camera.target_yaw = 0.90;
            camera.target_pitch = 0.65;
        }
        CameraPreset::Top => {
            // Keep the horizontal basis well defined at the pole and place
            // the longer dimension along the viewport's horizontal axis.
            camera.target_pitch = std::f32::consts::FRAC_PI_2 - 0.0001;
            camera.target_yaw = if long_z {
                std::f32::consts::FRAC_PI_2
            } else {
                0.
            };
            camera.target_zoom = 1.;
        }
        _ => {}
    }
    if reduced {
        camera.snap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::charts::{projection3d::ProjectionMode, skyline3d::SkylineState};
    use aitm::usage::{
        dashboard::{Index, Period, Query, SkylineHorizon},
        events,
    };
    use chrono::{Days, TimeZone};

    fn at(date: NaiveDate, hour: u8) -> DateTime<Utc> {
        chrono_tz::Asia::Seoul
            .from_local_datetime(&date.and_hms_opt(hour.into(), 38, 0).unwrap())
            .unwrap()
            .with_timezone(&Utc)
    }

    fn report(days: u16, events: &[(u16, u8)]) -> SkylineGrid {
        let start = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let end = start + Days::new(u64::from(days - 1));
        let records = events
            .iter()
            .map(|&(d, h)| events::Record {
                at: Some(at(start + Days::new(d.into()), h).timestamp_millis()),
                input: 135,
                messages: 1,
                ..Default::default()
            })
            .collect();
        Index::new(records, chrono_tz::Asia::Seoul).skyline(
            &Query {
                period: Period::Custom(start, end),
                ..Default::default()
            },
            end,
            SkylineHorizon::Days90,
        )
    }

    fn check_front(grid: &Grid, camera: &Camera3D, day: u16, hour: u8) {
        let depth = |d, h| {
            let (x, z) = grid.center(d, h);
            camera.project_local(Vec3::new(x, 0., z), 675., 410.).1
        };
        let nearest = depth(day, hour);
        let mut slots = std::collections::HashSet::new();
        for d in 0..grid.days {
            for h in 0..24 {
                assert!(slots.insert(grid.slot(d, h)));
                if (d, h) != (day, hour) {
                    assert!(depth(d, h) > nearest, "{day}/{hour} obscured by {d}/{h}");
                }
            }
        }
        assert!(depth(day, (hour + 23) % 24) < depth(day, (hour + 22) % 24));
        assert_eq!(grid.slot(day, hour), (grid.days - 1, 23));
    }

    #[test]
    fn seoul_clock_orders_real_slots_in_depth_without_rebucketing() {
        let report = report(7, &[(0, 4), (5, 13), (6, 1), (6, 12)]);
        let original: Vec<_> = report
            .cells
            .iter()
            .map(|c| (c.date, c.hour, c.values.tokens))
            .collect();
        let mut camera = SkylineState::default().camera;
        let yesterday = report.end - Days::new(1);
        for (date, day, hour) in [
            (yesterday, 5, 13),
            (yesterday, 5, 23),
            (report.end, 6, 0),
            (report.end, 6, 13),
        ] {
            let grid = Grid::new(&report, at(date, hour));
            assert!(grid.current);
            check_front(&grid, &camera, day, hour);
            assert!(grid.hour_labels().ends_with(&format!("{hour:02}")));
        }
        let past = Grid::new(&report, at(report.end + Days::new(1), 0));
        assert!(!past.current);
        check_front(&past, &camera, 6, 12);
        camera.orbit_drag(112., 21., true);
        camera.zoom_by(0.3, true);
        let pose = (camera.yaw, camera.pitch, camera.zoom);
        for h in [0, 13, 23] {
            let grid = Grid::new(&report, at(report.end, h));
            grid.fitted(&camera, 455., 485.);
            grid.fitted(&camera, 975., 580.);
            assert_eq!((camera.yaw, camera.pitch, camera.zoom), pose);
        }
        preset(&mut camera, CameraPreset::Iso, true, true);
        check_front(&Grid::new(&report, at(report.end, 13)), &camera, 6, 13);
        assert_eq!(
            original,
            report
                .cells
                .iter()
                .map(|c| (c.date, c.hour, c.values.tokens))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn empty_reports_and_unobserved_current_hour_do_not_invent_bars() {
        let report = report(7, &[]);
        let current = Grid::new(&report, at(report.end, 13));
        check_front(&current, &SkylineState::default().camera, 6, 13);
        let past = Grid::new(&report, at(report.end + Days::new(1), 0));
        assert_eq!((past.day, past.hour), (6, 23));
        assert!(report.cells.is_empty());
    }

    #[test]
    fn uniform_pitch_and_fitted_orthographic_squares_at_all_pane_sizes() {
        for days in [1, 7, 14, 30, 60, 90] {
            let dense: Vec<_> = (0..days)
                .flat_map(|d| (0..24).map(move |h| (d, h)))
                .collect();
            for events in [&dense[..], &dense[..1]] {
                let report = report(days, events);
                let grid = Grid::new(&report, at(report.end, 13));
                assert_eq!(report.cells.len(), events.len());
                assert!((grid.x * 2. / f32::from(days) - grid.z * 2. / 24.).abs() < 1e-6);
                check_front(&grid, &SkylineState::default().camera, days - 1, 13);
                for (w, h) in [
                    (454., 204.),
                    (454., 420.),
                    (674., 448.),
                    (890., 520.),
                    (1280., 720.),
                ] {
                    let mut pose = SkylineState::default().camera;
                    for view in [
                        CameraPreset::Iso,
                        CameraPreset::Top,
                        CameraPreset::Front,
                        CameraPreset::Side,
                    ] {
                        preset(&mut pose, view, days < 24, true);
                        let cam = grid.fitted(&pose, w, h);
                        for x in [-grid.x, grid.x] {
                            for y in [0., MAX_BAR_HEIGHT] {
                                for z in [-grid.z, grid.z] {
                                    let ((u, v), _) = cam.project_local(Vec3::new(x, y, z), w, h);
                                    assert!(
                                        u > 0. && u < w && v > 0. && v < h,
                                        "{days} days in {w}×{h}: {u},{v}"
                                    );
                                }
                            }
                        }
                        if view == CameraPreset::Top {
                            let a = grid.half_side();
                            let point = |x, z| cam.project_local(Vec3::new(x, 0.4, z), w, h).0;
                            let (x, y) = point(-a, -a);
                            let length = |(u, v): (f32, f32)| (x - u).hypot(y - v);
                            assert!(
                                (length(point(a, -a)) / length(point(-a, a)) - 1.).abs() < 0.001
                            );
                        }
                    }
                    preset(&mut pose, CameraPreset::Iso, days < 24, true);
                    pose.set_mode(ProjectionMode::Perspective, true);
                    let cam = grid.fitted(&pose, w, h);
                    check_front(&grid, &cam, days - 1, 13);
                }
            }
        }
    }
}
