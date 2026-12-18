//! Compact actions keep one name for the pointer, keyboard and screen reader.
mod motion;

use gpui_kit::base::Disableable as _;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    ActiveTheme as _, IconName, Sizable as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    anchored, deferred, div, point, px, AnyElement, App, ClickEvent, IntoElement, ParentElement,
    RenderOnce, SharedString, Styled, TestSupportExt as _, Window,
};

type InlineBuilder =
    dyn FnOnce(gpui_kit::component::Icon, Option<gpui_kit::Entity<motion::Feedback>>) -> AnyElement;

/// Animate only the glyph. The row keeps its existing hit target, focus,
/// click handler, tooltip and layout, including in icon-only mode.
#[derive(IntoElement)]
struct InlineAction {
    id: SharedString,
    glyph: gpui_kit::assets::IconName,
    build: Box<InlineBuilder>,
}

pub(crate) fn inline_action<Hit: StatefulInteractiveElement + IntoElement + 'static>(
    id: impl Into<SharedString>,
    glyph: impl Into<gpui_kit::assets::IconName>,
    build: impl FnOnce(gpui_kit::component::Icon) -> Hit + 'static,
) -> impl IntoElement {
    InlineAction {
        id: id.into(),
        glyph: glyph.into(),
        build: Box::new(move |icon, feedback| {
            let target = build(icon);
            match feedback {
                Some(state) => motion::track(target, state).into_any_element(),
                None => target.into_any_element(),
            }
        }),
    }
}

impl RenderOnce for InlineAction {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let active = crate::app::theme::motion_enabled(cx);
        let state = window.use_keyed_state(format!("{}-motion", self.id), cx, |_, _| {
            motion::Feedback::default()
        });
        let icon = state.update(cx, |motion, _| {
            motion.icon(self.glyph, false, active, window)
        });
        (self.build)(icon, active.then_some(state))
    }
}

pub(crate) fn text_icon_button(
    id: impl Into<SharedString>,
    glyph: impl Into<gpui_kit::assets::IconName>,
    button: Button,
) -> impl IntoElement {
    let id = id.into();
    let hit = format!("{id}-hit");
    inline_action(id, glyph, move |icon| {
        div().id(hit).flex_none().child(button.icon(icon))
    })
}

#[derive(IntoElement)]
pub(crate) struct IconButton {
    id: SharedString,
    name: SharedString,
    button: Button,
    glyph: gpui_kit::assets::IconName,
    disabled: bool,
    refreshing: bool,
    handler: Option<std::rc::Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>>,
}

pub(crate) fn icon_button(
    id: impl Into<SharedString>,
    icon: impl Into<gpui_kit::assets::IconName>,
    name: impl Into<SharedString>,
) -> IconButton {
    let id = id.into();
    let name = name.into();
    let button = Button::new(id.clone())
        .compact()
        .ghost()
        .accessibility_label(name.clone())
        .tooltip(name.clone());
    IconButton {
        id,
        name,
        button,
        glyph: icon.into(),
        disabled: false,
        refreshing: false,
        handler: None,
    }
}

impl gpui_kit::base::Selectable for IconButton {
    fn selected(mut self, selected: bool) -> Self {
        self.button = self.button.selected(selected);
        self
    }
    fn is_selected(&self) -> bool {
        self.button.is_selected()
    }
}

impl IconButton {
    fn animates(&self, motion: bool) -> bool {
        // A page may also disable all actions while its own read is active.
        // Keep progress visible while the underlying button rejects input.
        motion && (self.refreshing || !self.disabled)
    }

    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self.button = self.button.disabled(disabled || self.refreshing);
        self
    }

    pub(crate) fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.handler = Some(std::rc::Rc::new(handler));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let keyboard = focus.is_focused(window) && window.last_input_was_keyboard();
        let feedback = window.use_keyed_state(format!("{}-motion", self.id), cx, |_, _| {
            motion::Feedback::default()
        });
        let animate = self.animates(crate::app::theme::motion_enabled(cx));
        let glyph = feedback.update(cx, |state, _| {
            state.icon(self.glyph, self.refreshing, animate, window)
        });
        let mut button = self.button.icon(glyph);
        if let Some(handler) = self.handler {
            let state = feedback.clone();
            let refresh = self.glyph == gpui_kit::assets::IconName::RefreshCw;
            button = button.on_click(move |event, window, cx| {
                if refresh && animate {
                    state.update(cx, |feedback, cx| {
                        feedback.activate(std::time::Instant::now());
                        cx.notify();
                    });
                }
                handler(event, window, cx);
            });
        }
        // GPUI's managed tooltip listens to hover only. Keep the keyboard hint
        // out of layout, including when the trigger lives inside an input.
        div()
            .id(format!("{}-hit", self.id))
            .flex_none()
            .relative()
            .when(animate && !self.refreshing, |el| {
                motion::track(el, feedback)
            })
            .child(
                button
                    .track_focus(&focus)
                    .when(keyboard, |b| b.bg(cx.theme().muted)),
            )
            .when(keyboard, |row| {
                let hint = div()
                    .id(format!("{}-hint", self.id))
                    .test_support()
                    .aria_label(self.name.clone())
                    .text_xs()
                    .text_color(cx.theme().popover_foreground)
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(cx.theme().border)
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .max_w(px(280.))
                    .child(self.name);
                row.child(
                    deferred(
                        anchored()
                            .snap_to_window_with_margin(px(6.))
                            .offset(point(px(0.), window.rem_size() * 2.25))
                            .child(hint),
                    )
                    .with_priority(3),
                )
            })
    }
}

