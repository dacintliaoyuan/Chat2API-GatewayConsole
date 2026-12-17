//! Theme previews and accent controls. Changes apply to the same snapshot
//! as persisted preferences, without replacing unrelated gateway settings.
use super::*;
use crate::config::{BackgroundTint, DarkStyle, DesktopConfig, Look, Material};

use gpui_kit::component::button::ButtonCustomVariant;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};

#[derive(Default)]
pub(super) struct Appearance {
    picker: Option<Entity<ColorPickerState>>,
    dragging_color: bool,
    pub(super) stack_colors: bool,
}

fn changed_fields(cfg: &DesktopConfig) -> Vec<&'static str> {
    let defaults = DesktopConfig::default();
    let a = &cfg.settings;
    let b = &defaults.settings;
    [
        ("主题", cfg.theme != defaults.theme),
        ("深色样式", a.look.dark != b.look.dark),
        (
            "强调色",
            a.accent != b.accent || a.look.accent_rgb != b.look.accent_rgb,
        ),
        ("背景材质", a.look.material != b.look.material),
        ("背景色调", a.look.tint != b.look.tint),
        ("降低透明度", a.reduce_transparency != b.reduce_transparency),
        (
            "背景图片",
            a.look.image.is_some() || a.look.image_opacity != b.look.image_opacity,
        ),
    ]
    .into_iter()
    .filter_map(|(field, changed)| changed.then_some(field))
    .collect()
}

fn miniature(mode: ThemeMode, black: bool, accent: gpui_kit::Hsla) -> impl IntoElement {
    let full = px(106.);
    let half = |dark: bool, right: bool| {
        let (frame, content, ink) = theme::preview_colors(dark, black);
        let mut rail = v_flex()
            .flex_none()
            .w(px(26.))
            .pt(px(11.))
            .px(px(5.))
            .gap(px(5.));
        for w in [15., 11., 16.] {
            rail = rail.child(
                div()
                    .h(px(3.))
                    .w(px(w))
                    .rounded_full()
                    .bg(ink.opacity(0.58)),
            );
        }
        h_flex()
            .w(full)
            .h_full()
            .bg(frame)
            .when(right, |v| v.ml(-full / 2.))
            .child(rail)
            .child(
                v_flex().flex_1().h_full().pt(px(5.)).child(
                    v_flex()
                        .h_full()
                        .w_full()
                        .p(px(6.))
                        .rounded_tl_md()
                        .bg(content)
                        .gap(px(5.))
                        .child(
                            h_flex()
                                .rounded_sm()
                                .pl_1()
                                .h(px(8.))
                                .bg(accent.opacity(0.22))
                                .child(div().bg(ink).h(px(3.)).w(px(36.)).rounded_full()),
                        )
                        .child(
                            div()
                                .ml_1()
                                .bg(ink.opacity(0.52))
                                .h(px(3.))
                                .w(px(44.))
                                .rounded_full(),
                        )
                        .child(
                            div()
                                .ml_1()
                                .bg(ink.opacity(0.46))
                                .h(px(3.))
                                .w(px(25.))
                                .rounded_full(),
                        )
                        .child(
                            h_flex()
                                .justify_end()
                                .child(div().h(px(9.)).w(px(21.)).rounded_md().bg(accent)),
                        ),
                ),
            )
    };
    h_flex()
        .rounded_sm()
        .overflow_hidden()
        .w(full)
        .h(px(58.))
        .flex_none()
        .when(mode == ThemeMode::System, |v| {
            v.child(
                div()
                    .w(full / 2.)
                    .h_full()
                    .overflow_hidden()
                    .child(half(false, false)),
            )
            .child(
                div()
                    .w(full / 2.)
                    .h_full()
                    .overflow_hidden()
                    .child(half(true, true)),
            )
        })
        .when(mode != ThemeMode::System, |v| {
            v.child(half(mode == ThemeMode::Dark, false))
        })
}

