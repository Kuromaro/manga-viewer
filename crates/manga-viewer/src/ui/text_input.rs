use std::ops::Range;

use gpui::*;

use crate::ui::theme::ThemeTokens;

const MAX_UNDO_HISTORY: usize = 64;

/// [`TextInput`] から親ビューへ通知されるイベント
#[derive(Clone, Debug)]
pub enum TextInputEvent {
    Changed,
    CursorMoved,
    FocusChanged(bool),
    ClickedWhileFocused,
    RightClicked(Point<Pixels>),
    KeyNavigate(isize),
    TabPressed,
    FormatShortcut,
    Submitted,
    Escaped,
}

/// 日本語 IME・選択範囲・水平スクロール追従・Undo/Redo・クリップボード操作に対応したテキスト入力。
type SubmitCallback = Box<dyn Fn(&str, &mut Window, &mut Context<TextInput>)>;
type EscapeCallback = Box<dyn Fn(&mut Window, &mut Context<TextInput>)>;

pub struct TextInput {
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    selected_range: Range<usize>,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    scroll_offset_x: f32,
    is_selecting: bool,
    selection_anchor: usize,
    was_focused: bool,
    undo_stack: Vec<(String, Range<usize>)>,
    redo_stack: Vec<(String, Range<usize>)>,

    theme: ThemeTokens,
    borderless: bool,
    transparent_bg: bool,
    height_px: f32,
    padding_x_px: f32,
    font_size_px: f32,

    on_submit: Option<SubmitCallback>,
    on_escape: Option<EscapeCallback>,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl TextInput {
    pub fn new(cx: &mut Context<Self>, placeholder: impl Into<SharedString>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll_offset_x: 0.0,
            is_selecting: false,
            selection_anchor: 0,
            was_focused: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            theme: ThemeTokens::dark(),
            borderless: false,
            transparent_bg: false,
            height_px: 34.0,
            padding_x_px: 10.0,
            font_size_px: 14.0,
            on_submit: None,
            on_escape: None,
        }
    }

    pub fn borderless(mut self, borderless: bool) -> Self {
        self.borderless = borderless;
        self
    }

    pub fn transparent_bg(mut self, transparent: bool) -> Self {
        self.transparent_bg = transparent;
        self
    }

    pub fn with_height(mut self, height_px: f32) -> Self {
        self.height_px = height_px;
        self
    }

    pub fn with_padding_x(mut self, padding_x_px: f32) -> Self {
        self.padding_x_px = padding_x_px;
        self
    }

    pub fn with_font_size(mut self, font_size_px: f32) -> Self {
        self.font_size_px = font_size_px;
        self
    }

    pub fn on_submit(
        mut self,
        cb: impl Fn(&str, &mut Window, &mut Context<Self>) + 'static,
    ) -> Self {
        self.on_submit = Some(Box::new(cb));
        self
    }

    pub fn on_escape(mut self, cb: impl Fn(&mut Window, &mut Context<Self>) + 'static) -> Self {
        self.on_escape = Some(Box::new(cb));
        self
    }

