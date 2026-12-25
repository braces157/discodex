//! A single-line text box. GPUI only ships the input plumbing, not a widget.
use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    MouseDownEvent, Pixels, Point, ShapedLine, SharedString, Subscription, TextRun, UTF16Selection,
    UnderlineStyle, Window, canvas, div, fill, point, prelude::*, px, rgb, rgba, size,
};

use super::ui::{INK, INK3, NEED_STRONG};

const LINE_HEIGHT: f32 = 20.;

pub enum FieldEvent {
    Changed,
    /// Enter was pressed or focus moved away.
    Done,
}

pub struct TextField {
    focus: FocusHandle,
    text: String,
    placeholder: SharedString,
    accepts: fn(char) -> bool,
    max_chars: usize,
    /// Byte range; empty when it is just the caret.
    selection: Range<usize>,
    marked: Option<Range<usize>>,
    line: Option<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
    _blur: Subscription,
}

impl EventEmitter<FieldEvent> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextField {
    pub fn new(
        placeholder: &'static str,
        max_chars: usize,
        accepts: fn(char) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle().tab_index(0).tab_stop(true);
        let blur = cx.on_blur(&focus, window, |this, _, cx| {
            let end = this.text.len();
            this.selection = end..end;
            this.marked = None;
            cx.emit(FieldEvent::Done);
            cx.notify();
        });
        Self {
            focus,
            text: String::new(),
            placeholder: placeholder.into(),
            accepts,
            max_chars,
            selection: 0..0,
            marked: None,
            line: None,
            bounds: None,
            _blur: blur,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.text = text.into();
        self.selection = self.text.len()..self.text.len();
        self.marked = None;
        cx.notify();
    }

    fn previous(&self, at: usize) -> usize {
        self.text[..at]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next(&self, at: usize) -> usize {
        self.text[at..]
            .chars()
            .next()
            .map_or(at, |character| at + character.len_utf8())
    }

    fn replace(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) -> usize {
        let kept = self.text.chars().count() - self.text[range.clone()].chars().count();
        let added: String = text
            .chars()
            .filter(|character| !character.is_control() && (self.accepts)(*character))
            .take(self.max_chars.saturating_sub(kept))
            .collect();
        self.text.replace_range(range.clone(), &added);
        let end = range.start + added.len();
        self.selection = end..end;
        cx.emit(FieldEvent::Changed);
        cx.notify();
        end
    }

    fn move_caret(&mut self, to: usize, extend: bool, cx: &mut Context<Self>) {
        self.selection = if extend {
            self.selection.start.min(to)..self.selection.end.max(to)
        } else {
            to..to
        };
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        let shift = keys.modifiers.shift;
        let (start, end) = (self.selection.start, self.selection.end);
        match (keys.key.as_str(), keys.modifiers.control) {
            ("backspace", _) => {
                let from = if start == end {
                    self.previous(start)
                } else {
                    start
                };
                self.replace(from..end, "", cx);
            }
            ("delete", _) => {
                let to = if start == end { self.next(end) } else { end };
                self.replace(start..to, "", cx);
            }
            ("left", _) => {
                let to = if start == end || shift {
                    self.previous(start)
                } else {
                    start
                };
                self.move_caret(to, shift, cx);
            }
            ("right", _) => {
                let to = if start == end || shift {
                    self.next(end)
                } else {
                    end
                };
                self.move_caret(to, shift, cx);
            }
            ("home", _) => self.move_caret(0, shift, cx),
            ("end", _) => self.move_caret(self.text.len(), shift, cx),
            ("a", true) => {
                self.selection = 0..self.text.len();
                cx.notify();
            }
            ("c" | "x", true) => {
                if start != end {
                    let copied = self.text[start..end].to_owned();
                    cx.write_to_clipboard(ClipboardItem::new_string(copied));
                    if keys.key == "x" {
                        self.replace(start..end, "", cx);
                    }
                }
            }
            ("v", true) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.replace(start..end, &text, cx);
                }
            }
            ("enter", _) => window.blur(),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_focused = self.focus.is_focused(window);
        window.focus(&self.focus);
        let at = self.index_at(event.position);
        if event.click_count > 1 || !was_focused && !self.text.is_empty() {
            self.selection = 0..self.text.len();
            cx.notify();
        } else {
            self.move_caret(at, event.modifiers.shift, cx);
        }
        cx.stop_propagation();
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        match (&self.line, self.bounds) {
            (Some(line), Some(bounds)) if !self.text.is_empty() => line
                .closest_index_for_x(position.x - bounds.left())
                .min(self.text.len()),
            _ => 0,
        }
    }

    fn utf8_offset(&self, offset: usize) -> usize {
        let mut units = 0;
        for (index, character) in self.text.char_indices() {
            if units >= offset {
                return index;
            }
            units += character.len_utf16();
        }
        self.text.len()
    }

    fn to_utf16(&self, offset: usize) -> usize {
        self.text[..offset].chars().map(char::len_utf16).sum()
    }

    fn utf8_range(&self, range: &Range<usize>) -> Range<usize> {
        self.utf8_offset(range.start)..self.utf8_offset(range.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.to_utf16(range.start)..self.to_utf16(range.end)
    }

    fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|range| self.utf8_range(&range))
            .or(self.marked.clone())
            .unwrap_or(self.selection.clone())
    }

