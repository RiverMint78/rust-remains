//! Trasser draws one translucent stroke. Independently rounded and rotated
//! UI rectangles can leave gaps at shared points, even on straight sections.
use super::*;

#[derive(Component)]
struct Trace;

#[derive(Default)]
pub(super) struct Stroke {
    trace: Option<Entity>,
    points: Vec<Vec2>,
    last_points: Vec<Vec2>,
    last_frame: Option<(URect, f32)>,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct StrokeView<'w, 's> {
    commands: Commands<'w, 's>,
    images: ResMut<'w, Assets<Image>>,
    trace: Query<
        'w,
        's,
        (
            &'static mut Node,
            &'static ImageNode,
            &'static mut Visibility,
        ),
        With<Trace>,
    >,
}

impl StrokeView<'_, '_> {
    pub(super) fn hide(&mut self, stroke: &Stroke) {
        if let Some(id) = stroke.trace
            && let Ok((_, _, mut visible)) = self.trace.get_mut(id)
        {
            visible.set_if_neq(Visibility::Hidden);
        }
    }

    pub(super) fn draw(&mut self, stroke: &mut Stroke, canvas: &Canvas, path: &[Vec2], width: f32) {
        let camera = canvas.camera;
        let (Some(dpi), Some(viewport)) = (
            camera.target_scaling_factor(),
            camera.physical_viewport_rect(),
        ) else {
            self.hide(stroke);
            return;
        };

        // Snap the image quad to physical pixels, not the path inside it.
        let scale = dpi * canvas.scale;
        let radius = 0.5 * width * scale;
        if !radius.is_finite() || radius <= 0. {
            self.hide(stroke);
            return;
        }
        stroke.points.clear();
        let offset = viewport.min.as_vec2();
        for &world in path {
            let Some(p) = canvas.point(world).map(|p| p * scale - offset) else {
                self.hide(stroke);
                return;
            };
            if stroke.points.last() != Some(&p) {
                stroke.points.push(p);
            }
        }
        let Some(bounds) = stroke_bounds(&stroke.points, radius, viewport.size()) else {
            self.hide(stroke);
            return;
        };
        let layout = rect(
            bounds.min.as_vec2() / scale,
            bounds.size().as_vec2() / scale,
        );
        let frame = Some((bounds, radius));
        let redraw = stroke.last_frame != frame || stroke.points != stroke.last_points;
        if let Some(id) = stroke.trace
            && let Ok((mut node, image, mut visible)) = self.trace.get_mut(id)
        {
            node.set_if_neq(layout);
            visible.set_if_neq(Visibility::Inherited);
            if redraw {
                *self.images.get_mut(&image.image).unwrap() =
                    raster(&stroke.points, bounds, radius);
            }
        } else {
            stroke.trace = Some(
                self.commands
                    .spawn((
                        Trace,
                        ViewOf(canvas.id),
                        UiTargetCamera(canvas.id),
                        GlobalZIndex(0),
                        layout,
                        ImageNode {
                            image_mode: NodeImageMode::Stretch,
                            ..ImageNode::new(self.images.add(raster(
                                &stroke.points,
                                bounds,
                                radius,
                            )))
                        },
                    ))
                    .id(),
            );
        }
        if redraw {
            stroke.last_frame = frame;
            std::mem::swap(&mut stroke.points, &mut stroke.last_points);
        }
    }
}

fn stroke_bounds(points: &[Vec2], radius: f32, viewport: UVec2) -> Option<URect> {
    if points.len() < 2 {
        return None;
    }
    let (lo, hi) = points.iter().fold((points[0], points[0]), |(lo, hi), &p| {
        (lo.min(p), hi.max(p))
    });
    let padding = Vec2::splat(radius + 0.5);
    let bounds = URect::from_corners(
        (lo - padding).floor().as_uvec2().min(viewport),
        (hi + padding).ceil().as_uvec2().min(viewport),
    );
    (!bounds.is_empty()).then_some(bounds)
}

fn raster(points: &[Vec2], bounds: URect, radius: f32) -> Image {
    let size = bounds.size();
    let mut pixels = vec![[0u8; 4]; size.x as usize * size.y as usize];
    let origin = bounds.min.as_vec2();
    let fringe = radius + 0.5;
    for edge in points.windows(2) {
        let a = edge[0] - origin;
        let d = edge[1] - edge[0];
        let length_sq = d.length_squared();
        if length_sq == 0. {
            continue;
        }
        let inv_length_sq = length_sq.recip();
        let y0 = (a.y + d.y.min(0.) - fringe).floor() as u32;
        let y1 = ((a.y + d.y.max(0.) + fringe).ceil() as u32).min(size.y);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            // Restrict work to the segment's span on this scanline, including
            // the round ends and AA fringe. A diagonal need not scan its box.
            let (t0, t1) = if d.y.abs() > f32::EPSILON {
                let t = (py - a.y) / d.y;
                let margin = fringe / d.y.abs();
                ((t - margin).clamp(0., 1.), (t + margin).clamp(0., 1.))
            } else {
                (0., 1.)
            };
            let u = a.x + t0 * d.x;
            let v = a.x + t1 * d.x;
            let x0 = (u.min(v) - fringe).floor() as u32;
            let x1 = ((u.max(v) + fringe).ceil() as u32).min(size.x);
            let row = y as usize * size.x as usize;
            for x in x0..x1 {
                let q = vec2(x as f32 + 0.5, py) - a;
                let t = (q.dot(d) * inv_length_sq).clamp(0., 1.);
                let distance = (q - d * t).length();
                let alpha =
                    ((fringe - distance).min(2. * radius).clamp(0., 1.) * 128.).round() as u8;
                let pixel = &mut pixels[row + x as usize];
                // Union capsules before blending: soft, round joints with no
                // brighter overlaps, even where ricochets retrace the stroke.
                if alpha > pixel[3] {
                    *pixel = [0, 255, 153, alpha];
                }
            }
        }
    }
    let mut image = Image::new(
        size.to_extents(),
        TextureDimension::D2,
        pixels.into_flattened(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::nearest();
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(image: &Image, bounds: URect, pixel: UVec2) -> u8 {
        let pixel = pixel - bounds.min;
        let i = (pixel.y * bounds.width() + pixel.x) as usize;
        image.data.as_ref().unwrap()[4 * i + 3]
    }

    #[test]
    fn parabola_stays_connected_at_subpixel_positions_and_zoom_levels() {
        for scale in [0.46, 0.75, 1., 1.5, 2.] {
            let points: Vec<_> = (-12..=12)
                .map(|t| {
                    let t = t as f32;
                    vec2(93.17 + 6.32 * t, 48.79 + 0.54 * t * t) * scale
                })
                .collect();
            let radius = 2.5 * scale;
            let bounds = stroke_bounds(&points, radius, uvec2(500, 500)).unwrap();
            let image = raster(&points, bounds, radius);
            for span in points.windows(2) {
                let steps = span[0].distance(span[1]).ceil() as usize;
                for i in 0..=steps {
                    let p = span[0]
                        .lerp(span[1], i as f32 / steps as f32)
                        .floor()
                        .as_uvec2();
                    assert!(alpha(&image, bounds, p) > 0, "{scale}: {p}");
                }
            }
            // A retraced bounce has identical coverage, never double opacity.
            let mut retraced = points.clone();
            retraced.extend(points.iter().rev());
            assert_eq!(raster(&retraced, bounds, radius).data, image.data);
        }
    }

    #[test]
    fn round_caps_clip_to_the_viewport() {
        let points = [vec2(-5.25, 20.5), vec2(20.5, 20.5), vec2(20.5, 20.5)];
        let viewport = uvec2(25, 25);
        let radius = 2.5;
        let bounds = stroke_bounds(&points, radius, viewport).unwrap();
        let image = raster(&points, bounds, radius);
        assert_eq!(bounds, URect::new(0, 17, 24, 24));
        assert_eq!(alpha(&image, bounds, uvec2(0, 20)), 128);
        assert_eq!(alpha(&image, bounds, uvec2(22, 20)), 128);
        assert_eq!(alpha(&image, bounds, uvec2(22, 22)), 22);
        assert_eq!(alpha(&image, bounds, uvec2(23, 20)), 0);
        assert_eq!(stroke_bounds(&points[..1], radius, viewport), None);
    }
}