    pub fn set_theme(&mut self, theme: ThemeTokens) {
        self.theme = theme;
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn cursor_offset(&self) -> usize {
        self.selected_range.start
    }

    pub fn has_selection(&self) -> bool {
        !self.selected_range.is_empty()
    }

    fn push_undo(&mut self) {
        if let Some((last_text, last_sel)) = self.undo_stack.last() {
            if last_text == &self.content && last_sel == &self.selected_range {
                return;
            }
        }
        self.undo_stack
            .push((self.content.clone(), self.selected_range.clone()));
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((prev_text, prev_sel)) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack
            .push((self.content.clone(), self.selected_range.clone()));
        self.content = prev_text;
        let max_len = self.content.len();
        self.selected_range = self.sanitize_range(prev_sel.start.min(max_len)..prev_sel.end.min(max_len));
        self.selection_anchor = self.selected_range.start;
        self.is_selecting = false;
        self.marked_range = None;
        self.last_layout = None;
        cx.emit(TextInputEvent::Changed);
        cx.notify();
        true
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((next_text, next_sel)) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack
            .push((self.content.clone(), self.selected_range.clone()));
        self.content = next_text;
        let max_len = self.content.len();
        self.selected_range = self.sanitize_range(next_sel.start.min(max_len)..next_sel.end.min(max_len));
        self.selection_anchor = self.selected_range.start;
        self.is_selecting = false;
        self.marked_range = None;
        self.last_layout = None;
        cx.emit(TextInputEvent::Changed);
        cx.notify();
        true
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.content != text {
            self.push_undo();
        }
        self.content = text.to_string();
        let len = self.content.len();
        self.selected_range = len..len;
        self.selection_anchor = len;
        self.is_selecting = false;
        self.marked_range = None;
        self.last_layout = None;
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    /// 初期化用（Undo履歴を積まずにテキストを設定）
    pub fn reset_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.content = text.to_string();
        let len = self.content.len();
        self.selected_range = len..len;
        self.selection_anchor = len;
        self.is_selecting = false;
        self.marked_range = None;
        self.last_layout = None;
        self.scroll_offset_x = 0.0;
        cx.notify();
    }

    pub fn replace_byte_range(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        next_cursor: usize,
        cx: &mut Context<Self>,
    ) {
        self.push_undo();
        let clean_range = self.sanitize_range(range);
        self.content.replace_range(clean_range, replacement);
        let cur = self.clamp_to_char_boundary(next_cursor);
        self.selected_range = cur..cur;
        self.selection_anchor = cur;
        self.is_selecting = false;
        self.marked_range = None;
        self.last_layout = None;
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_anchor = 0;
        self.is_selecting = false;
        self.marked_range = None;
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if !self.content.is_empty() {
            self.push_undo();
        }
        self.content.clear();
        self.selected_range = 0..0;
        self.selection_anchor = 0;
        self.is_selecting = false;
        self.marked_range = None;
        self.last_layout = None;
        self.scroll_offset_x = 0.0;
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    pub fn copy_selection(&self, cx: &mut App) {
        let sel = self.selected_text();
        if !sel.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(sel.to_string()));
        }
    }