    fn shape(&self, window: &Window) -> ShapedLine {
        let style = window.text_style();
        let (text, color) = if self.text.is_empty() {
            (self.placeholder.clone(), rgb(INK3))
        } else {
            (self.text.clone().into(), rgb(INK))
        };
        let marked = self.marked.clone().unwrap_or(0..0);
        let runs: Vec<TextRun> = [
            (0..marked.start, false),
            (marked.clone(), true),
            (marked.end..text.len(), false),
        ]
        .into_iter()
        .filter(|(range, _)| !range.is_empty())
        .map(|(range, composing)| TextRun {
            len: range.len(),
            font: style.font(),
            color: color.into(),
            background_color: None,
            underline: composing.then(|| UnderlineStyle {
                color: Some(color.into()),
                thickness: px(1.),
                wavy: false,
            }),
            strikethrough: None,
        })
        .collect();
        let font_size = style.font_size.to_pixels(window.rem_size());
        window
            .text_system()
            .shape_line(text, font_size, &runs, None)
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.utf8_range(&range);
        actual.replace(self.range_to_utf16(&range));
        Some(self.text[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selection),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target(range);
        self.replace(range, text, cx);
        self.marked = None;
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target(range);
        let end = self.replace(range.clone(), text, cx);
        self.marked = (end > range.start).then_some(range.start..end);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.line.as_ref()?;
        let range = self.utf8_range(&range);
        Some(Bounds::from_corners(
            point(bounds.left() + line.x_for_index(range.start), bounds.top()),
            point(bounds.left() + line.x_for_index(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.to_utf16(self.index_at(position)))
    }
}

fn text_line(field: Entity<TextField>) -> impl IntoElement {
    let painted = field.clone();
    canvas(
        move |_, window, cx| field.read(cx).shape(window),
        move |bounds, line, window, cx| {
            let (focus, selection, empty) = {
                let field = painted.read(cx);
                (
                    field.focus.clone(),
                    field.selection.clone(),
                    field.text.is_empty(),
                )
            };
            window.handle_input(
                &focus,
                ElementInputHandler::new(bounds, painted.clone()),
                cx,
            );
            let focused = focus.is_focused(window);
            let x = |index: usize| {
                bounds.left()
                    + if empty {
                        px(0.)
                    } else {
                        line.x_for_index(index)
                    }
            };
            if focused && !selection.is_empty() {
                let area = Bounds::from_corners(
                    point(x(selection.start), bounds.top()),
                    point(x(selection.end), bounds.bottom()),
                );
                window.paint_quad(fill(area, rgba(0x7AA2FF55)));
            }
            let _ = line.paint(bounds.origin, px(LINE_HEIGHT), window, cx);
            if focused && selection.is_empty() {
                let caret = Bounds::new(
                    point(x(selection.start), bounds.top() + px(2.)),
                    size(px(1.5), px(LINE_HEIGHT - 4.)),
                );
                window.paint_quad(fill(caret, rgb(NEED_STRONG)));
            }
            painted.update(cx, |field, _| {
                field.line = Some(line);
                field.bounds = Some(bounds);
            });
        },
    )
    .w_full()
    .h(px(LINE_HEIGHT))
}

impl Render for TextField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .child(text_line(cx.entity()))
    }
}
