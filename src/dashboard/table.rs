use super::{
    Action, Dashboard,
    format::{compact, duration, format_cost, format_relative_time},
    theme::{
        ACCENT_LIME, Assets, BG_ELEVATED, BG_HOVER, BG_RECESSED, BG_SURFACE, BORDER_STRONG,
        BORDER_SUBTLE, FONT_MONO, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, provider_display,
    },
};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ObjectFit, div, img, prelude::*, px, rgb, rgba,
};

pub enum ProviderBadge {
    Project,
    Model(u32),
    Session,
    Running,
}

impl ProviderBadge {
    pub fn render(self, assets: &Assets, slug: &str) -> AnyElement {
        let (size, radius, font_size) = match self {
            Self::Project => (14., 3., 9.),
            Self::Model(_) => (16., 4., 9.5),
            Self::Session => (20., 5., 10.),
            Self::Running => (22., 5., 10.),
        };
        if let Some(icon) = assets.provider_icon(slug) {
            return img(icon)
                .size(px(size))
                .rounded(px(radius))
                .object_fit(ObjectFit::Contain)
                .when(matches!(self, Self::Model(_)), |icon| icon.flex_shrink_0())
                .into_any_element();
        }
        let letter = provider_display(slug)
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();
        let badge = div()
            .size(px(size))
            .rounded(px(radius))
            .bg(rgb(BG_ELEVATED))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(font_size));
        let badge = match self {
            Self::Model(accent) => badge
                .flex_shrink_0()
                .font_family(FONT_MONO)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(accent)),
            Self::Session => badge
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT_SECONDARY)),
            _ => badge.text_color(rgb(TEXT_SECONDARY)),
        };
        badge.child(letter).into_any_element()
    }
}

pub fn row_cost(cost: Option<f64>, partial: bool) -> (String, u32) {
    let color = if cost.is_some() {
        TEXT_PRIMARY
    } else {
        TEXT_MUTED
    };
    (format_cost((cost, partial)), color)
}

pub fn usage_notes(cache_pct: Option<f64>, task_ms: Option<u64>) -> String {
    let mut notes = cache_pct
        .filter(|v| *v > 0.5)
        .map(|v| format!(" · {v:.0}% cache"))
        .unwrap_or_default();
    if let Some(ms) = task_ms.filter(|ms| *ms > 0) {
        notes.push_str(" · ");
        notes.push_str(&duration(ms));
    }
    notes
}

pub fn recency_label(last_seen_ms: i64, now_ms: i64) -> String {
    if last_seen_ms > 0 {
        format_relative_time(last_seen_ms, now_ms)
    } else {
        "Undated".into()
    }
}

pub fn opt_tokens(value: Option<u64>) -> String {
    value.map(compact).unwrap_or_else(|| "—".into())
}

pub fn detail_cell(label: &'static str, value: String, color: u32) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(10.))
                .text_color(rgb(TEXT_MUTED))
                .truncate()
                .child(label),
        )
        .child(
            div()
                .font_family(FONT_MONO)
                .text_size(px(11.))
                .text_color(rgb(color))
                .truncate()
                .child(value),
        )
}

pub fn sort_pill(
    id: &'static str,
    label: &'static str,
    selected: bool,
    action: Action,
    cx: &Context<Dashboard>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px(px(6.5))
        .py(px(2.5))
        .rounded(px(5.))
        .cursor_pointer()
        .text_size(px(10.5))
        .border_1()
        .border_color(rgba(if selected { BORDER_STRONG } else { 0x00000000 }))
        .bg(if selected {
            rgba((BG_ELEVATED << 8) | 0xFF)
        } else {
            rgba(0x00000000)
        })
        .text_color(rgb(if selected {
            ACCENT_LIME
        } else {
            TEXT_SECONDARY
        }))
        .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
        .hover(move |style| {
            let style = if selected {
                style
            } else {
                style.bg(rgba(BG_HOVER))
            };
            style.text_color(rgb(if selected { ACCENT_LIME } else { TEXT_PRIMARY }))
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.act(action.clone(), cx);
        }))
        .child(label)
}

pub fn table_card() -> gpui::Div {
    div()
        .bg(rgb(BG_SURFACE))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .rounded(px(10.))
        .overflow_hidden()
}

pub fn table_header(title: &'static str, count: String, sort_controls: gpui::Div) -> gpui::Div {
    div()
        .bg(rgb(BG_RECESSED))
        .px(px(12.))
        .py(px(8.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_PRIMARY))
                        .child(title),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(10.5))
                        .text_color(rgb(TEXT_MUTED))
                        .child(count),
                ),
        )
        .child(sort_controls)
}