    pub fn cut_selection(&mut self, cx: &mut Context<Self>) {
        let sel = self.selected_text().to_string();
        if sel.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(sel));
        self.push_undo();
        let range = self.sanitize_range(self.selected_range.clone());
        self.content.replace_range(range.clone(), "");
        self.selected_range = range.start..range.start;
        self.selection_anchor = range.start;
        self.is_selecting = false;
        self.marked_range = None;
        self.last_layout = None;
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    pub fn paste_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard() {
            if let Some(text) = item.text() {
                let cleaned = text.replace(['\r', '\n'], "");
                self.replace_text_in_range(None, &cleaned, window, cx);
            }
        }
    }

    fn clamp_to_char_boundary(&self, offset: usize) -> usize {
        let mut idx = offset.min(self.content.len());
        while idx > 0 && !self.content.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn sanitize_range(&self, range: Range<usize>) -> Range<usize> {
        let a = self.clamp_to_char_boundary(range.start);
        let b = self.clamp_to_char_boundary(range.end);
        if a <= b {
            a..b
        } else {
            b..a
        }
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let idx = self.clamp_to_char_boundary(offset);
        self.content[..idx].encode_utf16().count()
    }

    fn offset_from_utf16(&self, utf16_offset: usize) -> usize {
        let mut utf16_count = 0;
        for (byte_idx, ch) in self.content.char_indices() {
            if utf16_count >= utf16_offset {
                return byte_idx;
            }
            utf16_count += ch.len_utf16();
        }
        self.content.len()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn prev_char_boundary(&self, offset: usize) -> usize {
        if offset == 0 {
            return 0;
        }
        self.content[..offset.min(self.content.len())]
            .char_indices()
            .next_back()
            .map(|(idx, _)| idx)
            .unwrap_or(0)
    }

    fn next_char_boundary(&self, offset: usize) -> usize {
        if offset >= self.content.len() {
            return self.content.len();
        }
        let mut iter = self.content[offset..].char_indices();
        iter.next();
        iter.next()
            .map(|(rel, _)| offset + rel)
            .unwrap_or(self.content.len())
    }

    fn selected_text(&self) -> &str {
        let start = self.selected_range.start.min(self.content.len());
        let end = self.selected_range.end.min(self.content.len());
        if start <= end {
            &self.content[start..end]
        } else {
            ""
        }
    }

    fn move_cursor(&mut self, next_pos: usize, extend_selection: bool, cx: &mut Context<Self>) {
        let clamped = next_pos.min(self.content.len());
        if extend_selection {
            if self.selected_range.is_empty() {
                self.selection_anchor = self.selected_range.start;
            }
            let (a, b) = if clamped < self.selection_anchor {
                (clamped, self.selection_anchor)
            } else {
                (self.selection_anchor, clamped)
            };
            self.selected_range = a..b;
        } else {
            self.selected_range = clamped..clamped;
            self.selection_anchor = clamped;
        }
        cx.emit(TextInputEvent::CursorMoved);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = false;
        if self.marked_range.is_some() {
            return;
        }

        let mods = &event.keystroke.modifiers;
        let ctrl = mods.control || mods.platform;
        let shift = mods.shift;
        let key = event.keystroke.key.as_str();

        if ctrl {
            match key {
                "a" => {
                    self.select_all(cx);
                    cx.stop_propagation();
                    return;
                }
                "c" => {
                    self.copy_selection(cx);
                    cx.stop_propagation();
                    return;
                }
                "x" => {
                    self.cut_selection(cx);
                    cx.stop_propagation();
                    return;
                }
                "v" => {
                    self.paste_clipboard(window, cx);
                    cx.stop_propagation();
                    return;
                }
                "z" => {
                    if shift {
                        self.redo(cx);
                    } else {
                        self.undo(cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "y" => {
                    self.redo(cx);
                    cx.stop_propagation();
                    return;
                }
                "f" if shift => {
                    cx.emit(TextInputEvent::FormatShortcut);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        match key {
            "enter" => {
                if let Some(cb) = self.on_submit.take() {
                    let txt = self.content.clone();
                    cb(&txt, window, cx);
                    self.on_submit = Some(cb);
                }
                cx.emit(TextInputEvent::Submitted);
                cx.stop_propagation();
            }
            "escape" => {
                if let Some(cb) = self.on_escape.take() {
                    cb(window, cx);
                    self.on_escape = Some(cb);
                } else {
                    cx.emit(TextInputEvent::Escaped);
                }
                cx.stop_propagation();
            }
            "up" => {
                cx.emit(TextInputEvent::KeyNavigate(-1));
                cx.stop_propagation();
            }
            "down" => {
                cx.emit(TextInputEvent::KeyNavigate(1));
                cx.stop_propagation();
            }
            "tab" => {
                cx.emit(TextInputEvent::TabPressed);
                cx.stop_propagation();
            }
            "backspace" => {
                if !self.selected_range.is_empty() {
                    self.push_undo();
                    let range = self.sanitize_range(self.selected_range.clone());
                    self.content.replace_range(range.clone(), "");
                    self.selected_range = range.start..range.start;
                    self.selection_anchor = range.start;
                    self.last_layout = None;
                    cx.emit(TextInputEvent::Changed);
                    cx.notify();
                } else if self.selected_range.start > 0 {
                    self.push_undo();
                    let cur = self.clamp_to_char_boundary(self.selected_range.start);
                    let prev = self.prev_char_boundary(cur);
                    self.content.replace_range(prev..cur, "");
                    self.selected_range = prev..prev;
                    self.selection_anchor = prev;
                    self.last_layout = None;
                    cx.emit(TextInputEvent::Changed);
                    cx.notify();
                }
                cx.stop_propagation();
            }
            "delete" => {
                if !self.selected_range.is_empty() {
                    self.push_undo();
                    let range = self.sanitize_range(self.selected_range.clone());
                    self.content.replace_range(range.clone(), "");
                    self.selected_range = range.start..range.start;
                    self.selection_anchor = range.start;
                    self.last_layout = None;
                    cx.emit(TextInputEvent::Changed);
                    cx.notify();
                } else if self.selected_range.end < self.content.len() {
                    self.push_undo();
                    let cur = self.clamp_to_char_boundary(self.selected_range.end);
                    let next = self.next_char_boundary(cur);
                    self.content.replace_range(cur..next, "");
                    self.selected_range = cur..cur;
                    self.selection_anchor = cur;
                    self.last_layout = None;
                    cx.emit(TextInputEvent::Changed);
                    cx.notify();
                }
                cx.stop_propagation();
            }
            "left" => {
                let target = if shift {
                    let cur = if self.selected_range.start == self.selection_anchor {
                        self.selected_range.end
                    } else {
                        self.selected_range.start
                    };
                    self.prev_char_boundary(cur)
                } else if self.selected_range.is_empty() {
                    self.prev_char_boundary(self.selected_range.start)
                } else {
                    self.selected_range.start
                };
                self.move_cursor(target, shift, cx);
                cx.stop_propagation();
            }
            "right" => {
                let target = if shift {
                    let cur = if self.selected_range.end == self.selection_anchor {
                        self.selected_range.start
                    } else {
                        self.selected_range.end
                    };
                    self.next_char_boundary(cur)
                } else if self.selected_range.is_empty() {
                    self.next_char_boundary(self.selected_range.end)
                } else {
                    self.selected_range.end
                };
                self.move_cursor(target, shift, cx);
                cx.stop_propagation();
            }
            "home" => {
                self.move_cursor(0, shift, cx);
                cx.stop_propagation();
            }
            "end" => {
                let len = self.content.len();
                self.move_cursor(len, shift, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn index_for_mouse_x(&self, x: Pixels) -> usize {
        if let (Some(layout), Some(bounds)) = (&self.last_layout, &self.last_bounds) {
            layout.closest_index_for_x((x - bounds.origin.x) + px(self.scroll_offset_x))
        } else {
            0
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let already_focused = self.focus_handle.is_focused(window);
        window.focus(&self.focus_handle, cx);
        if already_focused {
            cx.emit(TextInputEvent::ClickedWhileFocused);
        }
        if event.click_count >= 2 && !self.content.is_empty() {
            self.select_all(cx);
            return;
        }
        let idx = self.index_for_mouse_x(event.position.x);
        self.is_selecting = true;
        self.selection_anchor = idx;
        self.selected_range = idx..idx;
        cx.emit(TextInputEvent::CursorMoved);
        cx.notify();
    }

    fn on_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = false;
        cx.stop_propagation();
        window.focus(&self.focus_handle, cx);
        cx.emit(TextInputEvent::RightClicked(event.position));
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_selecting {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.is_selecting = false;
            return;
        }
        let idx = self.index_for_mouse_x(event.position.x);
        let (a, b) = if idx < self.selection_anchor {
            (idx, self.selection_anchor)
        } else {
            (self.selection_anchor, idx)
        };
        if self.selected_range != (a..b) {
            self.selected_range = a..b;
            cx.notify();
        }
    }

    fn on_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.is_selecting = false;
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.sanitize_range(self.range_from_utf16(&range_utf16));
        *adjusted_range = Some(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marked_range.is_none() {
            self.push_undo();
        }
        let raw_range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let range = self.sanitize_range(raw_range);

        self.content.replace_range(range.clone(), new_text);
        let cursor = range.start + new_text.len();
        self.selected_range = cursor..cursor;
        self.selection_anchor = cursor;
        self.marked_range = None;
        self.last_layout = None;
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marked_range.is_none() {
            self.push_undo();
        }
        let raw_range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let range = self.sanitize_range(raw_range);

        self.content.replace_range(range.clone(), new_text);
        if new_text.is_empty() {
            self.marked_range = None;
        } else {
            self.marked_range = Some(range.start..(range.start + new_text.len()));
        }

        let sel = new_selected_range_utf16
            .as_ref()
            .map(|r| {
                let base_utf16 = self.offset_to_utf16(range.start);
                let start = self.offset_from_utf16(base_utf16 + r.start);
                let end = self.offset_from_utf16(base_utf16 + r.end);
                start..end
            })
            .unwrap_or_else(|| {
                let end = range.start + new_text.len();
                end..end
            });
        self.selected_range = self.sanitize_range(sel);
        self.selection_anchor = self.selected_range.start;
        self.last_layout = None;

        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let visible_w = bounds.size.width.max(px(0.));
        let (start_x, end_x) = if let Some(layout) = self.last_layout.as_ref() {
            let range = self.range_from_utf16(&range_utf16);
            let sx = (layout.x_for_index(range.start) - px(self.scroll_offset_x))
                .clamp(px(0.), visible_w);
            let ex = (layout.x_for_index(range.end) - px(self.scroll_offset_x))
                .clamp(px(0.), visible_w);
            (sx, ex)
        } else {
            // 空欄状態でも IME 候補ウィンドウが入力欄直下に出るよう開始位置を返す
            (px(0.), px(0.))
        };
        Some(Bounds::from_corners(
            point(bounds.left() + start_x, bounds.top()),
            point(bounds.left() + end_x, bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let Some(layout) = self.last_layout.as_ref() else {
            return Some(0);
        };
        let bounds = self.last_bounds.as_ref()?;
        let idx = layout.closest_index_for_x((point.x - bounds.left()) + px(self.scroll_offset_x));
        Some(self.offset_to_utf16(idx))
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_focused = self.focus_handle.is_focused(window);
        if !is_focused {
            self.is_selecting = false;
        }
        if is_focused != self.was_focused {
            self.was_focused = is_focused;
            let e = cx.entity().clone();
            cx.defer(move |cx| {
                e.update(cx, |_, cx| {
                    cx.emit(TextInputEvent::FocusChanged(is_focused));
                });
            });
        }

        let entity = cx.entity();
        let entity_layout = entity.clone();
        let focus_handle = self.focus_handle.clone();
        let content = self.content.clone();
        let content_layout = content.clone();
        let placeholder = self.placeholder.clone();
        let selected_range = self.selected_range.clone();
        let selected_layout = selected_range.clone();
        let marked_range = self.marked_range.clone();
        let marked_layout = marked_range.clone();
        let prev_scroll_x = self.scroll_offset_x;
        let font_size = px(self.font_size_px);
        let theme = self.theme;

        let mut root = div()
            .id("text-input")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .flex()
            .items_center()
            .w_full()
            .h(px(self.height_px))
            .px(px(self.padding_x_px))
            .overflow_hidden()
            .cursor_text();

        if !self.borderless {
            root = root
                .rounded(px(6.))
                .border_1()
                .border_color(if is_focused { theme.accent } else { theme.border });
        }
        if !self.transparent_bg {
            root = root.bg(theme.bg_tertiary);
        }

        root.child(
            div()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            let style = window.text_style();
                            let text_color: Hsla = theme.text.into();
                            let muted_color: Hsla = theme.text_muted.into();
                            let (display_text, color) = if content_layout.is_empty() {
                                (placeholder.clone(), muted_color)
                            } else {
                                (SharedString::from(content_layout.clone()), text_color)
                            };
                            let run = TextRun {
                                len: display_text.len(),
                                font: style.font(),
                                color,
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let shaped = window
                                .text_system()
                                .shape_line(display_text, font_size, &[run], None);

                            let visible_w = f32::from(bounds.size.width).max(1.0);
                            let total_w = f32::from(shaped.width);
                            let cursor_idx = marked_layout
                                .as_ref()
                                .map(|m| m.end)
                                .unwrap_or(selected_layout.end);
                            let cursor_x = if content_layout.is_empty() {
                                0.0
                            } else {
                                f32::from(shaped.x_for_index(cursor_idx))
                            };

                            let mut scroll_x = prev_scroll_x;
                            if total_w <= visible_w - 4.0 || content_layout.is_empty() {
                                scroll_x = 0.0;
                            } else {
                                if cursor_x - scroll_x < 4.0 {
                                    scroll_x = (cursor_x - 4.0).max(0.0);
                                }
                                if cursor_x - scroll_x > visible_w - 6.0 {
                                    scroll_x = cursor_x - (visible_w - 6.0);
                                }
                                scroll_x = scroll_x
                                    .min((total_w - visible_w + 8.0).max(0.0))
                                    .max(0.0);
                            }

                            entity_layout.update(cx, |this, _| {
                                this.last_bounds = Some(bounds);
                                this.scroll_offset_x = scroll_x;
                                this.last_layout = if this.content.is_empty() {
                                    None
                                } else {
                                    Some(shaped.clone())
                                };
                            });
                            (bounds, shaped, scroll_x)
                        },
                        move |bounds, (element_bounds, shaped, scroll_x), window, cx| {
                            window.handle_input(
                                &focus_handle,
                                ElementInputHandler::new(element_bounds, entity.clone()),
                                cx,
                            );

                            let line_height = px(20.);
                            let origin = point(
                                bounds.left() - px(scroll_x),
                                bounds.top() + (bounds.size.height - line_height) / 2.0,
                            );

                            // 選択範囲ハイライト描画（フォーカス中のみ表示）
                            if is_focused && !content.is_empty() && !selected_range.is_empty() {
                                let sx = shaped.x_for_index(selected_range.start);
                                let ex = shaped.x_for_index(selected_range.end);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(origin.x + sx, origin.y + px(1.)),
                                        size((ex - sx).max(px(2.)), line_height - px(2.)),
                                    ),
                                    hsla(0.60, 0.75, 0.50, 0.35),
                                ));
                            }

                            // IME 変換中下線
                            if let Some(marked) = &marked_range {
                                let sx = shaped.x_for_index(marked.start);
                                let ex = shaped.x_for_index(marked.end);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(origin.x + sx, origin.y + line_height - px(2.)),
                                        size((ex - sx).max(px(2.)), px(2.)),
                                    ),
                                    theme.accent,
                                ));
                            }

                            let _ =
                                shaped.paint(origin, line_height, TextAlign::Left, None, window, cx);

                            // キャレット描画
                            if is_focused && selected_range.is_empty() {
                                let cursor_x = if content.is_empty() {
                                    px(0.)
                                } else {
                                    shaped.x_for_index(selected_range.end)
                                };
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(origin.x + cursor_x, origin.y + px(2.)),
                                        size(px(1.5), line_height - px(4.)),
                                    ),
                                    theme.text,
                                ));
                            }
                        },
                    )
                    .size_full(),
                ),
        )
    }
}
