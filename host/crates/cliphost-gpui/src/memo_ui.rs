//! Memo module page (M4-6): single-column card feed styled after flomo.
//! The composer is a real inline editor; pin, soft delete and inline edit live
//! in each card's overflow menu, and hashtags filter the feed.

use std::{sync::Arc, time::Duration};

use chrono::{Local, TimeZone};
use cliphost_core::{
    host::HostState,
    i18n::tr,
    memo::{MemoDraft, MemoListQuery, MemoPatch, MemoRecord},
};
use gpui::{
    div, prelude::*, px, transparent_black, AnyElement, Context, Entity, EntityInputHandler,
    FontWeight, Hsla, MouseButton, MouseDownEvent, ScrollHandle, SharedString, Subscription, Task,
    Timer, Window,
};

use crate::{
    crisp_svg::svg,
    input::InputColors,
    multiline::{MultilineEvent, MultilineInput},
    preview::DesignTokens,
    view::color,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Pinned,
    Untagged,
}

#[derive(Clone, PartialEq, Eq)]
enum Menu {
    Filter,
    Card(String),
    Tags,
    Format,
    List,
    More,
}

struct UndoState {
    token: String,
    label: String,
    generation: u64,
}

pub struct MemoUi {
    host: Arc<HostState>,
    tokens: DesignTokens,
    dark: bool,
    query: String,
    filter: Filter,
    tag_filter: Option<String>,
    menu: Option<Menu>,
    /// Complete snapshot from the host; `set_query` never mutates this.
    all_items: Vec<MemoRecord>,
    /// Filtered + sorted view used for rendering.
    items: Vec<MemoRecord>,
    selected: Option<String>,
    editing_id: Option<String>,
    body: Entity<MultilineInput>,
    error: Option<String>,
    undo: Option<UndoState>,
    undo_generation: u64,
    undo_task: Option<Task<()>>,
    list_scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl MemoUi {
    pub fn new(
        host: Arc<HostState>,
        tokens: DesignTokens,
        dark: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let colors = memo_input_colors(&tokens, dark);
        let body = cx.new(|cx| {
            let mut input = MultilineInput::new(window, cx);
            input.set_colors(colors, cx);
            input.set_metrics(60.0, 15.0, 0.0, cx);
            input.set_auto_grow(60.0, 160.0, cx);
            input.set_placeholder(tr("现在的想法是…", "What's on your mind…"), cx);
            input
        });
        let subscription = cx.subscribe_in(&body, window, |this, _, event, window, cx| match event {
            MultilineEvent::Changed(_) => cx.notify(),
            MultilineEvent::Save => this.save_memo(window, cx),
            MultilineEvent::Escape => this.cancel_edit(window, cx),
            MultilineEvent::Submit | MultilineEvent::PasteRequested(_) => {}
        });
        let mut ui = Self {
            host,
            tokens,
            dark,
            query: String::new(),
            filter: Filter::All,
            tag_filter: None,
            menu: None,
            all_items: Vec::new(),
            items: Vec::new(),
            selected: None,
            editing_id: None,
            body,
            error: None,
            undo: None,
            undo_generation: 0,
            undo_task: None,
            list_scroll: ScrollHandle::new(),
            _subscriptions: vec![subscription],
        };
        ui.refresh(cx);
        let handle = ui.body.read(cx).focus_handle();
        window.focus(&handle);
        ui
    }

    pub fn set_design_tokens(
        &mut self,
        tokens: DesignTokens,
        dark: bool,
        cx: &mut Context<Self>,
    ) {
        self.tokens = tokens;
        self.dark = dark;
        let colors = memo_input_colors(&self.tokens, dark);
        self.body
            .update(cx, |input, cx| input.set_colors(colors, cx));
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = MemoListQuery {
            include_archived: false,
            include_deleted: false,
            tag: None,
            limit: 200,
            offset: 0,
        };
        match self.host.memo_list(query) {
            Ok(value) => {
                self.all_items = value
                    .get("items")
                    .cloned()
                    .and_then(|items| serde_json::from_value::<Vec<MemoRecord>>(items).ok())
                    .unwrap_or_default();
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
        self.rebuild_visible();
        cx.notify();
    }

    pub fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query;
        self.rebuild_visible();
        cx.notify();
    }

    /// Recompute the visible list from `all_items`; never drops stored memos.
    fn rebuild_visible(&mut self) {
        let needle = self.query.trim().to_lowercase();
        let mut items: Vec<MemoRecord> = self
            .all_items
            .iter()
            .filter(|memo| match self.filter {
                Filter::All => true,
                Filter::Pinned => memo.is_pinned,
                Filter::Untagged => tag_list(memo).is_empty(),
            })
            .filter(|memo| match &self.tag_filter {
                Some(tag) => memo_has_tag(memo, tag),
                None => true,
            })
            .filter(|memo| {
                needle.is_empty()
                    || memo.title.to_lowercase().contains(&needle)
                    || memo.body.to_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        items.sort_by(|a, b| {
            b.is_pinned
                .cmp(&a.is_pinned)
                .then_with(|| b.created_at.cmp(&a.created_at))
        });
        self.items = items;
        if self
            .selected
            .as_ref()
            .is_none_or(|id| !self.items.iter().any(|memo| &memo.id == id))
        {
            self.selected = self.items.first().map(|memo| memo.id.clone());
        }
    }

    fn start_edit(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(memo) = self.all_items.iter().find(|memo| memo.id == id) else {
            return;
        };
        let body = memo.body.clone();
        self.editing_id = Some(id);
        self.menu = None;
        self.error = None;
        self.body
            .update(cx, |input, cx| input.set_text(body, window, cx));
        let handle = self.body.read(cx).focus_handle();
        window.focus(&handle);
        cx.notify();
    }

    fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_id = None;
        self.menu = None;
        self.body
            .update(cx, |input, cx| input.set_text(String::new(), window, cx));
        let handle = self.body.read(cx).focus_handle();
        window.focus(&handle);
        cx.notify();
    }

    fn save_memo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.body.read(cx).text().trim().to_string();
        if body.is_empty() {
            self.error = Some(tr("内容为空，无法保存", "Nothing to save").to_string());
            cx.notify();
            return;
        }
        let title = derived_title(&body);
        let tags = hashtags_in(&body);
        let result = match self.editing_id.as_deref() {
            Some(id) => self.host.memo_update(
                id,
                None,
                &MemoPatch {
                    title: Some(title),
                    body: Some(body),
                    body_format: Some("markdown".into()),
                    tags: Some(tags),
                    ..Default::default()
                },
            ),
            None => self.host.memo_create(MemoDraft {
                title,
                body,
                body_format: Some("markdown".into()),
                tags,
                ..Default::default()
            }),
        };
        match result {
            Ok(_) => {
                self.editing_id = None;
                self.menu = None;
                self.error = None;
                self.body
                    .update(cx, |input, cx| input.set_text(String::new(), window, cx));
                let handle = self.body.read(cx).focus_handle();
                window.focus(&handle);
                self.refresh(cx);
            }
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    /// Insert at the caret and refocus the inline editor.
    fn insert_markup(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.body
            .update(cx, |input, cx| input.replace_text_in_range(None, text, window, cx));
        let handle = self.body.read(cx).focus_handle();
        window.focus(&handle);
        cx.notify();
    }

    fn toggle_pin(&mut self, id: String, cx: &mut Context<Self>) {
        let pinned = self
            .all_items
            .iter()
            .find(|memo| memo.id == id)
            .is_some_and(|memo| memo.is_pinned);
        match self.host.memo_set_pinned(&id, !pinned) {
            Ok(_) => self.refresh(cx),
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    fn delete(&mut self, id: String, cx: &mut Context<Self>) {
        match self.host.memo_delete(&id) {
            Ok(value) => {
                if let Some(token) = value["undoToken"].as_str() {
                    self.undo_generation = self.undo_generation.wrapping_add(1);
                    let generation = self.undo_generation;
                    self.undo = Some(UndoState {
                        token: token.to_string(),
                        label: tr("已删除备忘录", "Memo deleted").to_string(),
                        generation,
                    });
                    self.undo_task = Some(cx.spawn(async move |this, cx| {
                        Timer::after(Duration::from_secs(30)).await;
                        let _ = this.update(cx, |this, cx| {
                            if this.undo.as_ref().is_some_and(|undo| undo.generation == generation) {
                                this.undo = None;
                                cx.notify();
                            }
                        });
                    }));
                }
                self.refresh(cx);
            }
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    fn undo_delete(&mut self, cx: &mut Context<Self>) {
        let Some(undo) = self.undo.take() else {
            return;
        };
        match self.host.content_undo(&undo.token) {
            Ok(_) => self.refresh(cx),
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    fn icon(&self, key: &str, size: f32, tint: Hsla) -> AnyElement {
        svg()
            .path(self.tokens.icons.get(key).expect("shared icon").clone())
            .size(px(size))
            .flex_none()
            .text_color(tint)
            .into_any_element()
    }

    fn all_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = Vec::new();
        for memo in &self.all_items {
            for tag in tag_list(memo) {
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
            }
        }
        tags.sort();
        tags
    }

    fn composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens.theme(self.dark);
        let width = (f32::from(window.viewport_size().width) - 64.0).max(80.0);
        self.body
            .update(cx, |input, cx| {
                input.auto_grow_height(width, window, cx);
            });
        let has_text = !self.body.read(cx).text().trim().is_empty();
        let narrow = f32::from(window.viewport_size().width) < 420.0;
        let editing = self.editing_id.is_some();

        let tool_button = |id: &'static str,
                           active: bool,
                           content: AnyElement,
                           menu: Menu,
                           cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(px(28.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(active, |button| button.bg(color(&t.text).opacity(0.07)))
                .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                .child(content)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = if this.menu == Some(menu.clone()) {
                        None
                    } else {
                        Some(menu.clone())
                    };
                    cx.notify();
                }))
                .into_any_element()
        };

        let mut toolbar = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(tool_button(
                "memo-tool-tag",
                self.menu == Some(Menu::Tags),
                div()
                    .text_size(px(14.0))
                    .text_color(color(&t.text_muted))
                    .child("#")
                    .into_any_element(),
                Menu::Tags,
                cx,
            ))
            .child(tool_button(
                "memo-tool-format",
                self.menu == Some(Menu::Format),
                div()
                    .text_size(px(13.0))
                    .text_color(color(&t.text_muted))
                    .child("Aa")
                    .into_any_element(),
                Menu::Format,
                cx,
            ));
        if !narrow {
            toolbar = toolbar.child(tool_button(
                "memo-tool-list",
                self.menu == Some(Menu::List),
                self.icon("list", 15.0, color(&t.text_muted)),
                Menu::List,
                cx,
            ));
        }
        toolbar = toolbar
            .child(tool_button(
                "memo-tool-more",
                self.menu == Some(Menu::More),
                self.icon("more", 16.0, color(&t.text_muted)),
                Menu::More,
                cx,
            ))
            .child(div().flex_1())
            .child(
                div()
                    .id("memo-send")
                    .size(px(32.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(has_text, |button| button.bg(color(&t.accent)))
                    .when(!has_text, |button| button.bg(color(&t.secondary)))
                    .child(self.icon(
                        "arrow-up",
                        16.0,
                        color(if has_text { &t.surface } else { &t.text_secondary }),
                    ))
                    .on_click(cx.listener(|this, _, window, cx| this.save_memo(window, cx))),
            );

        let mut card = div()
            .id("memo-composer")
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(16.0))
            .rounded(px(12.0))
            .bg(color(&t.surface));
        if editing {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .h(px(20.0))
                            .px(px(7.0))
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .bg(color(&t.accent).opacity(0.12))
                            .text_color(color(&t.accent))
                            .child(tr("正在编辑", "Editing")),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("memo-cancel-edit")
                            .size(px(20.0))
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(13.0))
                            .text_color(color(&t.text_muted))
                            .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                            .child("×")
                            .on_click(cx.listener(|this, _, window, cx| this.cancel_edit(window, cx))),
                    ),
            );
        }
        card.child(self.body.clone())
            .child(toolbar)
            .into_any_element()
    }

    fn card(&self, memo: &MemoRecord, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens.theme(self.dark);
        let id = memo.id.clone();
        let click_id = id.clone();
        let menu_id = id.clone();
        let is_menu_open = self.menu == Some(Menu::Card(id.clone()));
        let title = memo.title.trim();
        let show_title = !title.is_empty() && title != memo.body.trim();
        let tags: Vec<AnyElement> = tag_list(memo)
            .into_iter()
            .map(|tag| {
                let filter_tag = tag.clone();
                div()
                    .id(SharedString::from(format!("memo-chip-{id}-{tag}")))
                    .rounded(px(4.0))
                    .px(px(8.0))
                    .py(px(2.0))
                    .text_size(px(11.0))
                    .bg(color(&t.accent).opacity(0.12))
                    .text_color(color(&t.accent))
                    .cursor_pointer()
                    .hover(|style| style.bg(color(&t.accent).opacity(0.2)))
                    .child(format!("#{tag}"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.tag_filter = Some(filter_tag.clone());
                            this.menu = None;
                            this.rebuild_visible();
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            })
            .collect();
        let mut content = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    // A popover overlays the feed; its row click must win.
                    if this.menu.is_some() {
                        return;
                    }
                    this.start_edit(click_id.clone(), window, cx);
                }),
            );
        if show_title {
            content = content.child(
                div()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            );
        }
        content = content.child(
            div()
                .text_size(px(14.0))
                .text_color(color(&t.text_secondary))
                .child(body_preview(&memo.body)),
        );
        let card = div()
            .id(SharedString::from(format!("memo-card-{id}")))
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(16.0))
            .rounded(px(12.0))
            .bg(color(&t.surface))
            .hover(|style| style.bg(color(&t.text).opacity(0.01)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(color(&t.text_muted))
                            .child(format_time(memo.created_at)),
                    )
                    .when(memo.is_pinned, |meta| {
                        meta.child(self.icon("pin-top", 11.0, color(&t.pin)))
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .id(SharedString::from(format!("memo-more-{menu_id}")))
                            .size(px(24.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .when(is_menu_open, |button| {
                                button.bg(color(&t.text).opacity(0.06))
                            })
                            .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                            .child(self.icon("more", 16.0, color(&t.text_muted)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu = if this.menu == Some(Menu::Card(menu_id.clone())) {
                                    None
                                } else {
                                    Some(Menu::Card(menu_id.clone()))
                                };
                                cx.notify();
                            })),
                    ),
            )
            .child(content)
            .when(!tags.is_empty(), |card| {
                card.child(div().flex().flex_wrap().gap(px(6.0)).children(tags))
            });
        card.into_any_element()
    }

    fn menu_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = self.tokens.theme(self.dark);
        match self.menu.clone()? {
            Menu::Filter => {
                let items: Vec<AnyElement> = [
                    ("memo-filter-all", tr("全部笔记", "All notes"), Filter::All),
                    ("memo-filter-pinned", tr("仅置顶", "Pinned only"), Filter::Pinned),
                    ("memo-filter-untagged", tr("无标签", "Untagged"), Filter::Untagged),
                ]
                .into_iter()
                .map(|(id, label, filter)| {
                    let active = self.filter == filter;
                    div()
                        .id(id)
                        .mx(px(6.0))
                        .h(px(36.0))
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .when(active, |item| item.bg(color(&t.text).opacity(0.06)))
                        .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                        .child(
                            div()
                                .w(px(14.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(active, |slot| {
                                    slot.child(self.icon("check", 13.0, color(&t.accent)))
                                }),
                        )
                        .child(div().flex_1().text_size(px(13.0)).child(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.filter = filter;
                            if filter == Filter::Untagged {
                                this.tag_filter = None;
                            }
                            this.menu = None;
                            this.rebuild_visible();
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect();
                Some(
                    panel(&t)
                        .top(px(52.0))
                        .left(px(16.0))
                        .children(items)
                        .into_any_element(),
                )
            }
            Menu::Card(id) => {
                let pinned = self
                    .all_items
                    .iter()
                    .find(|memo| memo.id == id)
                    .is_some_and(|memo| memo.is_pinned);
                let pin_label = if pinned {
                    tr("取消置顶", "Unpin")
                } else {
                    tr("置顶", "Pin")
                };
                let pin_id = id.clone();
                let edit_id = id.clone();
                let delete_id = id.clone();
                Some(
                    panel(&t)
                        .top(px(60.0))
                        .right(px(20.0))
                        .child(
                            menu_item("memo-menu-pin", pin_label, &t).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.menu = None;
                                    this.toggle_pin(pin_id.clone(), cx);
                                },
                            )),
                        )
                        .child(menu_item("memo-menu-edit", tr("编辑", "Edit"), &t).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.menu = None;
                                this.start_edit(edit_id.clone(), window, cx);
                            }),
                        ))
                        .child(
                            menu_item("memo-menu-delete", tr("删除", "Delete"), &t).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.menu = None;
                                    this.delete(delete_id.clone(), cx);
                                }),
                            ),
                        )
                        .into_any_element(),
                )
            }
            Menu::Tags => {
                let tags = self.all_tags();
                let mut items: Vec<AnyElement> = Vec::new();
                items.push(
                    menu_item("memo-tag-new", tr("＋ 新建标签", "＋ New tag"), &t)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.insert_markup("#", window, cx);
                        }))
                        .into_any_element(),
                );
                if tags.is_empty() {
                    items.push(
                        div()
                            .px(px(12.0))
                            .py(px(8.0))
                            .text_size(px(11.0))
                            .text_color(color(&t.text_muted))
                            .child(tr(
                                "还没有标签，输入 #标签 创建",
                                "No tags yet — type #tag to create one",
                            ))
                            .into_any_element(),
                    );
                }
                for (index, tag) in tags.into_iter().enumerate() {
                    let insert = format!("#{tag} ");
                    items.push(
                        div()
                            .id(SharedString::from(format!("memo-tag-pick-{index}")))
                            .mx(px(6.0))
                            .h(px(32.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .flex()
                            .items_center()
                            .text_size(px(13.0))
                            .text_color(color(&t.accent))
                            .cursor_pointer()
                            .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                            .child(format!("#{tag}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.insert_markup(&insert, window, cx);
                            }))
                            .into_any_element(),
                    );
                }
                Some(
                    panel(&t)
                        .id("memo-tag-panel")
                        .top(px(200.0))
                        .left(px(16.0))
                        .w(px(210.0))
                        .max_h(px(280.0))
                        .overflow_y_scroll()
                        .children(items)
                        .into_any_element(),
                )
            }
            Menu::Format => Some(
                panel(&t)
                    .top(px(200.0))
                    .left(px(52.0))
                    .child(format_item(
                        "memo-fmt-bold",
                        tr("加粗", "Bold"),
                        "**加粗文字**",
                        &t,
                        cx,
                    ))
                    .child(format_item(
                        "memo-fmt-italic",
                        tr("斜体", "Italic"),
                        "*斜体文字*",
                        &t,
                        cx,
                    ))
                    .child(format_item(
                        "memo-fmt-strike",
                        tr("删除线", "Strikethrough"),
                        "~~删除文字~~",
                        &t,
                        cx,
                    ))
                    .child(format_item(
                        "memo-fmt-heading",
                        tr("标题", "Heading"),
                        "## 标题",
                        &t,
                        cx,
                    ))
                    .into_any_element(),
            ),
            Menu::List => Some(
                panel(&t)
                    .top(px(200.0))
                    .left(px(92.0))
                    .child(format_item(
                        "memo-list-bullet",
                        tr("无序列表", "Bullet list"),
                        "- ",
                        &t,
                        cx,
                    ))
                    .child(format_item(
                        "memo-list-number",
                        tr("有序列表", "Numbered list"),
                        "1. ",
                        &t,
                        cx,
                    ))
                    .child(format_item(
                        "memo-list-task",
                        tr("待办", "To-do"),
                        "- [ ] ",
                        &t,
                        cx,
                    ))
                    .into_any_element(),
            ),
            Menu::More => Some(
                panel(&t)
                    .top(px(200.0))
                    .right(px(20.0))
                    .child(format_item(
                        "memo-more-quote",
                        tr("引用", "Quote"),
                        "> ",
                        &t,
                        cx,
                    ))
                    .child(
                        menu_item("memo-more-date", tr("插入当前日期", "Insert today's date"), &t)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let date = Local::now().format("%Y-%m-%d").to_string();
                                this.insert_markup(&date, window, cx);
                            })),
                    )
                    .into_any_element(),
            ),
        }
    }
}

