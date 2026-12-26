use super::*;

const CONTROL_SPRING: SpringConfig = SpringConfig::new(1296., 72., 1.);

pub(super) fn spring<T: SpringTarget>(target: T) -> SpringAnimation<T> {
    SpringAnimation::new(CONTROL_SPRING)
        .with_epsilon(0.005)
        .to(target)
}

pub(super) fn enter(id: impl Into<ElementId>, el: Div, delay: u64) -> impl IntoElement {
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(delay + 240)),
        move |el, t| {
            let progress = ((t * (delay + 240) as f32 - delay as f32) / 240.).clamp(0., 1.);
            let remaining = (1. - progress).powi(3);
            el.relative()
                .top(px(10. * remaining))
                .opacity(1. - remaining)
        },
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pointer {
    Idle,
    Hover,
    Down,
}

#[derive(IntoElement)]
pub(super) struct Control {
    id: ElementId,
    enabled: bool,
    selected: bool,
    hover_spring: SpringConfig,
    pressed_opacity: f32,
    face: Face,
}

impl Control {
    pub(super) fn card_motion(mut self) -> Self {
        // The illustrated playhead travels much farther than a button highlight.
        self.hover_spring = SpringConfig::new(324., 36., 1.);
        self.pressed_opacity = 0.94;
        self
    }
}

#[derive(IntoElement)]
struct Face {
    body: Stateful<Div>,
    hover: AnimationPhase,
    selected: AnimationPhase,
    paint: Box<dyn FnOnce(Stateful<Div>, AnimationPhase, AnimationPhase) -> Stateful<Div>>,
}

impl RenderOnce for Face {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        (self.paint)(self.body, self.hover, self.selected)
    }
}

impl Styled for Control {
    fn style(&mut self) -> &mut StyleRefinement {
        self.face.body.style()
    }
}

pub(super) fn control(
    body: Stateful<Div>,
    enabled: bool,
    selected: bool,
    paint: impl FnOnce(Stateful<Div>, AnimationPhase, AnimationPhase) -> Stateful<Div> + 'static,
) -> Control {
    Control {
        id: Element::id(&body).expect("controls have an id"),
        enabled,
        selected,
        hover_spring: CONTROL_SPRING,
        pressed_opacity: 0.72,
        face: Face {
            body,
            hover: AnimationPhase::default(),
            selected: AnimationPhase::default(),
            paint: Box::new(paint),
        },
    }
}

impl RenderOnce for Control {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pointer = window.use_keyed_state(self.id.clone(), cx, |_, _| Pointer::Idle);
        let state = *pointer.read(cx);
        let mut face = self.face;
        let hover = pointer.clone();
        face.body = face
            .body
            .on_hover(move |inside, _, cx| {
                let next = if *inside {
                    Pointer::Hover
                } else {
                    Pointer::Idle
                };
                hover.write(cx, next);
            })
            .when(self.enabled, |el| {
                let down = pointer.clone();
                let up = pointer.clone();
                el.on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    down.write(cx, Pointer::Down)
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    up.write(cx, Pointer::Hover)
                })
                .when(state == Pointer::Down, |el| {
                    el.on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        pointer.write(cx, Pointer::Idle)
                    })
                })
            });
        let opacity = if !self.enabled && !self.selected {
            0.35
        } else if self.enabled && state == Pointer::Down {
            self.pressed_opacity
        } else {
            1.
        };
        face.with_spring("selection", spring(self.selected), |mut face, t| {
            face.selected = t;
            face
        })
        .with_spring(
            "hover",
            SpringAnimation::new(self.hover_spring)
                .with_epsilon(0.005)
                .to(self.enabled && state != Pointer::Idle),
            |el, t| {
                el.map_element(|mut face| {
                    face.hover = t;
                    face
                })
            },
        )
        .with_spring(self.id, spring(opacity), |el, alpha| {
            el.map_element(|el| {
                el.map_element(|mut face| {
                    face.body = face.body.opacity(alpha);
                    face
                })
            })
        })
    }
}