impl SettingsPage {
    pub(super) fn init_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = self.services.config_snapshot();
        let rgb = config.settings.look.accent_rgb;
        let default = rgb
            .map(theme::accent_color_from_argb)
            .unwrap_or(cx.theme().primary);
        let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(default));
        // ColorPicker emits Change for both intermediate slider motion and a
        // release. Its own preview tracks the drag at full HSLA precision.
        let sliders = picker.read(cx).sliders().clone();
        for slider in [
            sliders.hue(),
            sliders.saturation(),
            sliders.lightness(),
            sliders.alpha(),
        ] {
            self.subscriptions
                .push(cx.subscribe(slider, |page, _, event, _| {
                    page.appearance.dragging_color =
                        matches!(event, gpui_kit::component::slider::SliderEvent::Change(_));
                }));
        }
        self.subscriptions.push(cx.subscribe_in(
            &picker,
            window,
            |page, _, event: &ColorPickerEvent, w, cx| {
                let ColorPickerEvent::Change(value) = event;
                if page.appearance.dragging_color {
                    return;
                }
                let rgb = value.map(|v| theme::picker_rgb(v, cx));
                let mut cfg = page.services.config_snapshot();
                if cfg.settings.accent == AccentMode::Unified && cfg.settings.look.accent_rgb == rgb
                {
                    return;
                }
                cfg.settings.accent = AccentMode::Unified;
                cfg.settings.look.accent_rgb = rgb;
                // Do not feed a quantized RGB value back into its source.
                page.apply_look(&cfg, "强调色已切换", w, cx);
            },
        ));
        self.appearance.picker = Some(picker);
        self.init_picture(&config, window, cx);
    }

    pub(super) fn sync_look(
        &mut self,
        cfg: &DesktopConfig,
        reset: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let color = cfg
            .settings
            .look
            .accent_rgb
            .map(theme::accent_color_from_argb)
            .unwrap_or(cx.theme().primary);
        if let Some(picker) = &self.appearance.picker {
            picker.update(cx, |state, cx| state.set_value(color, window, cx));
        }
        self.sync_picture(cfg, reset, window, cx);
    }

    pub(super) fn update_look(
        &mut self,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut DesktopConfig),
    ) {
        let mut cfg = self.services.config_snapshot();
        let was = cfg.settings.look.image.clone();
        edit(&mut cfg);
        self.apply_look(&cfg, message, window, cx);
        self.sync_look(&cfg, was != cfg.settings.look.image, window, cx);
    }

    fn apply_look(
        &mut self,
        cfg: &DesktopConfig,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self.services.save_config(cfg);
        if result.is_ok() {
            // This saves the picture settings too, even when only the theme changed.
            self.picture.clear_save_error();
        }
        theme::apply_appearance(cfg, window, cx);
        self.preference_status = Some(save_message(message, result));
        cx.emit(SettingsEvent::AppearanceChanged);
        cx.notify();
    }

    fn choose_accent(
        &mut self,
        mode: AccentMode,
        rgb: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_look("强调色已切换", window, cx, |cfg| {
            cfg.settings.accent = mode;
            cfg.settings.look.accent_rgb = rgb;
        });
    }

    fn theme_previews(&self, cfg: &DesktopConfig, cx: &mut Context<Self>) -> impl IntoElement {
        // The three previews must also fit at the first expandable window
        // width, where the expanded rail leaves 360 px inside this card.
        let stacked = self.appearance.stack_colors;
        let mut cards = h_flex()
            .min_w_0()
            .flex_wrap()
            .gap_2()
            .when(stacked, |row| row.gap(px(6.)));
        let primary = cx.theme().primary;
        for (id, label, mode) in [
            ("light", "浅色", ThemeMode::Light),
            ("dark", "深色", ThemeMode::Dark),
            ("system", "跟随系统", ThemeMode::System),
        ] {
            let chosen = cfg.theme == mode;
            let (hover, press) = theme::nav_interaction_surfaces(cx.theme(), false);
            let button = Button::new(format!("settings-theme-{id}-button"))
                .custom(ButtonCustomVariant::new(cx).hover(hover).active(press))
                .toggled(chosen)
                .accessibility_label(label)
                .p_1()
                .h(px(74.) + theme::metric(cx, 24., 22.))
                .w(px(if stacked { 114. } else { 118. }))
                .rounded_lg()
                .border_1()
                .border_color(if chosen { primary } else { cx.theme().border })
                .child(
                    v_flex()
                        .gap_1()
                        .items_center()
                        .child(miniature(
                            mode,
                            cfg.settings.look.dark == DarkStyle::Black,
                            primary,
                        ))
                        .child(
                            h_flex()
                                .gap_1()
                                .child(div().text_sm().font_medium().child(label))
                                .when(chosen, |row| {
                                    row.child(
                                        Icon::from(IconName::Check)
                                            .size(px(14.))
                                            .text_color(primary),
                                    )
                                }),
                        ),
                )
                .on_click(cx.listener(move |page, _, w, cx| {
                    page.update_look("主题已切换", w, cx, |cfg| cfg.theme = mode);
                }));
            cards = cards.child(button);
        }
        setting_card(
            "settings-theme",
            IconName::Palette,
            "主题",
            "",
            cards,
            self.appearance.stack_colors,
            cx,
        )
    }

    fn swatches(
        &self,
        cfg: &DesktopConfig,
        tint: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let s = &cfg.settings;
        let mut row = h_flex().min_w_0().max_w_full().flex_wrap().gap(px(4.));
        for (key, title, color) in theme::SWATCHES {
            let chosen = if tint {
                s.look.tint == BackgroundTint::Color(color)
            } else {
                s.accent == AccentMode::Unified && s.look.accent_rgb == Some(color)
            };
            let id = format!("look-{}-{key}", if tint { "tint" } else { "swatch" });
            let name = format!("{title} · #{color:06X}");
            let (hover, press) = theme::nav_interaction_surfaces(cx.theme(), false);
            row = row.child(
                Button::new(id)
                    .custom(ButtonCustomVariant::new(cx).hover(hover).active(press))
                    .accessibility_label(name.clone())
                    .tooltip(name)
                    .toggled(chosen)
                    .size(px(30.))
                    .p_0()
                    .rounded_full()
                    .border_1()
                    .border_color(if chosen {
                        cx.theme().foreground
                    } else {
                        cx.theme().transparent
                    })
                    .child(
                        div()
                            .size(px(22.))
                            .rounded_full()
                            .bg(theme::accent_color_from_argb(color)),
                    )
                    .on_click(cx.listener(move |page, _, w, cx| {
                        if tint {
                            page.update_look("背景色调已切换", w, cx, |cfg| {
                                cfg.settings.look.tint = BackgroundTint::Color(color)
                            });
                        } else {
                            page.choose_accent(AccentMode::Unified, Some(color), w, cx);
                        }
                    })),
            );
        }
        row
    }

    fn accent_row(&self, cfg: &DesktopConfig, cx: &mut Context<Self>) -> impl IntoElement {
        let s = &cfg.settings;
        let defaults = s.accent == AccentMode::Unified && s.look.accent_rgb.is_none();
        let custom = s.accent == AccentMode::Unified
            && s.look
                .accent_rgb
                .is_some_and(|rgb| !theme::SWATCHES.iter().any(|v| v.2 == rgb));
        let controls = h_flex()
            .max_w_full()
            .min_w_0()
            .flex_wrap()
            .gap_2()
            .child(
                Button::new("settings-accent-unified-button")
                    .ghost()
                    .compact()
                    .label("默认")
                    .toggled(defaults)
                    .on_click(cx.listener(|page, _, w, cx| {
                        page.choose_accent(AccentMode::Unified, None, w, cx)
                    })),
            )
            .child(
                Button::new("settings-accent-system-button")
                    .ghost()
                    .compact()
                    .label("跟随 Windows")
                    .toggled(s.accent == AccentMode::System)
                    .on_click(cx.listener(|page, _, w, cx| {
                        page.choose_accent(AccentMode::System, None, w, cx)
                    })),
            )
            .when_some(self.appearance.picker.as_ref(), |row, picker| {
                row.child(
                    div()
                        .id("look-custom")
                        .test_support()
                        .aria_label("自定义强调色")
                        .child(
                            ColorPicker::new(picker)
                                .small()
                                .label(if custom {
                                    format!("#{:06X}", s.look.accent_rgb.unwrap_or_default())
                                } else {
                                    "自定义".into()
                                })
                                .accessibility_label("自定义强调色和十六进制值")
                                .anchor(gpui_kit::Anchor::TopRight),
                        ),
                )
            });
        setting_card(
            "settings-accent",
            IconName::Palette,
            "强调色",
            "用于主要操作、开关和导航指示条。透明色与卡片底色混合后保存。",
            // Swatches and their actions keep separate lines while the rail moves.
            v_flex()
                .min_w_0()
                .max_w_full()
                .items_end()
                .gap_1()
                .child(self.swatches(cfg, false, cx))
                .child(controls),
            self.appearance.stack_colors,
            cx,
        )
    }

    pub(super) fn color_settings(
        &self,
        cfg: &DesktopConfig,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let fields = changed_fields(cfg);
        let changes = fields.len();
        let reset_name = if fields.is_empty() {
            "重置外观".to_owned()
        } else {
            format!("重置外观，恢复默认的{}", fields.join("、"))
        };
        let dark = cfg.settings.look.dark;
        let header = h_flex()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .justify_between()
            .gap_2()
            .child(setting_group_title("主题与颜色", cx))
            .child(
                Button::new("look-reset")
                    .ghost()
                    .compact()
                    .disabled(changes == 0)
                    .label(if changes > 0 {
                        format!("重置外观（{changes} 项已更改）")
                    } else {
                        "重置外观".into()
                    })
                    .accessibility_label(reset_name.clone())
                    .tooltip(format!(
                        "{reset_name}。保留信息密度、缩放、侧栏和其他设置。"
                    ))
                    .on_click(cx.listener(|page, _, w, cx| {
                        page.picture.invalidate();
                        page.update_look("已恢复默认外观", w, cx, |cfg| {
                            let d = DesktopConfig::default();
                            cfg.theme = d.theme;
                            cfg.settings.accent = d.settings.accent;
                            cfg.settings.reduce_transparency = d.settings.reduce_transparency;
                            cfg.settings.look = Look::default();
                        });
                    })),
            );
        v_flex()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .child(header)
            .child(self.theme_previews(cfg, cx))
            .child(choice_row(
                "look-dark",
                IconName::Moon,
                "深色样式",
                "选择深色主题时生效。",
                [
                    ("look-dark-gray", "深灰", dark == DarkStyle::Gray),
                    ("look-dark-black", "近黑", dark == DarkStyle::Black),
                ],
                cx,
                |page, i, w, cx| {
                    page.update_look("深色样式已切换", w, cx, |cfg| {
                        cfg.settings.look.dark = if i == 1 {
                            DarkStyle::Black
                        } else {
                            DarkStyle::Gray
                        }
                    })
                },
            ))
            .child(self.accent_row(cfg, cx))
    }

    pub(super) fn materials(
        &self,
        cfg: &DesktopConfig,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let material = cfg.settings.look.material;
        let tint = cfg.settings.look.tint;
        let detail = if cfg.settings.reduce_transparency {
            "已降低透明度。关闭后恢复所选材质。"
        } else {
            "系统不支持时自动使用纯色。"
        };
        v_flex()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .child(choice_row(
                "look-material",
                IconName::WindowRestore,
                "背景材质",
                detail,
                [
                    ("look-material-mica", "云母", material == Material::Mica),
                    (
                        "look-material-alt",
                        "云母 Alt",
                        material == Material::MicaAlt,
                    ),
                    (
                        "look-material-acrylic",
                        "亚克力",
                        material == Material::Acrylic,
                    ),
                    ("look-material-solid", "纯色", material == Material::Solid),
                ],
                cx,
                |page, i, w, cx| {
                    page.update_look("背景材质已更新", w, cx, |cfg| {
                        cfg.settings.look.material = [
                            Material::Mica,
                            Material::MicaAlt,
                            Material::Acrylic,
                            Material::Solid,
                        ][i]
                    })
                },
            ))
            .child(choice_row(
                "look-tint",
                IconName::Palette,
                "背景色调",
                "纯白仅在浅色主题下生效。",
                [
                    ("look-tint-default", "默认", tint == BackgroundTint::Default),
                    ("look-tint-accent", "强调色", tint == BackgroundTint::Accent),
                    ("look-tint-paper", "纸张", tint == BackgroundTint::Paper),
                    ("look-tint-white", "纯白", tint == BackgroundTint::White),
                ],
                cx,
                |page, i, w, cx| {
                    page.update_look("背景色调已更新", w, cx, |cfg| {
                        cfg.settings.look.tint = [
                            BackgroundTint::Default,
                            BackgroundTint::Accent,
                            BackgroundTint::Paper,
                            BackgroundTint::White,
                        ][i]
                    })
                },
            ))
            .child(setting_row_card(
                "look-tone-colors",
                IconName::Palette,
                "预设色调",
                "选择一种背景底色。",
                self.swatches(cfg, true, cx),
                cx,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::{GatewayStatus, InstancePaths};
    use gpui_kit::base::Root;
    use gpui_kit::component::slider::SliderEvent;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{size, AppContext, TestAppContext, VisualTestContext};

    #[gpui_kit::test]
    fn picker_drag_keeps_slider_precision_and_saves_only_on_release(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.json");
        let paths = InstancePaths::under(dir.path());
        let cfg = DesktopConfig::default();
        let status = GatewayStatus {
            state: GatewayState::Stopped,
            port: cfg.model_api_port,
            base_url: paths.base_url(cfg.model_api_port),
            supervision_log: paths.supervision_log.clone(),
        };
        let services = Arc::new(Services::new(
            paths,
            Some(path.clone()),
            cfg,
            LoadOutcome::Missing,
            Arc::new(Mutex::new(status)),
            Arc::new(Mutex::new(None)),
        ));
        let page = cx.new(|cx| SettingsPage::new(cx, services.clone()));
        let handle = cx.open_window(size(px(1060.), px(900.)), |window, cx| {
            Root::new(page.clone(), window, cx)
        });
        let mut window = VisualTestContext::from_window(handle.into(), cx);
        let (picker, alpha) = window.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.find("page-settings").visible(), "真实窗口必须渲染设置页");
            assert!(
                w.find("settings-nav-appearance").visible(),
                "设置页必须显示外观导航"
            );
            w.click("settings-nav-appearance", cx);
            w.render_frame(cx);
            let custom = w.find("look-custom");
            assert!(custom.visible(), "外观页必须显示自定义强调色入口");
            assert_eq!(custom.label(), Some("自定义强调色"));
            assert!(
                custom.bounds().size.width > px(0.) && custom.bounds().size.height > px(0.),
                "自定义强调色入口必须有可点击区域"
            );
            let picker = page.read(cx).appearance.picker.clone().expect("picker");
            assert!(!picker.read(cx).is_open(), "选色器初始应关闭");
            w.click("look-custom", cx);
            w.render_frame(cx);
            assert!(picker.read(cx).is_open(), "点击应打开选色器");
            w.click("look-custom", cx);
            w.render_frame(cx);
            assert!(!picker.read(cx).is_open(), "再次点击应关闭选色器");
            picker.update(cx, |p, cx| p.sync_pending_value(w, cx));
            let alpha = picker.read(cx).sliders().alpha().clone();
            (picker, alpha)
        });
        for level in [0.61, 0.38] {
            window.update(|w, cx| {
                alpha.update(cx, |s, cx| {
                    s.set_value(level, w, cx);
                    cx.emit(SliderEvent::Change(s.value()));
                });
            });
            window.cx.run_until_parked();
            window.update(|_, cx| {
                assert!((alpha.read(cx).value().start() - level).abs() < 0.0001);
                assert!((picker.read(cx).value().unwrap().a - level).abs() < 0.0001);
            });
            assert!(
                !path.exists(),
                "slider motion persisted an intermediate color"
            );
        }
        window.update(|_, cx| {
            alpha.update(cx, |s, cx| cx.emit(SliderEvent::Release(s.value())));
        });
        window.cx.run_until_parked();
        let saved = match config::load_from(&path) {
            config::LoadOutcome::Loaded(cfg) => cfg,
            other => panic!("{other:?}"),
        };
        assert!(saved.settings.look.accent_rgb.is_some());
        assert_eq!(
            saved.settings.look.accent_rgb,
            services.config_snapshot().settings.look.accent_rgb
        );
        window.update(|w, cx| {
            assert!((alpha.read(cx).value().start() - 0.38).abs() < 0.0001);
            picker.update(cx, |p, cx| {
                p.commit_hex(&format!("#{:06X}", theme::SWATCHES[2].2), w, cx)
                    .expect("valid RGB");
            });
        });
        window.cx.run_until_parked();
        assert_eq!(
            services.config_snapshot().settings.look.accent_rgb,
            Some(theme::SWATCHES[2].2)
        );
        window.update(|w, cx| {
            let swatch = w.find("look-swatch-indigo");
            assert!(swatch.visible(), "预设色板按钮必须可见");
            w.click("look-swatch-indigo", cx);
        });
        window.cx.run_until_parked();
        window.update(|w, cx| {
            w.render_frame(cx);
            assert_eq!(
                services.config_snapshot().settings.look.accent_rgb,
                Some(theme::SWATCHES[1].2)
            );
            assert_eq!(
                picker.read(cx).value().unwrap(),
                theme::accent_color_from_argb(theme::SWATCHES[1].2)
            );
            assert_eq!(alpha.read(cx).value().start(), 1.);
        });
    }
}
