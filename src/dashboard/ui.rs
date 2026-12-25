//! Colors, type sizes and small controls shared by every page of the main window.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

use gpui::{
    AnyElement, Bounds, Context, Div, ElementId, FocusHandle, FontWeight, IntoElement, ObjectFit,
    Pixels, ScrollHandle, SharedString, Stateful, Window, canvas, div, img, point, prelude::*, px,
    rgb, rgba,
};

use super::{
    Dashboard,
    theme::{Assets, FONT_ICON, with_alpha},
};

pub const BG: u32 = 0x121214;
pub const RAISED: u32 = 0x1B1B1F;
pub const RAISED_HOVER: u32 = 0x25252A;
pub const SELECTED: u32 = 0x2E2E35;
pub const LINE: u32 = 0xFFFFFF13;
pub const HOVER: u32 = 0xFFFFFF0A;
pub const INK: u32 = 0xF3F3F4;
pub const INK2: u32 = 0xABABB3;
pub const INK3: u32 = 0x8D8D96;
pub const NEED: u32 = 0x9DBBFF;
pub const NEED_STRONG: u32 = 0x7AA2FF;
pub const ON_NEED: u32 = 0x10131C;
pub const RUN: u32 = 0x3EE08F;
pub const WARN: u32 = 0xE9A23B;
pub const BLOCKED: u32 = 0xF0716B;

pub const BODY: f32 = 13.5;
pub const SMALL: f32 = 12.5;

pub type Cx<'a> = Context<'a, Dashboard>;

/// Keeps text on one line and ends it with "…" when it does not fit. GPUI's own `truncate` keeps
/// the first width it measured, so inside nested rows it cuts text off without the "…".
pub trait OneLine: Styled + Sized {
    fn one_line(self) -> Self {
        self.text_ellipsis().line_clamp(1)
    }
}

impl<T: Styled> OneLine for T {}

thread_local! {
    /// Focus rings only help people moving with the keyboard, so a click hides them.
    static KEYBOARD_NAVIGATION: Cell<bool> = const { Cell::new(false) };
    static FOCUS: RefCell<HashMap<ElementId, FocusHandle>> = RefCell::default();
    static PAGE: RefCell<Option<ScrollHandle>> = const { RefCell::new(None) };
    /// The control last scrolled into view, so the wheel still works afterwards.
    static REVEALED: RefCell<Option<FocusHandle>> = const { RefCell::new(None) };
}

pub fn set_keyboard_navigation(on: bool) {
    KEYBOARD_NAVIGATION.set(on);
    REVEALED.take();
}

pub fn set_page_scroll(scroll: ScrollHandle) {
    PAGE.replace(Some(scroll));
}

/// Scrolls the page so a control reached with Tab can be seen.
fn reveal(handle: &FocusHandle, bounds: Bounds<Pixels>, window: &mut Window) {
    const MARGIN: Pixels = px(14.);
    if !handle.is_focused(window) || REVEALED.with_borrow(|last| last.as_ref() == Some(handle)) {
        return;
    }
    REVEALED.replace(Some(handle.clone()));
    let Some(page) = PAGE.with_borrow(Clone::clone) else {
        return;
    };
    let view = page.bounds();
    // Title bar buttons are always visible.
    if window.content_mask().bounds.top() < view.top() {
        return;
    }
    let above = view.top() + MARGIN - bounds.top();
    let below = bounds.bottom() + MARGIN - view.bottom();
    let shift = if above > px(0.) {
        above
    } else if below > px(0.) {
        -below
    } else {
        return;
    };
    let y = (page.offset().y + shift).clamp(-page.max_offset().height, px(0.));
    page.set_offset(point(px(0.), y));
    window.on_next_frame(|window, _| window.refresh());
}

