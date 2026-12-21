//! Viewport overlays that show which way the scene is turned: the world axes
//! at the origin and the view cube in the corner. (The ground grid is drawn
//! on the GPU, by `gw_render::GridRenderer`.)

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, pos2, vec2};
use glam::{Mat4, Vec3};
use gw_plugin_api::StandardView;
use gw_render::OrbitCamera;
use gw_render::grid::AXIS_COLORS;

use super::GausswerkApp;

/// Length of the origin axes on screen, in points.
const AXIS_LENGTH: f32 = 70.0;
/// Half the edge of the view cube, in points.
const CUBE_HALF: f32 = 26.0;
/// Room the cube takes in the viewport's corner (it reaches √3 × its half
/// edge from its center when seen corner-on), and its gap to the edges.
pub(super) const CUBE_AREA: f32 = 96.0;
pub(super) const CUBE_MARGIN: f32 = 8.0;
/// How much of each face's half edge is drawn: the rest is a gap along the
/// edges, which reads as a softly bevelled cube.
const FACE_INSET: f32 = 0.86;
/// The cube's opacity while the pointer is elsewhere (fully opaque on hover).
const CUBE_IDLE_OPACITY: f32 = 0.6;
/// Faces turned less than this towards the viewer (the cosine of the angle
/// between their normal and the view direction) are left out, and they fade
/// in over the next [`FACE_FADE`]. A face seen nearly edge-on is a sliver
/// with corners of almost 180°, and egui pushes a polygon's outline out at
/// each corner by more the sharper it is, with no limit: its outline would
/// shoot out as a long line.
const MIN_FACING: f32 = 0.06;
const FACE_FADE: f32 = 0.1;

/// Where the view cube goes in the viewport `rect`.
pub(super) fn view_cube_area(rect: Rect) -> Rect {
    Rect::from_min_size(
        pos2(
            rect.right() - CUBE_AREA - CUBE_MARGIN,
            rect.top() + CUBE_MARGIN,
        ),
        vec2(CUBE_AREA, CUBE_AREA),
    )
}

