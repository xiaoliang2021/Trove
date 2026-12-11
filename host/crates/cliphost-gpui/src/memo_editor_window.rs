//! Markdown memo editor (M4-6).
//!
//! The shell is new, but the input layer is the shared [`MultilineInput`]
//! (UTF-16/grapheme/IME state from `input::TextState`). The memo body is stored
//! as plain Markdown source; the preview is native GPUI content produced by
//! `pulldown-cmark`, so no WebView or Node process is involved.

use std::sync::Arc;

use cliphost_core::{
    host::HostState,
    i18n::tr,
    memo::{MemoDraft, MemoPatch, MemoRecord},
};
use gpui::{
    div, prelude::*, px, relative, size, AnyElement, App, Bounds, Context, Entity, FontWeight,
    KeyDownEvent, ScrollHandle, Subscription, Window, WindowBounds, WindowHandle, WindowOptions,
};
use gpui_rsx::rsx;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use crate::{
    input::InputColors,
    multiline::{MultilineEvent, MultilineInput},
    preview::DesignTokens,
    view::color,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Edit,
    Split,
    Preview,
}

pub struct MemoEditorWindow {
    host: Arc<HostState>,
    tokens: DesignTokens,
    dark: bool,
    memo_id: Option<String>,
    revision: Option<String>,
    body: Entity<MultilineInput>,
    mode: Mode,
    dirty: bool,
    saving: bool,
    error: Option<String>,
    history: Vec<String>,
    history_index: usize,
    preview_scroll: ScrollHandle,
    on_saved: Option<std::rc::Rc<dyn Fn(&mut App)>>,
    _subscriptions: Vec<Subscription>,
}