/// Makes `element` a clickable, tabbable control with a keyboard focus ring.
/// Its id must be unique on the page.
pub fn press(
    mut element: Stateful<Div>,
    cx: &mut Cx<'_>,
    action: impl Fn(&mut Dashboard, &mut Cx<'_>) + 'static,
) -> Stateful<Div> {
    let handle = element.interactivity().element_id.clone().map(|id| {
        FOCUS.with_borrow_mut(|handles| {
            handles
                .entry(id)
                .or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true))
                .clone()
        })
    });
    element
        .cursor_pointer()
        .border_1()
        .border_color(rgba(0))
        .when_some(handle, |element, handle| {
            let element = element.track_focus(&handle);
            if !KEYBOARD_NAVIGATION.get() {
                return element;
            }
            element
                .focus(|style| style.border_color(rgb(NEED_STRONG)))
                .child(
                    canvas(
                        move |bounds, window, _| reveal(&handle, bounds, window),
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            action(this, cx);
            cx.notify();
        }))
}

pub fn figure(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(25.))
        .line_height(px(32.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(INK))
        .child(text.into())
}

pub fn note(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(rgb(INK2))
        .child(text.into())
}

pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .mt(px(26.))
        .mb(px(6.))
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(INK2))
        .child(text.into())
}

/// A block of the page separated from the one above by a hairline.
pub fn section() -> Div {
    div()
        .mt(px(22.))
        .pt(px(20.))
        .border_t_1()
        .border_color(rgba(LINE))
        .flex()
        .flex_col()
}

pub fn icon(glyph: &'static str, size: f32, color: u32) -> Div {
    div()
        .flex_none()
        .font_family(FONT_ICON)
        .text_size(px(size))
        .line_height(px(size + 2.))
        .text_color(rgb(color))
        .child(glyph)
}

pub fn chevron(open: bool) -> Div {
    icon(if open { "\u{E70D}" } else { "\u{E76C}" }, 10., INK3)
}

pub fn logo(assets: &Assets, provider: &str, size: f32) -> AnyElement {
    match assets.provider_icon(provider) {
        Some(image) => img(image)
            .size(px(size))
            .flex_none()
            .rounded(px(size * 0.25))
            .object_fit(ObjectFit::Contain)
            .into_any_element(),
        None => div()
            .size(px(size))
            .flex_none()
            .rounded(px(size * 0.25))
            .bg(rgb(SELECTED))
            .into_any_element(),
    }
}

pub fn swatch(color: u32) -> Div {
    div()
        .size(px(10.))
        .flex_none()
        .rounded(px(2.))
        .bg(rgb(color))
}

