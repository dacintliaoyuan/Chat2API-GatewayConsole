//! A wrapped group of real GPUI buttons sharing one background marker.
use std::{cell::Cell, rc::Rc, time::Instant};

use gpui_kit::component::{
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex, ActiveTheme as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    canvas, div, fill, px, App, Bounds, IntoElement, Pixels, RenderOnce, SharedString,
    TestSupportExt as _, Window,
};

use crate::app::theme;

#[derive(Clone, Copy)]
struct Marker {
    last: Bounds<Pixels>,
    from: Bounds<Pixels>,
    target: Bounds<Pixels>,
    start: Option<Instant>,
}

impl Marker {
    fn at(target: Bounds<Pixels>) -> Self {
        Self {
            last: target,
            from: target,
            target,
            start: None,
        }
    }

    fn advance(&mut self, target: Bounds<Pixels>, window: &mut Window, cx: &App) -> Bounds<Pixels> {
        // When wrapping changes the row, never fly over unrelated buttons.
        if self.target.origin.y != target.origin.y || !theme::motion_enabled(cx) {
            *self = Self::at(target);
        } else if self.target != target {
            self.from = self.last;
            self.target = target;
            self.start = Some(Instant::now());
        }
        let t = theme::progress(self.start, 180, window, cx);
        let mut shown = target;
        if t < 1. {
            shown.origin.x = self.from.origin.x + (target.origin.x - self.from.origin.x) * t;
            shown.size.width =
                self.from.size.width + (target.size.width - self.from.size.width) * t;
        } else {
            self.start = None;
        }
        self.last = shown;
        shown
    }
}

struct Item {
    id: SharedString,
    label: SharedString,
    selected: bool,
    button: Button,
}

#[derive(IntoElement)]
pub(crate) struct Segmented {
    id: SharedString,
    items: Vec<Item>,
}

impl Segmented {
    pub(crate) fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            items: Vec::new(),
        }
    }

    pub(crate) fn item(
        mut self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        selected: bool,
        button: Button,
    ) -> Self {
        self.items.push(Item {
            id: id.into(),
            label: label.into(),
            selected,
            button,
        });
        self
    }
}

impl RenderOnce for Segmented {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let marker =
            window.use_keyed_state(format!("{}-slide", self.id), cx, |_, _| None::<Marker>);
        let selected_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let read = selected_bounds.clone();
        let theme = cx.theme();
        let mut neutral = theme.foreground;
        neutral.s = 0.;
        let selected_fill = neutral.opacity(if theme.is_dark() { 0.135 } else { 0.085 });
        let mut row = h_flex()
            .id(self.id)
            .test_support()
            .relative()
            .min_w_0()
            .max_w_full()
            .flex_wrap()
            .gap(px(2.))
            .p(px(2.))
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background.opacity(0.65))
            // Measure the chosen button during prepaint, then paint below
            // every label. Coordinates are local so scrolling never trails.
            .child(
                canvas(
                    |_, _, _| (),
                    move |track, _, window, cx| {
                        let Some(mut target) = read.get() else { return };
                        target.origin -= track.origin;
                        let mut shown = marker.update(cx, |marker, cx| {
                            marker
                                .get_or_insert_with(|| Marker::at(target))
                                .advance(target, window, cx)
                        });
                        shown.origin += track.origin;
                        window.paint_quad(fill(shown, selected_fill).corner_radii(px(5.)));
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            );
        for item in self.items {
            let measurement = selected_bounds.clone();
            let variant = ButtonCustomVariant::new(cx)
                .foreground(theme.foreground)
                .hover(neutral.opacity(0.045))
                .active(neutral.opacity(0.075));
            row = row.child(
                div()
                    .id(item.id)
                    .test_support()
                    .aria_label(item.label)
                    .relative()
                    .flex_none()
                    .when(item.selected, |cell| {
                        cell.child(
                            canvas(
                                move |bounds, _, _| measurement.set(Some(bounds)),
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0()
                            .size_full(),
                        )
                    })
                    .child(
                        item.button
                            .custom(variant)
                            .toggled(item.selected)
                            .border_1()
                            .border_color(theme.transparent),
                    ),
            );
        }
        row
    }
}
