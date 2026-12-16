//! A wallpaper is decoded once outside the UI thread. Only the current
//! selection can publish a result. Failed replacements leave the old image.
use super::*;
use crate::config::DesktopConfig;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::{img, ObjectFit, RenderImage};

// A fixed theme wash protects labels over a completely white or black
// image. The slider covers the full usable range of the wallpaper layer.
fn picture_alpha(level: u8, dark: bool) -> f32 {
    let t = level.min(100) as f32 / 100.;
    let cap = if dark { 0.145 } else { 0.20 };
    cap * t * (2. - t)
}

#[derive(Default)]
pub(super) struct Picture {
    loaded: Option<(PathBuf, Arc<RenderImage>)>,
    generation: u64,
    loading: bool,
    load_error: Option<String>,
    save_error: Option<String>,
    input: Option<Entity<InputState>>,
    editing: bool,
    slider: Option<Entity<SliderState>>,
    preview: Option<u8>,
}

impl Picture {
    pub(super) fn clear_save_error(&mut self) {
        self.save_error = None;
    }

    pub(super) fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.loading = false;
        self.editing = false;
        self.preview = None;
        self.load_error = None;
    }
    fn release(&mut self, window: &mut Window, cx: &mut App) {
        if let Some((_, old)) = self.loaded.take() {
            cx.drop_image(old, Some(window));
        }
    }
    fn opacity(&self, cfg: &DesktopConfig) -> u8 {
        self.preview.unwrap_or(cfg.settings.look.image_opacity)
    }
    fn error_message(&self) -> Option<String> {
        match (&self.load_error, &self.save_error) {
            (Some(load), Some(save)) => Some(format!("{load} {save}")),
            (Some(load), None) => Some(load.clone()),
            (None, Some(save)) => Some(save.clone()),
            (None, None) => None,
        }
    }
}