/// Pick-one buttons. `pick` runs only when a different option is chosen.
pub fn segments<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: &[(T, &'static str)],
    value: T,
    cx: &mut Cx<'_>,
    pick: fn(&mut Dashboard, T, &mut Cx<'_>),
) -> Div {
    let mut buttons = div()
        .flex_none()
        .flex()
        .p(px(3.))
        .rounded(px(9.))
        .bg(rgb(RAISED));
    for (index, &(option, label)) in options.iter().enumerate() {
        let selected = option == value;
        let button = div()
            .id((id, index))
            .px(px(10.))
            .py(px(3.))
            .rounded(px(7.))
            .text_size(px(13.))
            .line_height(px(19.))
            .whitespace_nowrap()
            .child(label)
            .map(|button| {
                if selected {
                    button
                        .bg(rgb(SELECTED))
                        .text_color(rgb(INK))
                        .font_weight(FontWeight::SEMIBOLD)
                } else {
                    button
                        .text_color(rgb(INK2))
                        .hover(|style| style.text_color(rgb(INK)))
                }
            });
        buttons = buttons.child(press(button, cx, move |this, cx| {
            if !selected {
                pick(this, option, cx);
            }
        }));
    }
    buttons
}

pub fn switch(
    id: impl Into<ElementId>,
    on: bool,
    accent: u32,
    cx: &mut Cx<'_>,
    toggle: impl Fn(&mut Dashboard, &mut Cx<'_>) + 'static,
) -> Stateful<Div> {
    press(
        div()
            .id(id)
            .flex_none()
            .w(px(40.))
            .h(px(24.))
            .rounded_full()
            .p(px(2.))
            .flex()
            .items_center()
            .when(on, |track| track.justify_end())
            .bg(rgb(if on { accent } else { 0x3B3B43 }))
            .child(div().size(px(16.)).mx(px(1.)).rounded_full().bg(rgb(if on {
                BG
            } else {
                0xD5D5DA
            }))),
        cx,
        toggle,
    )
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    cx: &mut Cx<'_>,
    action: impl Fn(&mut Dashboard, &mut Cx<'_>) + 'static,
) -> Stateful<Div> {
    press(
        div()
            .id(id)
            .flex_none()
            .px(px(12.))
            .py(px(5.))
            .rounded(px(8.))
            .bg(rgb(RAISED))
            .hover(|style| style.bg(rgb(RAISED_HOVER)))
            .text_size(px(13.))
            .line_height(px(19.))
            .whitespace_nowrap()
            .text_color(rgb(INK))
            .child(label.into()),
        cx,
        action,
    )
}

/// The one loud button: something an agent is waiting for.
pub fn go_button(
    id: impl Into<ElementId>,
    label: &'static str,
    cx: &mut Cx<'_>,
    action: impl Fn(&mut Dashboard, &mut Cx<'_>) + 'static,
) -> Stateful<Div> {
    press(
        div()
            .id(id)
            .flex_none()
            .px(px(12.))
            .py(px(4.))
            .rounded_full()
            .bg(rgb(NEED))
            .hover(|style| style.bg(rgb(0xB6CCFF)))
            .text_size(px(SMALL))
            .line_height(px(19.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(ON_NEED))
            .child(label),
        cx,
        action,
    )
}

pub fn text_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    cx: &mut Cx<'_>,
    action: impl Fn(&mut Dashboard, &mut Cx<'_>) + 'static,
) -> Stateful<Div> {
    press(
        div()
            .id(id)
            .flex_none()
            .px(px(5.))
            .rounded(px(5.))
            .text_size(px(13.))
            .line_height(px(19.))
            .text_color(rgb(NEED))
            .hover(|style| style.bg(rgba(HOVER)))
            .child(label.into()),
        cx,
        action,
    )
}

/// A setting: what it does on the left, its control on the right.
pub fn setting(
    title: impl Into<SharedString>,
    detail: Option<SharedString>,
    first: bool,
    control: impl IntoElement,
) -> Div {
    div()
        .min_h(px(50.))
        .py(px(9.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .when(!first, |row| row.border_t_1().border_color(rgba(LINE)))
        .child(
            div()
                .min_w_0()
                .text_size(px(BODY))
                .line_height(px(19.))
                .text_color(rgb(INK))
                .child(title.into())
                .children(detail.map(|detail| {
                    div()
                        .text_size(px(SMALL))
                        .line_height(px(18.))
                        .text_color(rgb(INK2))
                        .child(detail)
                })),
        )
        .child(control)
}

pub fn banner(message: impl Into<SharedString>, color: u32) -> Div {
    div()
        .mb(px(14.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(9.))
        .bg(rgba(with_alpha(color, 0x1C)))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(rgb(INK))
        .child(div().flex_1().min_w_0().child(message.into()))
}

/// Blends `color` toward `base`; `amount` 0 keeps the base and 1 is the pure color.
pub fn blend(base: u32, color: u32, amount: f32) -> u32 {
    let amount = amount.clamp(0.0, 1.0);
    let channel = |shift: u32| {
        let from = ((base >> shift) & 255) as f32;
        let to = ((color >> shift) & 255) as f32;
        ((from + (to - from) * amount).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_moves_every_channel_between_base_and_color() {
        assert_eq!(blend(0x102030, 0xFFFFFF, 0.0), 0x102030);
        assert_eq!(blend(0x102030, 0xF0E0D0, 1.0), 0xF0E0D0);
        assert_eq!(blend(0x000000, 0xFF8040, 0.5), 0x804020);
    }
}