/// A menu row that inserts a Markdown snippet when clicked.
fn format_item(
    id: &'static str,
    label: &'static str,
    snippet: &str,
    t: &crate::preview::ThemeTokens,
    cx: &mut Context<MemoUi>,
) -> gpui::Stateful<gpui::Div> {
    let snippet = snippet.to_string();
    menu_item(id, label, t).on_click(cx.listener(move |this, _, window, cx| {
        this.insert_markup(&snippet, window, cx);
    }))
}

impl Render for MemoUi {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.tokens.clone();
        let t = tokens.theme(self.dark);
        let total = self.all_items.len();
        let visible_count = self.items.len();
        let rows: Vec<AnyElement> = self.items.iter().map(|memo| self.card(memo, cx)).collect();
        let undo = self.undo.as_ref().map(|undo| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(8.0))
                .bg(color(&t.surface))
                .text_size(px(12.0))
                .text_color(color(&t.text_secondary))
                .child(undo.label.clone())
                .child(
                    div()
                        .id("memo-undo")
                        .h(px(22.0))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(color(&t.border))
                        .cursor_pointer()
                        .child(tr("撤销", "Undo"))
                        .on_click(cx.listener(|this, _, _, cx| this.undo_delete(cx))),
                )
        });

        let filter_label = match self.filter {
            Filter::All => tr("全部笔记", "All notes"),
            Filter::Pinned => tr("仅置顶", "Pinned only"),
            Filter::Untagged => tr("无标签", "Untagged"),
        };

        let mut header = div()
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(16.0))
            .pt(px(14.0))
            .pb(px(12.0))
            .child(
                div()
                    .id("memo-filter")
                    .flex_none()
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .when(self.menu == Some(Menu::Filter), |button| {
                        button.bg(color(&t.text).opacity(0.06))
                    })
                    .hover(|style| style.bg(color(&t.text).opacity(0.06)))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .child(filter_label),
                    )
                    .child(self.icon("chevron-down", 14.0, color(&t.text_muted)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu = if this.menu == Some(Menu::Filter) {
                            None
                        } else {
                            Some(Menu::Filter)
                        };
                        cx.notify();
                    })),
            );
        if let Some(tag) = self.tag_filter.clone() {
            header = header.child(
                div()
                    .flex_none()
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(12.0))
                    .bg(color(&t.accent).opacity(0.12))
                    .text_color(color(&t.accent))
                    .child(format!("#{tag}"))
                    .child(
                        div()
                            .id("memo-tag-clear")
                            .size(px(16.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .child("×")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tag_filter = None;
                                this.rebuild_visible();
                                cx.notify();
                            })),
                    ),
            );
        }
        header = header.child(div().flex_1());

        let empty = (visible_count == 0).then(|| {
            div()
                .w_full()
                .py(px(40.0))
                .flex()
                .justify_center()
                .text_size(px(13.0))
                .text_color(color(&t.text_muted))
                .child(if total == 0 {
                    tr(
                        "还没有备忘录，在上方写点什么吧",
                        "No memos yet. Write something above.",
                    )
                } else {
                    tr("没有匹配的备忘录", "No matching memos")
                })
        });

        let menu_overlay = self.menu.is_some().then(|| {
            div()
                .id("memo-menu-overlay")
                .absolute()
                .inset_0()
                .on_mouse_up(MouseButton::Left, {
                    cx.listener(|this, _, _, cx| {
                        this.menu = None;
                        cx.notify();
                    })
                })
                .into_any_element()
        });
        let menu_panel = self.menu_panel(cx);
        let composer = self.composer(window, cx);

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .font_family(tokens.typography.font_family.clone())
            .text_size(px(tokens.typography.font_size))
            .text_color(color(&t.text))
            .bg(color(&t.background))
            .child(header)
            .child(
                div()
                    .id("memo-list-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.list_scroll)
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .px(px(16.0))
                    .pb(px(16.0))
                    .children(undo)
                    .child(composer)
                    .children(rows)
                    .children(empty),
            )
            .children(menu_overlay)
            .children(menu_panel)
            .when_some(self.error.clone(), |page, error| {
                page.child(
                    div()
                        .absolute()
                        .left(px(16.0))
                        .right(px(16.0))
                        .bottom(px(12.0))
                        .text_size(px(11.0))
                        .text_color(color(&t.error))
                        .child(error),
                )
            })
    }
}

