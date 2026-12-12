use gpui::{Context, FontWeight, IntoElement, ObjectFit, div, img, prelude::*, px, rgb, rgba};

use super::{
    Dashboard,
    theme::{
        ACCENT_ERR, BG_HOVER, BG_SURFACE, BORDER_STRONG, TEXT_PRIMARY, TEXT_SECONDARY, with_alpha,
    },
};
use crate::appearance::{THEMES, Theme};

const COLUMNS: usize = 5;

pub(super) struct Picker {
    cursor: usize,
    error: Option<String>,
}

impl Dashboard {
    pub(super) fn display_theme(&self) -> &'static Theme {
        self.theme_picker.as_ref().map_or_else(
            || self.presence.config.theme(),
            |picker| &THEMES[picker.cursor],
        )
    }

    pub(super) fn theme_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let accent = self.display_theme().accent;
        div()
            .id("theme-picker")
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .px(px(8.))
            .rounded(px(7.))
            .cursor_pointer()
            .hover(|style| style.bg(rgba(BG_HOVER)))
            .child(div().size(px(11.)).rounded_full().bg(rgb(accent)))
            .child(div().text_size(px(11.)).child("Theme"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_theme_picker(cx)))
    }

    fn toggle_theme_picker(&mut self, cx: &mut Context<Self>) {
        if self.theme_picker.is_none() {
            let active = self.presence.config.theme();
            let cursor = THEMES
                .iter()
                .position(|t| t.name == active.name)
                .unwrap_or(0);
            self.theme_picker = Some(Picker {
                cursor,
                error: None,
            });
        } else {
            self.theme_picker = None;
        }
        cx.notify();
    }

    fn select_theme(&mut self, theme: &Theme, cx: &mut Context<Self>) {
        let result = self
            .presence
            .config_path
            .as_deref()
            .ok_or_else(|| "Cannot locate config.toml.".to_string())
            .and_then(|path| self.presence.config.set_theme_file(path, theme));
        match result {
            Ok(config) => {
                self.presence.config = config;
                self.theme_picker = None;
            }
            Err(error) => {
                if let Some(picker) = self.theme_picker.as_mut() {
                    picker.error = Some(error);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn handle_theme_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if key == "t" {
            self.toggle_theme_picker(cx);
            return true;
        }
        let Some(picker) = self.theme_picker.as_mut() else {
            return false;
        };
        let index = picker.cursor;
        match key {
            "escape" => self.theme_picker = None,
            "enter" | "space" => self.select_theme(&THEMES[index], cx),
            "right" | "tab" => picker.cursor = (index + 1) % THEMES.len(),
            "left" => picker.cursor = (index + THEMES.len() - 1) % THEMES.len(),
            "down" => picker.cursor = (index + COLUMNS) % THEMES.len(),
            "up" => picker.cursor = (index + THEMES.len() - COLUMNS) % THEMES.len(),
            _ => return true,
        }
        cx.notify();
        true
    }

    pub(super) fn render_theme_picker(
        &self,
        picker: &Picker,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let active = self.presence.config.theme();
        let pets_off = self.presence.config.hud.pet_choice() == "off";
        let mut panel = div()
            .absolute()
            .top(px(49.))
            .right(px(12.))
            .w(px(451.))
            .p(px(14.))
            .rounded(px(15.))
            .bg(rgb(BG_SURFACE))
            .border_1()
            .border_color(rgba(BORDER_STRONG))
            .shadow_lg()
            .occlude()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Theme"),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(TEXT_SECONDARY))
                            .child(if pets_off {
                                "HUD pets are off"
                            } else {
                                "Hover to preview"
                            }),
                    ),
            );
        for (row, themes) in THEMES.chunks(COLUMNS).enumerate() {
            let mut line = div().flex().gap(px(7.));
            for (col, theme) in themes.iter().enumerate() {
                let index = row * COLUMNS + col;
                let pet = theme.companion();
                let accent = theme.accent;
                let selected = theme.name == active.name;
                let focused = picker.cursor == index;
                let tile = div()
                    .id(("theme", index))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .py(px(7.))
                    .rounded(px(9.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(rgba(with_alpha(accent, if focused { 215 } else { 0 })))
                    .bg(rgb(theme.tint(BG_SURFACE, if focused { 12 } else { 0 })))
                    .on_hover(cx.listener(move |this, over, _, cx| {
                        if *over
                            && let Some(picker) = this.theme_picker.as_mut()
                            && picker.cursor != index
                        {
                            picker.cursor = index;
                            cx.notify();
                        }
                    }))
                    .when(selected, |tile| {
                        tile.child(
                            div()
                                .absolute()
                                .right(px(6.))
                                .top(px(3.))
                                .text_color(rgb(accent))
                                .text_size(px(11.))
                                .child("✓"),
                        )
                    })
                    .children(pet.preview().map(|image| {
                        img(image)
                            .w(px(36.))
                            .h(px(40.))
                            .object_fit(ObjectFit::Contain)
                    }))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(rgb(if focused || selected {
                                accent
                            } else {
                                TEXT_PRIMARY
                            }))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(theme.name),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .line_height(px(15.))
                            .text_color(rgb(TEXT_SECONDARY))
                            .child(pet.name()),
                    )
                    .child(
                        div()
                            .mt(px(6.))
                            .w(px(45.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(rgb(accent)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select_theme(theme, cx)));
                line = line.child(tile);
            }
            panel = panel.child(line);
        }
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(
                div()
                    .id("theme-dismiss")
                    .size_full()
                    .bg(rgba(0x00000022))
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_theme_picker(cx))),
            )
            .child(panel.when_some(picker.error.clone(), |panel, message| {
                panel.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(ACCENT_ERR))
                        .child(message),
                )
            }))
    }
}