impl MemoEditorWindow {
    /// Open (or replace) the editor window. `memo_id == None` starts a new memo.
    pub fn show(
        existing: &mut Option<WindowHandle<Self>>,
        host: Arc<HostState>,
        tokens: DesignTokens,
        dark: bool,
        memo_id: Option<String>,
        on_saved: Option<std::rc::Rc<dyn Fn(&mut App)>>,
        cx: &mut App,
    ) -> Result<(), String> {
        if let Some(handle) = existing.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        let bounds = Bounds::centered(None, size(px(560.0), px(640.0)), cx);
        let handle = cx
            .open_window(
                WindowOptions {
                    titlebar: None,
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(420.0), px(320.0))),
                    focus: true,
                    show: true,
                    ..Default::default()
                },
                move |window, cx| {
                    window.set_window_title(tr("编辑备忘录", "Edit memo"));
                    cx.new(|cx| Self::new(host, tokens, dark, memo_id, on_saved, window, cx))
                },
            )
            .map_err(|error| error.to_string())?;
        *existing = Some(handle);
        Ok(())
    }

    fn new(
        host: Arc<HostState>,
        tokens: DesignTokens,
        dark: bool,
        memo_id: Option<String>,
        on_saved: Option<std::rc::Rc<dyn Fn(&mut App)>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let colors = input_colors(&tokens, dark);
        let body = cx.new(|cx| {
            let mut input = MultilineInput::new(window, cx);
            input.set_colors(colors, cx);
            input.set_metrics(420.0, tokens.typography.font_size, 10.0, cx);
            input.set_placeholder(tr("用 Markdown 记录…", "Write Markdown…"), cx);
            input
        });
        let (mut revision, mut initial) = (None, String::new());
        if let Some(id) = memo_id.as_deref() {
            match host.memo_get(id) {
                Ok(value) => {
                    if let Ok(record) =
                        serde_json::from_value::<MemoRecord>(value["memo"].clone())
                    {
                        revision = Some(record.revision);
                        initial = record.body;
                    }
                }
                Err(error) => log::warn!(target: "cliphost_gpui::memo", "memo load failed: {error}"),
            }
        }
        body.update(cx, |input, cx| input.set_text(initial.clone(), window, cx));
        let subscription = cx.subscribe_in(
            &body,
            window,
            |this, _, event, window, cx| match event {
                MultilineEvent::Changed(text) => {
                    this.push_history(text.clone());
                    this.dirty = true;
                    this.error = None;
                    cx.notify();
                }
                MultilineEvent::Save => this.save(window, cx),
                MultilineEvent::Escape => window.remove_window(),
                MultilineEvent::Submit | MultilineEvent::PasteRequested(_) => {}
            },
        );
        window.focus(&body.read(cx).focus_handle());
        Self {
            host,
            tokens,
            dark,
            memo_id,
            revision,
            body,
            mode: Mode::Split,
            dirty: false,
            saving: false,
            error: None,
            history: vec![initial],
            history_index: 0,
            preview_scroll: ScrollHandle::new(),
            on_saved,
            _subscriptions: vec![subscription],
        }
    }

    fn push_history(&mut self, text: String) {
        if self.history.last().is_some_and(|last| last == &text) {
            return;
        }
        self.history.truncate(self.history_index + 1);
        self.history.push(text);
        if self.history.len() > 200 {
            self.history.remove(0);
        }
        self.history_index = self.history.len().saturating_sub(1);
    }

    fn apply_history(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.history.get(index).cloned() else {
            return;
        };
        self.history_index = index;
        self.body
            .update(cx, |input, cx| input.set_text(text, window, cx));
        self.dirty = true;
        self.error = None;
        window.focus(&self.body.read(cx).focus_handle());
        cx.notify();
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_index > 0 {
            let index = self.history_index - 1;
            self.apply_history(index, window, cx);
        }
    }

    fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_index + 1 < self.history.len() {
            let index = self.history_index + 1;
            self.apply_history(index, window, cx);
        }
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        cx.notify();
    }

    fn save(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let body = self.body.read(cx).text().to_string();
        if body.trim().is_empty() {
            self.error = Some(tr("内容为空，无法保存", "Nothing to save").to_string());
            cx.notify();
            return;
        }
        let title = derived_title(&body);
        self.saving = true;
        let result = match self.memo_id.as_deref() {
            Some(id) => self.host.memo_update(
                id,
                self.revision.as_deref(),
                &MemoPatch {
                    title: Some(title),
                    body: Some(body),
                    body_format: Some("markdown".into()),
                    ..Default::default()
                },
            ),
            None => self.host.memo_create(MemoDraft {
                title,
                body,
                body_format: Some("markdown".into()),
                ..Default::default()
            }),
        };
        self.saving = false;
        match result {
            Ok(value) => {
                if let Ok(record) = serde_json::from_value::<MemoRecord>(value["memo"].clone()) {
                    self.memo_id = Some(record.id);
                    self.revision = Some(record.revision);
                }
                self.dirty = false;
                self.error = None;
                if let Some(callback) = &self.on_saved {
                    callback(cx);
                }
            }
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    fn mode_button(
        &self,
        id: &'static str,
        label: &'static str,
        mode: Mode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.tokens.theme(self.dark);
        let active = self.mode == mode;
        div()
            .id(id)
            .flex_none()
            .h(px(24.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .rounded(px(4.0))
            .text_size(px(12.0))
            .cursor_pointer()
            .when(active, |button| {
                button
                    .bg(color(&t.surface))
                    .text_color(color(&t.text))
                    .font_weight(FontWeight::MEDIUM)
            })
            .when(!active, |button| button.text_color(color(&t.text_secondary)))
            .hover(|style| style.bg(color(&t.text).opacity(0.08)))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| this.set_mode(mode, cx)))
            .into_any_element()
    }
}

fn derived_title(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .chars()
        .take(60)
        .collect()
}

pub(crate) fn input_colors(tokens: &DesignTokens, dark: bool) -> InputColors {
    let t = tokens.theme(dark);
    InputColors {
        background: color(&t.search_background),
        foreground: color(&t.text),
        placeholder: color(&t.text_muted),
        border: color(&t.border),
        selection: color(&t.tab_active),
        caret: color(&t.accent),
    }
}

impl Render for MemoEditorWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.tokens.clone();
        let dark = self.dark;
        let t = tokens.theme(dark);
        let body = self.body.read(cx).text().to_string();
        let mode = self.mode;
        let error = self.error.clone();
        let dirty = self.dirty;
        let status = if self.saving {
            tr("保存中…", "Saving…")
        } else if error.is_some() {
            tr("需处理", "Needs attention")
        } else if dirty {
            tr("未保存", "Unsaved")
        } else {
            tr("已保存", "Saved")
        };
        let status_color = color(if error.is_some() {
            &t.error
        } else if dirty {
            &t.accent
        } else {
            &t.text_muted
        });

        let header = rsx! {
            <div flex_none flex items_center gap={px(6.0)} px={px(12.0)} py={px(8.0)}
                border_b_1 border_color={color(&t.border)}>
                <div flex_1 min_w_0 text_size={px(13.0)} font_weight={FontWeight::SEMIBOLD}
                    text_color={color(&t.text)}>
                    {if self.memo_id.is_some() { tr("编辑备忘录", "Edit memo") } else { tr("新建备忘录", "New memo") }}
                </div>
            </div>
        }
            .child(self.mode_button("memo-mode-edit", tr("编辑", "Edit"), Mode::Edit, cx))
            .child(self.mode_button("memo-mode-split", tr("分栏", "Split"), Mode::Split, cx))
            .child(self.mode_button("memo-mode-preview", tr("预览", "Preview"), Mode::Preview, cx));

        let preview = markdown_view(&body, &tokens, dark);
        let preview_pane = rsx! {
            <div id="memo-preview-scroll" flex_1 min_w_0 min_h_0 overflow_y_scroll relative
                p={px(12.0)} />
        }
            .track_scroll(&self.preview_scroll)
            .child(preview)
            .into_any_element();
        let editor_pane = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .rounded(px(4.0))
            .border_1()
            .border_color(color(&t.border))
            .child(self.body.clone())
            .into_any_element();
        let body_area = match mode {
            Mode::Edit => editor_pane,
            Mode::Preview => preview_pane,
            Mode::Split => div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap(px(10.0))
                .child(editor_pane)
                .child(preview_pane)
                .into_any_element(),
        };

        let error_line = error.map(|error| {
            div()
                .text_size(px(11.0))
                .text_color(color(&t.error))
                .child(error)
        });
        let footer = rsx! {
            <div flex_none flex items_center gap={px(8.0)} px={px(12.0)} py={px(8.0)}
                border_t_1 border_color={color(&t.border)}>
                <div flex_1 min_w_0 text_size={px(11.0)} text_color={status_color}>
                    {status}
                </div>
            </div>
        }
            .children(error_line)
            .child(
                div()
                    .id("memo-editor-undo")
                    .flex_none()
                    .h(px(26.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded(px(4.0))
                    .text_size(px(12.0))
                    .cursor_pointer()
                    .text_color(color(&t.text_secondary))
                    .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                    .child(tr("撤销", "Undo"))
                    .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
            )
            .child(
                div()
                    .id("memo-editor-redo")
                    .flex_none()
                    .h(px(26.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded(px(4.0))
                    .text_size(px(12.0))
                    .cursor_pointer()
                    .text_color(color(&t.text_secondary))
                    .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                    .child(tr("重做", "Redo"))
                    .on_click(cx.listener(|this, _, window, cx| this.redo(window, cx))),
            )
            .child(
                div()
                    .id("memo-editor-close")
                    .flex_none()
                    .h(px(26.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .rounded(px(4.0))
                    .text_size(px(12.0))
                    .cursor_pointer()
                    .text_color(color(&t.text_secondary))
                    .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                    .child(tr("关闭", "Close"))
                    .on_click(cx.listener(|_, _, window, _| window.remove_window())),
            )
            .child(
                div()
                    .id("memo-editor-save")
                    .flex_none()
                    .h(px(26.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .rounded(px(4.0))
                    .text_size(px(12.0))
                    .cursor_pointer()
                    .bg(color(&t.accent))
                    .text_color(color(&t.background))
                    .child(tr("保存", "Save"))
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if !event.keystroke.modifiers.control {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "z" if event.keystroke.modifiers.shift => {
                        cx.stop_propagation();
                        this.redo(window, cx);
                    }
                    "z" => {
                        cx.stop_propagation();
                        this.undo(window, cx);
                    }
                    "y" => {
                        cx.stop_propagation();
                        this.redo(window, cx);
                    }
                    "s" => {
                        cx.stop_propagation();
                        this.save(window, cx);
                    }
                    _ => {}
                }
            }))
            .bg(color(&t.background))
            .text_color(color(&t.text))
            .font_family(tokens.typography.font_family.clone())
            .text_size(px(tokens.typography.font_size))
            .line_height(relative(tokens.typography.line_height))
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .p(px(10.0))
                    .child(body_area),
            )
            .child(footer)
    }
}

#[derive(Clone, Copy, Default)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    code: bool,
}

/// Native read-only preview. Tables, images and raw HTML keep their Markdown
/// source shape instead of being interpreted.
pub(crate) fn markdown_view(source: &str, tokens: &DesignTokens, dark: bool) -> AnyElement {
    let mut blocks: Vec<AnyElement> = Vec::new();
    let mut runs: Vec<(String, InlineStyle)> = Vec::new();
    let mut style = InlineStyle::default();
    let mut heading: Option<u8> = None;
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut marker: Option<String> = None;
    let mut quote_depth = 0usize;
    let mut code_text: Option<String> = None;
    let mut html_depth = 0usize;
    let mut image_dest: Option<String> = None;

    let options = Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(source, options) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {}
                Tag::Heading { level, .. } => heading = Some(level as u8),
                Tag::BlockQuote(_) => quote_depth += 1,
                Tag::CodeBlock(_) => code_text = Some(String::new()),
                Tag::HtmlBlock => html_depth += 1,
                Tag::List(start) => list_stack.push(start),
                Tag::Item => {
                    marker = Some(list_marker(&list_stack));
                    advance_list(&mut list_stack);
                }
                Tag::Emphasis => style.italic = true,
                Tag::Strong => style.bold = true,
                Tag::Link { .. } => {}
                Tag::Image { dest_url, .. } => {
                    runs.push(("![".to_string(), InlineStyle::default()));
                    image_dest = Some(dest_url.to_string());
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => flush_runs(
                    &mut blocks,
                    &mut runs,
                    heading.take(),
                    marker.take(),
                    quote_depth,
                    tokens,
                    dark,
                ),
                TagEnd::Heading(level) => flush_runs(
                    &mut blocks,
                    &mut runs,
                    Some(level as u8),
                    marker.take(),
                    quote_depth,
                    tokens,
                    dark,
                ),
                TagEnd::BlockQuote(_) => quote_depth = quote_depth.saturating_sub(1),
                TagEnd::CodeBlock => {
                    if let Some(text) = code_text.take() {
                        blocks.push(code_block(text, tokens, dark));
                    }
                }
                TagEnd::HtmlBlock => html_depth = html_depth.saturating_sub(1),
                TagEnd::List(_) => {
                    list_stack.pop();
                }
                TagEnd::Item => {
                    flush_runs(
                        &mut blocks,
                        &mut runs,
                        None,
                        marker.take(),
                        quote_depth,
                        tokens,
                        dark,
                    );
                }
                TagEnd::Emphasis => style.italic = false,
                TagEnd::Strong => style.bold = false,
                TagEnd::Link => {}
                TagEnd::Image => {
                    if let Some(dest) = image_dest.take() {
                        runs.push((format!("]({dest})"), InlineStyle::default()));
                    }
                }
                _ => {}
            },
            Event::Text(text) => {
                if let Some(code) = code_text.as_mut() {
                    code.push_str(&text);
                } else {
                    runs.push((text.to_string(), style));
                }
            }
            Event::Code(text) => runs.push((
                text.to_string(),
                InlineStyle {
                    code: true,
                    ..InlineStyle::default()
                },
            )),
            Event::Html(text) | Event::InlineHtml(text) => {
                // Raw HTML is shown as source text, per the first-version scope.
                runs.push((
                    text.to_string(),
                    InlineStyle {
                        code: html_depth > 0,
                        ..InlineStyle::default()
                    },
                ));
            }
            Event::SoftBreak => {
                if code_text.is_none() {
                    runs.push((" ".to_string(), InlineStyle::default()));
                } else if let Some(code) = code_text.as_mut() {
                    code.push('\n');
                }
            }
            Event::HardBreak => {
                if let Some(code) = code_text.as_mut() {
                    code.push('\n');
                } else {
                    flush_runs(
                        &mut blocks,
                        &mut runs,
                        heading.take(),
                        marker.take(),
                        quote_depth,
                        tokens,
                        dark,
                    );
                }
            }
            Event::Rule => {
                flush_runs(
                    &mut blocks,
                    &mut runs,
                    heading.take(),
                    marker.take(),
                    quote_depth,
                    tokens,
                    dark,
                );
                let t = tokens.theme(dark);
                blocks.push(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .my(px(6.0))
                        .bg(color(&t.border))
                        .into_any_element(),
                );
            }
            Event::TaskListMarker(checked) => {
                marker = Some(if checked {
                    "☑ ".to_string()
                } else {
                    "☐ ".to_string()
                });
            }
            _ => {}
        }
    }
    flush_runs(
        &mut blocks,
        &mut runs,
        heading.take(),
        marker.take(),
        quote_depth,
        tokens,
        dark,
    );

    let t = tokens.theme(dark);
    if blocks.is_empty() {
        return div()
            .text_color(color(&t.text_muted))
            .child(tr("（空）", "(empty)"))
            .into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .w_full()
        .children(blocks)
        .into_any_element()
}

fn list_marker(stack: &[Option<u64>]) -> String {
    match stack.last().copied().flatten() {
        Some(number) => format!("{number}. "),
        None => "• ".to_string(),
    }
}

fn advance_list(stack: &mut [Option<u64>]) {
    if let Some(Some(number)) = stack.last_mut() {
        *number += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn flush_runs(
    blocks: &mut Vec<AnyElement>,
    runs: &mut Vec<(String, InlineStyle)>,
    heading: Option<u8>,
    marker: Option<String>,
    quote_depth: usize,
    tokens: &DesignTokens,
    dark: bool,
) {
    if runs.is_empty() && marker.is_none() {
        return;
    }
    let t = tokens.theme(dark);
    let base = tokens.typography.font_size;
    let size = match heading {
        Some(1) => base + 8.0,
        Some(2) => base + 5.0,
        Some(3) => base + 3.0,
        Some(_) => base + 1.0,
        None => base,
    };
    let mut line = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(0.0))
        .text_size(px(size))
        .when(heading.is_some(), |line| {
            line.font_weight(FontWeight::SEMIBOLD)
        });
    if let Some(marker) = marker {
        line = line.child(
            div()
                .flex_none()
                .text_color(color(&t.text_secondary))
                .child(marker),
        );
    }
    for (text, style) in runs.drain(..) {
        if text.is_empty() {
            continue;
        }
        let mut run = div().child(text);
        if style.bold {
            run = run.font_weight(FontWeight::SEMIBOLD);
        }
        if style.italic {
            run = run.italic();
        }
        if style.code {
            run = run
                .px(px(3.0))
                .rounded(px(3.0))
                .bg(color(&t.surface))
                .text_color(color(&t.text));
        }
        line = line.child(run);
    }
    let mut block = div().w_full().child(line);
    if quote_depth > 0 {
        block = block
            .pl(px(8.0))
            .border_l_2()
            .border_color(color(&t.border_secondary))
            .text_color(color(&t.text_secondary));
    }
    blocks.push(block.into_any_element());
}

fn code_block(text: String, tokens: &DesignTokens, dark: bool) -> AnyElement {
    let t = tokens.theme(dark);
    div()
        .w_full()
        .p(px(8.0))
        .rounded(px(4.0))
        .bg(color(&t.surface))
        .text_size(px(tokens.typography.small_font_size))
        .text_color(color(&t.text))
        .child(text.trim_end().to_string())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{advance_list, derived_title, list_marker};

    #[test]
    fn title_uses_first_non_empty_line_and_truncates() {
        assert_eq!(derived_title("\n  hello \nworld"), "hello");
        let long = "x".repeat(80);
        assert_eq!(derived_title(&long).chars().count(), 60);
        assert_eq!(derived_title("   \n\t"), "");
    }

    #[test]
    fn ordered_markers_advance_from_the_list_start() {
        let mut stack = vec![Some(3)];
        assert_eq!(list_marker(&stack), "3. ");
        advance_list(&mut stack);
        assert_eq!(list_marker(&stack), "4. ");
        let mut bullets = vec![None];
        assert_eq!(list_marker(&bullets), "• ");
        advance_list(&mut bullets);
        assert_eq!(list_marker(&bullets), "• ");
    }
}