fn memo_input_colors(tokens: &DesignTokens, dark: bool) -> InputColors {
    let t = tokens.theme(dark);
    InputColors {
        background: transparent_black(),
        foreground: color(&t.text),
        placeholder: color(&t.text_muted),
        border: color(&t.border),
        selection: color(&t.tab_active),
        caret: color(&t.accent),
    }
}

fn panel(t: &crate::preview::ThemeTokens) -> gpui::Div {
    div()
        .absolute()
        .w(px(180.0))
        .py(px(6.0))
        .rounded(px(12.0))
        .bg(color(&t.surface))
        .border_1()
        .border_color(color(&t.border))
        .shadow_md()
        .flex()
        .flex_col()
}

fn menu_item(
    id: &'static str,
    label: &'static str,
    t: &crate::preview::ThemeTokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .mx(px(6.0))
        .h(px(34.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .flex()
        .items_center()
        .text_size(px(13.0))
        .cursor_pointer()
        .hover(|style| style.bg(color(&t.text).opacity(0.08)))
        .child(label)
}

/// Hashtags stored on the memo plus `#tag` tokens parsed from the body,
/// without the leading `#`, sorted for stable chip order.
fn tag_list(memo: &MemoRecord) -> Vec<String> {
    let mut tags: Vec<String> = memo
        .tags
        .iter()
        .map(|tag| tag.trim().trim_start_matches('#').trim().to_string())
        .filter(|tag| !tag.is_empty())
        .collect();
    for tag in hashtags_in(&memo.body) {
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    tags.sort();
    tags
}

fn memo_has_tag(memo: &MemoRecord, filter: &str) -> bool {
    tag_list(memo).iter().any(|tag| {
        tag == filter
            || tag
                .strip_prefix(filter)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn hashtags_in(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((_, ch)) = chars.next() {
        if ch != '#' {
            continue;
        }
        let mut tag = String::new();
        while let Some(&(_, next)) = chars.peek() {
            if next.is_alphanumeric() || matches!(next, '_' | '-' | '/') {
                tag.push(next);
                chars.next();
            } else {
                break;
            }
        }
        let tag = tag.trim_end_matches('/').to_string();
        if !tag.is_empty() && !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    tags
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

fn body_preview(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return tr("（空）", "(empty)").to_string();
    }
    let mut text: String = trimmed.chars().take(300).collect();
    if trimmed.chars().count() > 300 {
        text.push('…');
    }
    text
}

fn format_time(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|time| time.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}