impl SettingsPage {
    pub(super) fn init_picture(
        &mut self,
        cfg: &DesktopConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(cfg.settings.look.image_opacity as f32)
        });
        self.subscriptions.push(cx.subscribe_in(
            &slider,
            window,
            |page, _, event: &SliderEvent, _, cx| {
                let mut cfg = page.services.config_snapshot();
                if cfg.settings.look.image.is_none() || cfg.settings.reduce_transparency {
                    return;
                }
                match event {
                    SliderEvent::Change(v) => {
                        page.picture.preview = Some(v.start().round().clamp(0., 100.) as u8)
                    }
                    SliderEvent::Release(v) => {
                        page.picture.preview = None;
                        let level = v.start().round().clamp(0., 100.) as u8;
                        if level != cfg.settings.look.image_opacity
                            || page.picture.save_error.is_some()
                        {
                            cfg.settings.look.image_opacity = level;
                            page.persist_picture(&cfg, cx);
                            cx.notify();
                            return;
                        }
                    }
                }
                cx.emit(SettingsEvent::BackgroundChanged);
                cx.notify();
            },
        ));
        self.picture.slider = Some(slider);
        self.picture.input =
            Some(cx.new(|cx| InputState::new(window, cx).placeholder("粘贴本机图片路径")));
    }

    pub(super) fn sync_picture(
        &mut self,
        cfg: &DesktopConfig,
        reset: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let look = &cfg.settings.look;
        if reset || cfg.settings.reduce_transparency {
            self.picture.invalidate();
            if let Some(input) = &self.picture.input {
                input.update(cx, |input, cx| input.set_value("", window, cx));
            }
        }
        if let Some(slider) = &self.picture.slider {
            let level = self.picture.opacity(cfg) as f32;
            slider.update(cx, |slider, cx| slider.set_value(level, window, cx));
        }
        if self.picture.loaded.as_ref().map(|(p, _)| p) != look.image.as_ref() {
            self.picture.release(window, cx);
        }
        if !cfg.settings.reduce_transparency
            && self.picture.loaded.is_none()
            && !self.picture.loading
            && self.picture.load_error.is_none()
        {
            self.restore_picture(cx);
        }
    }

    pub(super) fn restore_picture(&mut self, cx: &mut Context<Self>) {
        let cfg = self.services.config_snapshot();
        if !cfg.settings.reduce_transparency {
            if let Some(path) = cfg.settings.look.image {
                self.read_picture(path, false, cx);
            }
        }
    }

    fn persist_picture(&mut self, cfg: &DesktopConfig, cx: &mut Context<Self>) {
        self.save_picture(cfg);
        cx.emit(SettingsEvent::BackgroundChanged);
    }

    fn retry_picture_save(&mut self, cx: &mut Context<Self>) {
        if self.picture.save_error.is_some()
            && self.picture.preview.is_none()
            && !self.picture.loading
        {
            self.save_picture(&self.services.config_snapshot());
            cx.notify();
        }
    }

    fn save_picture(&mut self, cfg: &DesktopConfig) {
        match self.services.save_config(cfg) {
            Ok(()) => self.picture.clear_save_error(),
            Err(_) => {
                self.picture.save_error =
                    Some("本次更改已生效，但未能保存。请检查配置目录权限。".into())
            }
        }
    }

    fn choose_picture(&mut self, cx: &mut Context<Self>) {
        if self.picture.loading {
            return;
        }
        self.picture.invalidate();
        let generation = self.picture.generation;
        self.picture.loading = true;
        let dialog = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择本机背景图片".into()),
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = dialog.await;
            let _ = this.update(cx, |page, cx| {
                if generation != page.picture.generation {
                    return;
                }
                page.picture.loading = false;
                match result {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        page.read_picture(paths.remove(0), true, cx)
                    }
                    Ok(Ok(None)) => {}
                    _ => {
                        page.picture.load_error =
                            Some("无法打开图片选择器，可改用粘贴路径。".into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn read_picture(&mut self, path: PathBuf, replace: bool, cx: &mut Context<Self>) {
        self.picture.invalidate();
        if path.to_str().is_none() {
            self.picture.load_error = Some("无法保存这个文件名，请重新命名后再选择。".into());
            cx.notify();
            return;
        }
        let mut check = self.services.config_snapshot().settings.look;
        let previous = check.image.replace(path.clone());
        if check.validate().is_err() {
            self.picture.load_error = Some("请选择本机图片，或粘贴完整的本地路径。".into());
            cx.notify();
            return;
        }
        let generation = self.picture.generation;
        self.picture.loading = true;
        let source = path.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { theme::backdrop::read(&source) })
                .await;
            let _ = this.update(cx, |page, cx| {
                if generation != page.picture.generation {
                    return;
                }
                page.picture.loading = false;
                let mut cfg = page.services.config_snapshot();
                if cfg.settings.look.image != previous || cfg.settings.reduce_transparency {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(image) => {
                        if let Some((_, old)) = page.picture.loaded.replace((path.clone(), image)) {
                            cx.drop_image(old, None);
                        }
                        if replace {
                            cfg.settings.look.image = Some(path);
                            page.persist_picture(&cfg, cx);
                        } else {
                            cx.emit(SettingsEvent::BackgroundChanged);
                        }
                    }
                    Err(message) => page.picture.load_error = Some(message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_picture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut cfg = self.services.config_snapshot();
        cfg.settings.look.image = None;
        cfg.settings.look.image_opacity = crate::config::Look::default().image_opacity;
        self.picture.invalidate();
        self.picture.release(window, cx);
        self.persist_picture(&cfg, cx);
        self.sync_picture(&cfg, true, window, cx);
        cx.notify();
    }

    pub(crate) fn picture_visible(&self, cfg: &DesktopConfig) -> bool {
        !cfg.settings.reduce_transparency
            && self.picture.opacity(cfg) > 0
            && self
                .picture
                .loaded
                .as_ref()
                .is_some_and(|(p, _)| Some(p) == cfg.settings.look.image.as_ref())
    }
    pub(crate) fn wallpaper(
        &self,
        cfg: &DesktopConfig,
        cx: &App,
    ) -> Option<impl IntoElement + use<>> {
        if !self.picture_visible(cfg) {
            return None;
        }
        let (_, image) = self.picture.loaded.as_ref()?;
        let alpha = picture_alpha(self.picture.opacity(cfg), cx.theme().is_dark());
        Some(
            div()
                .absolute()
                .inset_0()
                .size_full()
                .overflow_hidden()
                .opacity(alpha)
                .child(img(image.clone()).size_full().object_fit(ObjectFit::Cover)),
        )
    }

    pub(super) fn picture_card(
        &self,
        cfg: &DesktopConfig,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pic = &self.picture;
        let active = cfg.settings.look.image.is_some();
        let paused = cfg.settings.reduce_transparency;
        let busy = pic.loading;
        let blocked = busy || paused;
        let buttons = h_flex()
            .min_w_0()
            .max_w_full()
            .flex_wrap()
            .items_center()
            .gap_2()
            .when(active && !paused, |row| {
                if let Some((_, image)) = &pic.loaded {
                    row.child(
                        div()
                            .id("look-image-preview")
                            .test_support()
                            .overflow_hidden()
                            .w(px(72.))
                            .h(px(42.))
                            .rounded_md()
                            .child(img(image.clone()).size_full().object_fit(ObjectFit::Cover)),
                    )
                } else {
                    row.child(
                        Button::new("look-image-retry")
                            .compact()
                            .ghost()
                            .label("重新读取")
                            .disabled(busy)
                            .on_click(cx.listener(|page, _, _, cx| page.restore_picture(cx))),
                    )
                }
            })
            .child(
                Button::new("look-image-browse")
                    .compact()
                    .label(if busy {
                        "读取中…"
                    } else if active {
                        "更换图片"
                    } else {
                        "选择图片"
                    })
                    .disabled(blocked)
                    .on_click(cx.listener(|page, _, _, cx| page.choose_picture(cx))),
            )
            .child(
                Button::new("look-image-paste")
                    .ghost()
                    .compact()
                    .label(if pic.editing {
                        "取消"
                    } else {
                        "粘贴路径"
                    })
                    .disabled(blocked)
                    .on_click(cx.listener(|page, _, window, cx| {
                        page.picture.editing = !page.picture.editing;
                        if let Some(input) = &page.picture.input {
                            input.update(cx, |input, cx| input.set_value("", window, cx));
                        }
                        cx.notify();
                    })),
            )
            .when(pic.save_error.is_some(), |row| {
                row.child(
                    Button::new("look-image-save-retry")
                        .compact()
                        .ghost()
                        .label("重新保存")
                        .disabled(busy)
                        .on_click(cx.listener(|page, _, _, cx| page.retry_picture_save(cx))),
                )
            })
            .when(active || busy, |row| {
                row.child(
                    Button::new("look-image-clear")
                        .ghost()
                        .compact()
                        .label(if busy { "取消读取" } else { "移除" })
                        .on_click(cx.listener(|page, _, w, cx| {
                            if page.picture.loading {
                                page.picture.invalidate();
                                cx.notify();
                            } else {
                                page.clear_picture(w, cx);
                            }
                        })),
                )
            });
        let muted = cx.theme().muted_foreground;
        let opacity = pic.opacity(cfg);
        v_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .child(setting_row_card(
                "look-image-row",
                IconName::Folder,
                "背景图片",
                "只在本机使用，可选 PNG、JPEG 或 WebP。",
                buttons,
                cx,
            ))
            .when(pic.editing && !blocked, |area| {
                area.when_some(pic.input.as_ref(), |area, input| {
                    area.child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .w_full()
                            .flex_wrap()
                            .child(
                                div().flex_1().min_w(px(125.)).max_w_full().child(
                                    Input::new(input)
                                        .id("look-image-path")
                                        .aria_label("本机背景图片路径"),
                                ),
                            )
                            .child(
                                Button::new("look-image-apply")
                                    .compact()
                                    .label("应用图片")
                                    .on_click(cx.listener(|page, _, window, cx| {
                                        let Some(input) = &page.picture.input else {
                                            return;
                                        };
                                        let path = PathBuf::from(
                                            input.read(cx).value().trim().trim_matches('"'),
                                        );
                                        input.update(cx, |input, cx| {
                                            input.set_value("", window, cx)
                                        });
                                        page.read_picture(path, true, cx);
                                    })),
                            ),
                    )
                })
            })
            .when(paused, |area| {
                area.child(
                    div()
                        .id("look-image-paused")
                        .test_support()
                        .text_xs()
                        .text_color(muted)
                        .child(if active {
                            "降低透明已开启，背景图片暂时隐藏。"
                        } else {
                            "关闭「降低透明」后可添加图片。"
                        }),
                )
            })
            .when_some(pic.error_message(), |area, msg| {
                area.child(
                    div()
                        .id("look-image-error")
                        .test_support()
                        .aria_label(msg.clone())
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(msg),
                )
            })
            .when(active && !paused, |area| {
                area.when_some(pic.slider.as_ref(), |area, slider| {
                    let control =
                        h_flex()
                            .w(px(244.))
                            .max_w_full()
                            .min_w_0()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .id("look-image-opacity-track")
                                    .min_w_0()
                                    .flex_1()
                                    // A click on the stationary thumb emits no SliderEvent.
                                    .when(
                                        pic.save_error.is_some() && pic.preview.is_none() && !busy,
                                        |track| {
                                            track.on_click(cx.listener(|page, _, _, cx| {
                                                page.retry_picture_save(cx)
                                            }))
                                        },
                                    )
                                    .child(
                                        Slider::new(slider)
                                            .horizontal()
                                            .disabled(busy)
                                            .accessibility_label("背景图片强度"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .w(px(46.))
                                    .text_right()
                                    .child(format!("{opacity}%")),
                            );
                    area.child(setting_row_card(
                        "look-image-opacity",
                        IconName::Eye,
                        "图片强度",
                        "拖动预览，松开保存。保留一层底色，保证文字清晰。",
                        control,
                        cx,
                    ))
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wallpaper_preserves_contrast_even_at_full_strength() {
        use gpui_kit::Rgba;
        fn value(c: f32) -> f32 {
            if c < 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        fn lum(c: Rgba) -> f32 {
            value(c.r) * 0.2126 + value(c.g) * 0.7152 + value(c.b) * 0.0722
        }
        for dark in [true, false] {
            assert_eq!(picture_alpha(0, dark), 0.);
            let mut last = 0.;
            for step in 1..=100 {
                let a = picture_alpha(step, dark);
                assert!(a > last && a <= 1.);
                last = a;
                let fg = theme::wallpaper_ink(dark);
                let bg = theme::worst_wallpaper_background(dark, a);
                let (x, y) = (lum(bg), lum(fg.into()));
                assert!(
                    (x.max(y) + 0.05) / (x.min(y) + 0.05) >= 4.5,
                    "{dark} {step} {a}"
                );
            }
        }
    }
}