/// Long explanations never replace visible warnings or failure messages.
pub(crate) fn info_button(
    id: &'static str,
    title: &'static str,
    explanation: impl Into<SharedString>,
) -> impl IntoElement {
    let explanation = explanation.into();
    gpui_kit::component::popover::Popover::new(format!("{id}-info"))
        .p_2()
        .trigger(icon_button(id, IconName::Info, title))
        .content(move |_, window, _| {
            div()
                .id(format!("{id}-text"))
                .test_support()
                .aria_label(explanation.clone())
                .max_w((window.viewport_size().width - px(56.)).min(px(324.)))
                .text_sm()
                .whitespace_normal()
                .child(explanation.clone())
        })
}

/// Hand refresh runs with the real read, never with a cosmetic timer.
pub(crate) fn refresh_button(
    id: &'static str,
    target: &'static str,
    busy: bool,
    cx: &App,
) -> IconButton {
    let name = if busy {
        format!("正在刷新{target}")
    } else {
        format!("刷新{target}")
    };
    let mut action = icon_button(id, IconName::RefreshCw, name);
    if busy {
        action.refreshing = true;
        action.button = action.button.disabled(true);
        if !crate::app::theme::motion_enabled(cx) {
            action.glyph = IconName::LoaderCircle.into();
            action.button = action
                .button
                .label("刷新中")
                .text_color(cx.theme().foreground);
        }
    }
    action
}

pub(crate) fn filter_button(
    id: &'static str,
    target: &'static str,
    count: usize,
    expanded: bool,
    cx: &App,
) -> IconButton {
    let name = if count == 0 {
        format!("筛选{target}")
    } else {
        format!("筛选{target}，已应用 {count} 项")
    };
    let mut action = icon_button(id, gpui_kit::assets::IconName::Funnel, name);
    action.button = action
        .button
        .aria_expanded(expanded)
        .when(expanded || count > 0, |b| {
            b.bg(cx.theme().accent)
                .text_color(cx.theme().accent_foreground)
        })
        .when(count > 0, |b| b.label(count.to_string()));
    action
}

/// The worker reports completed pages. A repaint is requested only when
/// progress changes, and the listener ends when the job is released.
pub(crate) fn export_job<T: 'static>(cx: &mut gpui_kit::Context<T>) -> crate::usage::ExportCancel {
    let (job, updates) = crate::usage::ExportCancel::with_updates();
    cx.spawn(async move |this, cx| {
        while updates.recv().await.is_ok() {
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        }
    })
    .detach();
    job
}

pub(crate) fn export_button(
    id: &'static str,
    name: impl Into<SharedString>,
    job: Option<&crate::usage::ExportCancel>,
    ready: bool,
    unit: &'static str,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    if let Some(job) = job {
        let stopping = job.is_cancelled();
        let count = job.processed();
        let progress = if count > 0 {
            format!("已读取 {count} {unit}")
        } else {
            "正在导出…".to_string()
        };
        return gpui_kit::component::h_flex()
            .gap_1()
            .items_center()
            .flex_wrap()
            .child(
                div()
                    .id(format!("{id}-progress"))
                    .test_support()
                    .aria_label(progress.clone())
                    .text_xs()
                    .child(progress),
            )
            .child(
                Button::new(id)
                    .small()
                    .label(if stopping {
                        "正在取消…"
                    } else {
                        "取消导出"
                    })
                    .disabled(stopping)
                    .on_click(handler),
            )
            .into_any_element();
    }
    icon_button(id, gpui_kit::assets::IconName::Download, name)
        .disabled(!ready)
        .on_click(handler)
        .into_any_element()
}

// Only the extra actions missing from GPUI's default subset need to be
// added from the full, bundled Lucide catalog.
gpui_kit::assets::icon_assets!(ExtraIcons, [Funnel, Download, ClipboardCopy]);
pub struct DesktopIcons;
impl gpui_kit::AssetSource for DesktopIcons {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match ExtraIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        Ok(paths)
    }
}

#[test]
fn desktop_source_has_toolbar_and_default_component_icons() {
    use gpui_kit::{assets::IconName, AssetSource as _};
    for icon in [
        IconName::ClipboardCopy,
        IconName::Download,
        IconName::Funnel,
        IconName::RefreshCw,
        IconName::Eye,
    ] {
        assert!(DesktopIcons.load(&icon.path()).unwrap().is_some());
    }
}

/// Keep the keyboard path and clear operation identical in every search field.
pub(crate) fn search_input(
    id: &'static str,
    title: &'static str,
    field: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
    cx: &App,
) -> gpui_kit::component::input::Input {
    let input = field.clone();
    gpui_kit::component::input::Input::new(field)
        .id(id)
        .aria_label(title)
        .small()
        .prefix(IconName::Search)
        .when(!field.read(cx).value().is_empty(), |view| {
            view.suffix(
                icon_button(format!("{id}-clear"), IconName::Close, "清空搜索").on_click(
                    move |_, window, cx| {
                        input.update(cx, |input, cx| {
                            input.clean(window, cx);
                            input.focus(window, cx);
                        });
                    },
                ),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui_kit::test]
    fn disabled_busy_refresh_keeps_progress_but_never_enables_hover(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let busy = refresh_button("busy-refresh", "保留设置", true, cx).disabled(true);
            assert!(busy.refreshing && busy.disabled);
            assert!(busy.animates(true));
            assert!(!busy.animates(false));
            let idle = refresh_button("idle-refresh", "保留设置", false, cx).disabled(true);
            assert!(!idle.animates(true));
        });
    }
}