fn axis_color(axis: usize, alpha: u8) -> Color32 {
    let [r, g, b] = AXIS_COLORS[axis].map(|c| (c * 255.0).round() as u8);
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

/// Where world points show in the viewport `rect`.
struct Projector {
    view_proj: Mat4,
    rect: Rect,
}

impl Projector {
    fn new(camera: &OrbitCamera, rect: Rect) -> Self {
        let proj = camera.projection_matrix(rect.width() / rect.height().max(1.0));
        Self {
            view_proj: proj * camera.view_matrix(),
            rect,
        }
    }

    /// `None` behind the camera.
    fn to_screen(&self, p: Vec3) -> Option<Pos2> {
        let clip = self.view_proj * p.extend(1.0);
        (clip.w > 1e-6).then(|| {
            let ndc = clip.truncate() / clip.w;
            pos2(
                self.rect.left() + (ndc.x + 1.0) * 0.5 * self.rect.width(),
                self.rect.top() + (1.0 - ndc.y) * 0.5 * self.rect.height(),
            )
        })
    }
}

/// The side `view` looks from: the direction from the target towards the
/// eye, in the camera's canonical Y-up frame. Front is +Z, so the view looks
/// along −Z of that frame (along +Y in a +Z-up scene, as in Blender).
pub(super) fn direction(view: StandardView) -> Vec3 {
    match view {
        StandardView::Front => Vec3::Z,
        StandardView::Back => Vec3::NEG_Z,
        StandardView::Left => Vec3::NEG_X,
        StandardView::Right => Vec3::X,
        StandardView::Top => Vec3::Y,
        StandardView::Bottom => Vec3::NEG_Y,
    }
}

/// `d` (in the camera's canonical Y-up frame) in view space: x right, y up,
/// z towards the viewer.
fn canonical_to_view(camera: &OrbitCamera, d: Vec3) -> Vec3 {
    camera
        .view_matrix()
        .transform_vector3(camera.up.to_y_up().inverse() * d)
}

impl GausswerkApp {
    /// The world X, Y and Z axes from the origin, a constant size on screen.
    pub(super) fn draw_origin_axes(&self, painter: &egui::Painter, rect: Rect) {
        if !self.session.shared.view_settings.origin_axes {
            return;
        }
        let projector = Projector::new(&self.camera, rect);
        let Some(origin) = projector.to_screen(Vec3::ZERO) else {
            return;
        };
        // World units per point at the origin's depth, measured along the
        // screen's x (which perspective doesn't shorten).
        let right = self.camera.view_matrix().row(0).truncate();
        let Some(probe) = projector.to_screen(right) else {
            return;
        };
        let points_per_unit = (probe - origin).length();
        if points_per_unit.is_nan() || points_per_unit <= 1e-6 {
            return;
        }
        let length = AXIS_LENGTH / points_per_unit;
        let view = self.camera.view_matrix();
        // Farthest first, so nearer axes draw over it.
        let mut axes: Vec<(usize, Vec3)> = [Vec3::X, Vec3::Y, Vec3::Z]
            .into_iter()
            .enumerate()
            .collect();
        axes.sort_by(|a, b| {
            let depth = |d: Vec3| view.transform_vector3(d).z;
            depth(a.1).total_cmp(&depth(b.1))
        });
        let painter = painter.with_clip_rect(rect);
        for (i, dir) in axes {
            let Some(tip) = projector.to_screen(dir * length) else {
                continue;
            };
            let color = axis_color(i, 255);
            painter.line_segment([origin, tip], Stroke::new(2.0, color));
            let along = (tip - origin).normalized();
            if along.is_finite() {
                painter.text(
                    tip + along * 8.0,
                    egui::Align2::CENTER_CENTER,
                    ["X", "Y", "Z"][i],
                    egui::FontId::proportional(12.0),
                    color,
                );
            }
        }
        painter.circle_filled(origin, 2.5, Color32::from_gray(220));
    }

    /// The view cube in the viewport's top-right corner: click a face to look
    /// from that side, drag it to orbit.
    pub(super) fn view_cube(&mut self, ui: &mut egui::Ui, rect: Rect) {
        if !self.session.shared.view_settings.view_cube
            || rect.width() < 3.0 * CUBE_AREA
            || rect.height() < 2.0 * CUBE_AREA
        {
            return;
        }
        let area = view_cube_area(rect);
        // Registered after the viewport, so it's on top of it: the viewport
        // doesn't see clicks and drags here.
        let response = ui
            .interact(
                area,
                ui.id().with("view_cube"),
                egui::Sense::click_and_drag(),
            )
            .on_hover_text("Click a face to look from that side; drag to orbit.");
        let center = area.center();
        let to_screen = |v: Vec3| center + vec2(v.x, -v.y) * CUBE_HALF;

        // The faces turned towards the viewer, with their corners on screen.
        let mut faces = Vec::new();
        for view in StandardView::ALL {
            let normal = direction(view);
            let facing = canonical_to_view(&self.camera, normal).z;
            if facing <= MIN_FACING {
                continue;
            }
            let t1 = if normal.y.abs() > 0.5 {
                Vec3::X
            } else {
                Vec3::Y
            };
            let t2 = normal.cross(t1);
            let corners: Vec<Pos2> = [(1.0, 1.0), (1.0, -1.0), (-1.0, -1.0), (-1.0, 1.0)]
                .into_iter()
                .map(|(a, b)| {
                    let corner = normal + (t1 * a + t2 * b) * FACE_INSET;
                    to_screen(canonical_to_view(&self.camera, corner))
                })
                .collect();
            faces.push((view, facing, corners));
        }
        let hovered = response
            .hover_pos()
            .filter(|_| !response.dragged())
            .and_then(|pos| {
                faces
                    .iter()
                    .find(|(_, _, corners)| inside_convex(corners, pos))
                    .map(|(view, _, _)| *view)
            });

        if response.dragged_by(egui::PointerButton::Primary) {
            let delta = response.drag_delta();
            let (yaw, pitch) = self.navigation.settings.orbit_angles(delta, rect.height());
            self.camera.orbit(yaw, pitch);
        } else if response.clicked()
            && let Some(view) = hovered
        {
            self.camera.look_from(direction(view));
        }

        // Quiet until the pointer comes near, then it eases in.
        let hot = ui.ctx().animate_bool(
            response.id.with("hot"),
            response.hovered() || response.dragged(),
        );
        let opacity = egui::lerp(CUBE_IDLE_OPACITY..=1.0, hot);

        let painter = ui.painter_at(rect);
        let visuals = ui.visuals();
        // A faint disc behind it on hover, so it stands out from the scene.
        painter.circle_filled(
            center,
            CUBE_AREA * 0.5,
            visuals.extreme_bg_color.gamma_multiply(0.45 * hot),
        );
        // Faces in the theme's widget colors, lighter the more they face the
        // viewer, with a hairline edge.
        let dim = visuals.extreme_bg_color;
        let bright = visuals.widgets.hovered.bg_fill;
        let edge = Stroke::new(
            1.0,
            visuals
                .widgets
                .noninteractive
                .bg_stroke
                .color
                .gamma_multiply(0.6 * opacity),
        );
        for (view, facing, corners) in &faces {
            let is_hovered = hovered == Some(*view);
            let fill = if is_hovered {
                visuals.selection.bg_fill
            } else {
                dim.lerp_to_gamma(bright, 0.35 + 0.65 * facing.min(1.0))
            };
            let shown = ((facing - MIN_FACING) / FACE_FADE).min(1.0);
            let edge = Stroke::new(edge.width, edge.color.gamma_multiply(shown));
            painter.add(egui::Shape::convex_polygon(
                corners.clone(),
                fill.gamma_multiply(0.92 * opacity * shown),
                edge,
            ));
            // Labels on faces seen nearly edge-on would spill over.
            if *facing > 0.35 {
                let mid = corners.iter().fold(Pos2::ZERO, |s, p| s + p.to_vec2()) / 4.0;
                let text = if is_hovered {
                    visuals.selection.stroke.color
                } else {
                    visuals.strong_text_color()
                };
                painter.text(
                    mid,
                    egui::Align2::CENTER_CENTER,
                    view.label(),
                    egui::FontId::proportional(10.0),
                    text.gamma_multiply(facing.min(1.0) * opacity),
                );
            }
        }
        // The world axes along the cube's edges from the corner they all
        // start at, where those edges can be seen.
        let world_to_canonical = self.camera.up.to_y_up();
        let dirs = [Vec3::X, Vec3::Y, Vec3::Z].map(|axis| (world_to_canonical * axis).round());
        let corner = -(dirs[0] + dirs[1] + dirs[2]);
        for (i, d) in dirs.into_iter().enumerate() {
            // The edge's two faces: the corner's other two sides.
            let seen = (0..3).filter(|&k| d[k] == 0.0).any(|k| {
                let normal = Vec3::AXES[k] * corner[k];
                canonical_to_view(&self.camera, normal).z > MIN_FACING
            });
            if seen {
                let from = to_screen(canonical_to_view(&self.camera, corner));
                let to = to_screen(canonical_to_view(&self.camera, corner + 2.0 * d));
                let alpha = (230.0 * opacity) as u8;
                painter.line_segment([from, to], Stroke::new(2.0, axis_color(i, alpha)));
            }
        }
    }
}

/// Whether `p` is inside the convex polygon `corners` (either winding).
fn inside_convex(corners: &[Pos2], p: Pos2) -> bool {
    let mut sign = 0.0f32;
    for (i, a) in corners.iter().enumerate() {
        let b = corners[(i + 1) % corners.len()];
        let cross = (b - *a).x * (p - *a).y - (b - *a).y * (p - *a).x;
        if cross != 0.0 {
            if sign != 0.0 && cross.signum() != sign {
                return false;
            }
            sign = cross.signum();
        }
    }
    true
}
