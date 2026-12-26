use super::*;

pub(super) struct Brush<'a> {
    pub window: &'a mut Window,
    pub bounds: Bounds<Pixels>,
}
impl Brush<'_> {
    pub fn rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: impl Into<Background>,
    ) {
        if w <= 0. || h <= 0. {
            return;
        }
        let area = Bounds::new(self.bounds.origin + point(px(x), px(y)), size(px(w), px(h)));
        self.window
            .paint_quad(fill(area, color).corner_radii(px(radius.min(w / 2.).min(h / 2.))));
    }
    // paint_quad snaps each edge separately. Paths retain fractional coordinates
    // and let the renderer integrate coverage as the shape moves.
    fn path(&mut self, mut path: PathBuilder, color: impl Into<Background>) {
        path.translate(self.bounds.origin);
        if let Ok(path) = path.build() {
            self.window.paint_path(path, color);
        }
    }

    fn disc(&mut self, x: f32, y: f32, r: f32, color: impl Into<Background>) {
        let mut path = PathBuilder::fill();
        let radii = point(px(r), px(r));
        path.move_to(point(px(x + r), px(y)));
        path.arc_to(radii, px(0.), false, true, point(px(x - r), px(y)));
        path.arc_to(radii, px(0.), false, true, point(px(x + r), px(y)));
        path.close();
        self.path(path, color);
    }

    fn playhead(&mut self, x: f32, y: f32) {
        let mut path = PathBuilder::fill();
        let p = |dx, dy| point(px(x + dx), px(y + dy));
        path.move_to(p(-0.75, 68.));
        path.line_to(p(-0.75, -62.));
        path.line_to(p(-2.75, -62.));
        path.curve_to(p(-4.75, -64.), p(-4.75, -62.));
        path.line_to(p(-4.75, -68.));
        path.curve_to(p(-2.75, -70.), p(-4.75, -70.));
        path.line_to(p(2.75, -70.));
        path.curve_to(p(4.75, -68.), p(4.75, -70.));
        path.line_to(p(4.75, -64.));
        path.curve_to(p(2.75, -62.), p(4.75, -62.));
        path.line_to(p(0.75, -62.));
        path.line_to(p(0.75, 68.));
        path.close();
        self.path(path, rgb(TEXT));
    }
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}
fn amplitude(i: usize, seed: f32) -> f32 {
    let n = i as f32 + seed;
    let envelope = (n * 0.117).sin().abs() * 0.55 + (n * 0.29 + 1.4).sin().abs() * 0.35;
    envelope * (0.32 + 0.68 * (n * 8.342).cos().abs())
}
pub(super) fn artwork(record: bool, hover: f32, intro: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut b = Brush { window, bounds };
            let w = bounds.size.width.as_f32();
            let h = bounds.size.height.as_f32();
            let (x, y) = (w * 0.5, h * 0.5);
            for i in 1..(w / 14.) as usize {
                for j in 1..(h / 14.) as usize {
                    b.rect(
                        i as f32 * 14.,
                        j as f32 * 14.,
                        1.4,
                        1.4,
                        0.7,
                        rgba(0xffffff21),
                    );
                }
            }
            if record {
                for r in [82., 65., 49.] {
                    b.disc(
                        x,
                        y,
                        r * (0.78 + 0.22 * smooth(intro)) + 3. * hover,
                        rgba(0xff817414),
                    );
                }
                // Two paths keep the fade at both ends without a draw call per bar.
                for (indices, angle) in [(0..40, 90.), (40..79, 270.)] {
                    let mut wave = PathBuilder::stroke(px(2.6));
                    if let PathStyle::Stroke(style) = &mut wave.style {
                        style.line_cap = LineCap::Round;
                    }
                    for i in indices {
                        let t = i as f32 / 78.;
                        let reveal = smooth(1.6 * intro - 0.6 * (2. * t - 1.).abs());
                        let half = 0.2
                            + amplitude(i, 1.)
                                * (50. + 10. * hover)
                                * reveal
                                * (std::f32::consts::PI * t).sin();
                        let bar = px(19.3 + t * (w - 38.));
                        wave.move_to(point(bar, px(y - half)));
                        wave.line_to(point(bar, px(y + half)));
                    }
                    b.path(
                        wave,
                        linear_gradient(
                            angle,
                            linear_color_stop(rgba(0xff827341), 0.),
                            linear_color_stop(rgb(0xff8273), 0.5),
                        ),
                    );
                }
                b.disc(x, y, 39. + 2. * hover, rgb(0x472532));
                b.disc(x, y, 35. + 2. * hover, gradient(0xff9a7e, 0xff636a));
                b.disc(x, y, 15. + hover, rgb(0xfff4ed));
            } else {
                // The dense waveforms stay on a fixed grid. Only the cursor travels.
                let playhead = x + 8.75 + 24. * hover - 56. * (1. - smooth(intro));
                let bar_width = b.window.pixel_snap(px(1.7)).as_f32();
                for (lane, (left, right, color)) in [
                    (0.10, 0.77, MINT),
                    (0.32, 0.91, 0x88afff),
                    (0.17, 0.68, 0xb7a1ff),
                ]
                .into_iter()
                .enumerate()
                {
                    let top = y - 58. + lane as f32 * 41.;
                    let width = w * (right - left);
                    let start = w * left;
                    let reveal = smooth(1.4 * intro - lane as f32 * 0.2);
                    let tint = rgb(color);
                    b.rect(
                        start,
                        top,
                        width,
                        34.,
                        6.,
                        tint.opacity(0.19 + 0.06 * hover),
                    );
                    b.rect(start, top, 3., 34., 2., tint);
                    for j in 0..((width - 18.) / 3.) as usize {
                        let a = 2. + amplitude(j, 13. * lane as f32) * 28.;
                        let origin = bounds.origin.x;
                        let left = origin + px(start + 10. + j as f32 * 3.);
                        let bar = (b.window.pixel_snap(left) - origin).as_f32();
                        let light = smooth(1. - (bar - playhead).abs() / 42.) * hover;
                        let ink = AnimationPhase(0.5 * light).interpolate(tint, rgb(TEXT));
                        b.rect(
                            bar,
                            top + 17. - a / 2.,
                            bar_width,
                            a,
                            bar_width / 2.,
                            ink.opacity(reveal),
                        );
                    }
                }
                b.playhead(playhead, y);
            }
        },
    )
    .w_full()
    .h(px(174.))
    .flex_none()
}
pub(super) fn live(levels: VecDeque<f32>, pause: AnimationPhase) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut b = Brush { window, bounds };
            let w = bounds.size.width.as_f32();
            let y = bounds.size.height.as_f32() / 2.;
            for i in 0usize..160 {
                let level = levels
                    .get(i.wrapping_sub(160 - levels.len()))
                    .copied()
                    .unwrap_or(0.);
                let height = 3. + level.min(1.).sqrt() * (2. * y - 5.);
                let color = if level >= 0.999 {
                    0xff3838
                } else if level > 0. {
                    ROSE
                } else {
                    LINE
                };
                b.rect(
                    i as f32 * w / 160.,
                    y - height / 2.,
                    2.8,
                    height,
                    1.4,
                    pause.interpolate(rgb(color), rgb(DIM)),
                );
            }
        },
    )
    .w_full()
    .h(px(148.))
}
