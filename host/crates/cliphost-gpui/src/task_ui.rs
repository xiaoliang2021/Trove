//! Task module page (M4-6): checkbox list styled after the personal-notes
//! page. The hamburger opens a sidebar with smart lists, lists, tags, quick
//! filters plus completed / abandoned / trash pages.

use std::{collections::{BTreeSet, HashMap}, sync::Arc, time::Duration};

use chrono::{Datelike, Local, NaiveDate, Timelike};
use cliphost_core::{
    host::HostState,
    i18n::tr,
    task::{TaskDraft, TaskListQuery, TaskPatch, TaskRecord, TaskStatus},
};
use gpui::{
    div, prelude::*, px, transparent_black, AnyElement, Context, Entity, FontWeight, Hsla,
    MouseButton, ScrollHandle, SharedString, Subscription, Task, Timer, Window,
};
use gpui_rsx::rsx;
use serde::{Deserialize, Serialize};

use crate::{
    crisp_svg::svg,
    input::InputColors,
    multiline::{MultilineEvent, MultilineInput},
    preview::{DesignTokens, ThemeTokens},
    view::color,
};

/// Built-in quick filters shown under the "过滤器" section.
#[derive(Clone, Copy, PartialEq, Eq)]
enum QuickFilter {
    Overdue,
    Today,
    HighPriority,
}

/// Current sidebar destination.
#[derive(Clone, PartialEq, Eq)]
enum Nav {
    Today,
    Week,
    Inbox,
    List(String),
    Tag(String),
    Filter(QuickFilter),
    Done,
    Cancelled,
    Trash,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    More,
}

/// Which inline picker is expanded under the composer card.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DuePicker {
    Date,
    Time,
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const SIDEBAR_WIDTH: f32 = 165.0;
const TASK_LISTS_FILE: &str = "TaskLists.json";
/// Built-in icons offered when creating a new list.
const LIST_ICON_CHOICES: [&str; 12] = [
    "⏰", "💼", "🏠", "📘", "📋", "📝", "⭐", "🎯", "🚀", "💡", "🍀", "🔥",
];
/// Custom icons are stored as `img:<path>` so the same config field still
/// carries plain emoji for existing lists.
const LIST_ICON_IMAGE_PREFIX: &str = "img:";

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct TaskListDef {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) icon: String,
}

#[derive(Serialize, Deserialize, Default)]
struct TaskListsFile {
    #[serde(default)]
    lists: Vec<TaskListDef>,
}

fn default_lists() -> Vec<TaskListDef> {
    [
        ("工作打卡", "⏰"),
        ("工作任务", "💼"),
        ("个人备忘", "🏠"),
        ("学习安排", "📘"),
    ]
    .into_iter()
    .map(|(name, icon)| TaskListDef {
        name: name.to_string(),
        icon: icon.to_string(),
    })
    .collect()
}

struct UndoState {
    token: String,
    label: String,
    generation: u64,
}

pub struct TaskUi {
    host: Arc<HostState>,
    tokens: DesignTokens,
    dark: bool,
    query: String,
    nav: Nav,
    sidebar_open: bool,
    menu: Option<Menu>,
    items: Vec<TaskRecord>,
    selected: Option<String>,
    error: Option<String>,
    undo: Option<UndoState>,
    undo_generation: u64,
    undo_task: Option<Task<()>>,
    list_scroll: ScrollHandle,
    lists: Vec<TaskListDef>,
    composer: Entity<MultilineInput>,
    composing: bool,
    editing: Option<String>,
    due_picker: Option<DuePicker>,
    due_date: Option<NaiveDate>,
    due_hour: u32,
    due_minute: u32,
    /// First day of the month shown by the calendar picker.
    due_month: NaiveDate,
    list_input: Entity<MultilineInput>,
    list_creating: bool,
    /// Icon chosen for the list being created (emoji or `img:<path>`).
    list_icon: String,
    /// Decoded custom list icons, keyed by file path. `None` while loading.
    icon_images: HashMap<String, Option<Arc<gpui::Image>>>,
    _subscriptions: Vec<Subscription>,
}

impl TaskUi {
    pub fn new(
        host: Arc<HostState>,
        tokens: DesignTokens,
        dark: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let colors = task_input_colors(&tokens, dark);
        let composer = cx.new(|cx| {
            let mut input = MultilineInput::new(window, cx);
            input.set_colors(colors, cx);
            input.set_metrics(36.0, 15.0, 0.0, cx);
            input.set_submit_on_enter(true, cx);
            input.set_placeholder(
                tr("输入任务内容，按 Enter 保存", "Add a task and press Enter"),
                cx,
            );
            input
        });
        let list_input = cx.new(|cx| {
            let mut input = MultilineInput::new(window, cx);
            input.set_colors(colors, cx);
            input.set_metrics(30.0, 13.0, 0.0, cx);
            input.set_submit_on_enter(true, cx);
            input.set_placeholder(tr("新清单名称，按 Enter 保存", "New list name, Enter to save"), cx);
            input
        });
        let composer_subscription =
            cx.subscribe_in(&composer, window, |this, _, event, window, cx| match event {
                MultilineEvent::Submit => this.save_task(window, cx),
                MultilineEvent::Escape => this.cancel_compose(window, cx),
                MultilineEvent::Changed(_) => cx.notify(),
                MultilineEvent::Save | MultilineEvent::PasteRequested(_) => {}
            });
        let list_subscription =
            cx.subscribe_in(&list_input, window, |this, _, event, window, cx| match event {
                MultilineEvent::Submit => this.create_list(window, cx),
                MultilineEvent::Escape => this.cancel_new_list(window, cx),
                MultilineEvent::Changed(_) => cx.notify(),
                MultilineEvent::Save | MultilineEvent::PasteRequested(_) => {}
            });
        let lists = load_lists(&host);
        let mut ui = Self {
            host,
            tokens,
            dark,
            query: String::new(),
            nav: Nav::Inbox,
            sidebar_open: false,
            menu: None,
            items: Vec::new(),
            selected: None,
            error: None,
            undo: None,
            undo_generation: 0,
            undo_task: None,
            list_scroll: ScrollHandle::new(),
            lists,
            composer,
            composing: false,
            editing: None,
            due_picker: None,
            due_date: None,
            due_hour: 9,
            due_minute: 0,
            due_month: month_start(Local::now().date_naive()),
            list_input,
            list_creating: false,
            list_icon: "📋".into(),
            icon_images: HashMap::new(),
            _subscriptions: vec![composer_subscription, list_subscription],
        };
        ui.refresh(cx);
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
        let colors = task_input_colors(&self.tokens, dark);
        self.composer
            .update(cx, |input, cx| input.set_colors(colors, cx));
        self.list_input
            .update(cx, |input, cx| input.set_colors(colors, cx));
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = TaskListQuery {
            status: None,
            due_before: None,
            // Deleted rows are needed for the trash page; they are filtered out
            // everywhere else by `matches`.
            include_deleted: true,
            tag: None,
            limit: 500,
            offset: 0,
        };
        match self.host.task_list(query) {
            Ok(value) => {
                self.items = value
                    .get("items")
                    .cloned()
                    .and_then(|items| serde_json::from_value::<Vec<TaskRecord>>(items).ok())
                    .unwrap_or_default();
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
        if self.merge_task_lists() {
            self.persist_lists();
        }
        self.ensure_selection();
        cx.notify();
    }

    /// Lists are stored in the UI config; tasks created elsewhere may mention a
    /// list that is not registered yet, so surface those names too.
    fn merge_task_lists(&mut self) -> bool {
        let mut discovered: Vec<String> = Vec::new();
        for task in &self.items {
            // A deleted list must not come back through a trashed task that
            // still carries its old list name.
            if task.deleted_at.is_some() {
                continue;
            }
            if let Some(name) = task_list_name(task) {
                if !discovered.contains(&name) {
                    discovered.push(name);
                }
            }
        }
        let mut changed = false;
        for name in discovered {
            if !self.lists.iter().any(|list| list.name == name) {
                self.lists.push(TaskListDef {
                    name,
                    icon: "📋".into(),
                });
                changed = true;
            }
        }
        changed
    }

    fn persist_lists(&self) {
        let path = self.host.data_root().join("Configs").join(TASK_LISTS_FILE);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = TaskListsFile {
            lists: self.lists.clone(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&file) {
            let _ = std::fs::write(path, bytes);
        }
    }

    pub fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query;
        self.ensure_selection();
        cx.notify();
    }

    fn matches(&self, task: &TaskRecord) -> bool {
        let needle = self.query.trim().to_lowercase();
        if !needle.is_empty()
            && !task.title.to_lowercase().contains(&needle)
            && !task.notes.to_lowercase().contains(&needle)
        {
            return false;
        }
        if self.nav == Nav::Trash {
            return task.deleted_at.is_some();
        }
        if task.deleted_at.is_some() {
            return false;
        }
        self.in_nav(task, &self.nav)
    }

    fn in_nav(&self, task: &TaskRecord, nav: &Nav) -> bool {
        let open = task.status == TaskStatus::Open;
        let start_today = local_day_start(0);
        match nav {
            Nav::Today => open && created_in_range(task, start_today, start_today + DAY_MS),
            Nav::Week => open && created_in_range(task, start_today, start_today + 7 * DAY_MS),
            Nav::Inbox => open && task_list_name(task).is_none(),
            Nav::List(name) => {
                open && task_list_name(task).as_deref() == Some(name.as_str())
            }
            Nav::Tag(tag) => open && task.tags.iter().any(|value| value == tag),
            Nav::Filter(QuickFilter::Overdue) => open && is_overdue(task),
            Nav::Filter(QuickFilter::Today) => {
                open && due_in_range(task, start_today, start_today + DAY_MS)
            }
            Nav::Filter(QuickFilter::HighPriority) => open && task.priority >= 2,
            Nav::Done => task.status == TaskStatus::Done,
            Nav::Cancelled => task.status == TaskStatus::Cancelled,
            Nav::Trash => task.deleted_at.is_some(),
        }
    }

    fn tags(&self) -> Vec<String> {
        let mut tags = BTreeSet::new();
        for task in &self.items {
            if task.deleted_at.is_some() {
                continue;
            }
            for tag in &task.tags {
                let tag = tag.trim();
                if !tag.is_empty() {
                    tags.insert(tag.to_string());
                }
            }
        }
        tags.into_iter().collect()
    }

    fn visible(&self) -> Vec<&TaskRecord> {
        let mut visible: Vec<&TaskRecord> =
            self.items.iter().filter(|task| self.matches(task)).collect();
        visible.sort_by(|a, b| {
            let a_done = a.status == TaskStatus::Done || a.status == TaskStatus::Cancelled;
            let b_done = b.status == TaskStatus::Done || b.status == TaskStatus::Cancelled;
            a_done.cmp(&b_done).then_with(|| {
                let a_due = a.due_at.unwrap_or(i64::MAX);
                let b_due = b.due_at.unwrap_or(i64::MAX);
                a_due
                    .cmp(&b_due)
                    .then_with(|| b.updated_at.cmp(&a.updated_at))
            })
        });
        visible
    }

    fn ensure_selection(&mut self) {
        let visible = self.visible();
        if self
            .selected
            .as_ref()
            .is_some_and(|id| visible.iter().any(|task| &task.id == id))
        {
            return;
        }
        self.selected = visible.first().map(|task| task.id.clone());
    }

    fn select_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        self.nav = nav;
        self.menu = None;
        self.ensure_selection();
        cx.notify();
    }

    fn toggle_done(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(task) = self.items.iter().find(|task| task.id == id) else {
            return;
        };
        if task.deleted_at.is_some() {
            return;
        }
        let done = task.status == TaskStatus::Done;
        let result = if done {
            self.host.task_reopen(&id)
        } else {
            self.host.task_complete(&id)
        };
        match result {
            Ok(_) => self.refresh(cx),
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    fn restore_task(&mut self, id: String, cx: &mut Context<Self>) {
        match self.host.task_restore(&id) {
            Ok(_) => self.refresh(cx),
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    fn start_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composing = true;
        self.editing = None;
        self.menu = None;
        self.error = None;
        self.composer.update(cx, |input, cx| {
            input.set_text(String::new(), window, cx);
            input.set_placeholder(
                tr("输入任务内容，按 Enter 保存", "Add a task and press Enter"),
                cx,
            );
        });
        self.reset_due();
        self.list_scroll
            .set_offset(gpui::point(px(0.0), px(0.0)));
        let handle = self.composer.read(cx).focus_handle();
        window.focus(&handle);
        cx.notify();
    }

    fn start_edit(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.items.iter().find(|task| task.id == id).cloned() else {
            return;
        };
        if task.deleted_at.is_some() {
            return;
        }
        self.composing = true;
        self.editing = Some(task.id);
        self.selected = Some(id);
        self.menu = None;
        self.error = None;
        self.composer.update(cx, |input, cx| {
            input.set_text(task.title, window, cx);
            input.set_placeholder(
                tr("编辑任务内容，按 Enter 保存", "Edit task and press Enter"),
                cx,
            );
        });
        self.set_due_from(task.due_at);
        self.list_scroll
            .set_offset(gpui::point(px(0.0), px(0.0)));
        let handle = self.composer.read(cx).focus_handle();
        window.focus(&handle);
        cx.notify();
    }

    fn cancel_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composing = false;
        self.editing = None;
        self.composer
            .update(cx, |input, cx| input.set_text(String::new(), window, cx));
        self.reset_due();
        cx.notify();
    }

    /// Clear the due picker selection and collapse any open popover.
    fn reset_due(&mut self) {
        self.due_picker = None;
        self.due_date = None;
        self.due_hour = 9;
        self.due_minute = 0;
        self.due_month = month_start(Local::now().date_naive());
    }

    /// Load an existing due timestamp into the picker state.
    fn set_due_from(&mut self, due_at: Option<i64>) {
        self.due_picker = None;
        match due_at.and_then(chrono::DateTime::from_timestamp_millis) {
            Some(due) => {
                let due = due.with_timezone(&Local);
                self.due_date = Some(due.date_naive());
                self.due_hour = due.hour();
                self.due_minute = due.minute();
                self.due_month = month_start(due.date_naive());
            }
            None => {
                self.due_date = None;
                self.due_hour = 9;
                self.due_minute = 0;
                self.due_month = month_start(Local::now().date_naive());
            }
        }
    }

    fn has_due(&self) -> bool {
        self.due_date.is_some()
    }

    /// Convert the picker selection into the stored due timestamp. A date alone
    /// defaults to the chosen hour/minute, which starts at 09:00.
    fn due_at_millis(&self) -> Result<Option<i64>, String> {
        let Some(date) = self.due_date else {
            return Ok(None);
        };
        let naive = date
            .and_hms_opt(self.due_hour.min(23), self.due_minute.min(59), 0)
            .ok_or_else(|| tr("无效的截止时间", "Invalid due time").to_string())?;
        let due = naive
            .and_local_timezone(Local)
            .earliest()
            .ok_or_else(|| tr("无效的截止时间", "Invalid due time").to_string())?;
        Ok(Some(due.timestamp_millis()))
    }

    fn save_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.composer.read(cx).text().trim().to_string();
        let editing = self.editing.clone();
        if editing.is_none() && title.is_empty() {
            self.error = Some(tr("请输入任务内容", "Enter task text").to_string());
            let handle = self.composer.read(cx).focus_handle();
            window.focus(&handle);
            cx.notify();
            return;
        }
        let due_at = match self.due_at_millis() {
            Ok(due_at) => due_at,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return;
            }
        };

        if let Some(id) = editing {
            let Some(task) = self.items.iter().find(|task| task.id == id).cloned() else {
                self.error = Some(tr("任务不存在", "Task not found").to_string());
                cx.notify();
                return;
            };
            let patch = TaskPatch {
                title: Some(title),
                due_at,
                clear_due_at: due_at.is_none(),
                ..TaskPatch::default()
            };
            match self.host.task_update(&id, Some(&task.revision), &patch) {
                Ok(_) => {
                    self.composing = false;
                    self.editing = None;
                    self.menu = None;
                    self.error = None;
                    self.composer
                        .update(cx, |input, cx| input.set_text(String::new(), window, cx));
                    self.reset_due();
                    self.refresh(cx);
                }
                Err(error) => {
                    self.error = Some(error);
                    cx.notify();
                }
            }
            return;
        }

        // Creating from a list files the new task into that list.
        let extra_json = match &self.nav {
            Nav::List(name) => Some(serde_json::json!({ "list": name }).to_string()),
            _ => None,
        };
        let in_list_or_inbox = matches!(&self.nav, Nav::Inbox | Nav::List(_));
        match self.host.task_create(TaskDraft {
            title,
            due_at,
            extra_json,
            ..TaskDraft::default()
        }) {
            Ok(_) => {
                self.composing = false;
                self.menu = None;
                self.error = None;
                if !in_list_or_inbox {
                    self.nav = Nav::Inbox;
                }
                self.composer
                    .update(cx, |input, cx| input.set_text(String::new(), window, cx));
                self.reset_due();
                self.refresh(cx);
            }
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    fn toggle_new_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list_creating = !self.list_creating;
        if self.list_creating {
            self.list_icon = "📋".into();
            self.list_input
                .update(cx, |input, cx| input.set_text(String::new(), window, cx));
            let handle = self.list_input.read(cx).focus_handle();
            window.focus(&handle);
        }
        cx.notify();
    }

    fn cancel_new_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list_creating = false;
        self.list_icon = "📋".into();
        self.list_input
            .update(cx, |input, cx| input.set_text(String::new(), window, cx));
        cx.notify();
    }

    /// Opens the native file dialog for a custom list icon.
    fn pick_list_icon(&mut self, cx: &mut Context<Self>) {
        if !self.list_creating {
            return;
        }
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let pick = cx
                .background_executor()
                .spawn(async move { crate::native_dialog::run_blocking(|| host.pick_files(&serde_json::json!({}))) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match pick {
                    Ok(pick) if pick["cancelled"].as_bool() != Some(true) => {
                        if let Some(path) = pick["paths"]
                            .as_array()
                            .and_then(|paths| paths.first())
                            .and_then(|path| path.as_str())
                        {
                            let ext = std::path::Path::new(path)
                                .extension()
                                .and_then(|ext| ext.to_str())
                                .unwrap_or("")
                                .to_ascii_lowercase();
                            if ["png", "jpg", "jpeg", "gif", "bmp", "webp", "ico"]
                                .contains(&ext.as_str())
                            {
                                this.list_icon = format!("{LIST_ICON_IMAGE_PREFIX}{path}");
                            } else {
                                this.error =
                                    Some(tr("请选择图片文件", "Please pick an image file").into());
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn create_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.list_input.read(cx).text().trim().to_string();
        let icon = self.list_icon.clone();
        self.list_creating = false;
        self.list_icon = "📋".into();
        self.list_input
            .update(cx, |input, cx| input.set_text(String::new(), window, cx));
        if name.is_empty() {
            cx.notify();
            return;
        }
        if !self.lists.iter().any(|list| list.name == name) {
            self.lists.push(TaskListDef {
                name: name.clone(),
                icon,
            });
            self.persist_lists();
        }
        self.nav = Nav::List(name);
        self.menu = None;
        self.ensure_selection();
        cx.notify();
    }

    /// Drops a list from the config. Its tasks stay, but their list tag is
    /// cleared (back to the inbox) so a refresh cannot re-discover the list.
    fn delete_list(&mut self, name: String, cx: &mut Context<Self>) {
        let before = self.lists.len();
        self.lists.retain(|list| list.name != name);
        if self.lists.len() == before {
            return;
        }
        self.persist_lists();
        let affected: Vec<(String, String)> = self
            .items
            .iter()
            .filter(|task| {
                task.deleted_at.is_none()
                    && task_list_name(task).as_deref() == Some(name.as_str())
            })
            .map(|task| (task.id.clone(), task.revision.clone()))
            .collect();
        for (id, revision) in affected {
            let patch = TaskPatch {
                extra_json: Some("{}".to_string()),
                ..TaskPatch::default()
            };
            if let Err(error) = self.host.task_update(&id, Some(&revision), &patch) {
                self.error = Some(error);
            }
        }
        if self.nav == Nav::List(name) {
            self.nav = Nav::Inbox;
        }
        self.refresh(cx);
    }

    fn delete(&mut self, id: String, cx: &mut Context<Self>) {
        match self.host.task_delete(&id) {
            Ok(value) => {
                if let Some(token) = value["undoToken"].as_str() {
                    self.undo_generation = self.undo_generation.wrapping_add(1);
                    let generation = self.undo_generation;
                    self.undo = Some(UndoState {
                        token: token.to_string(),
                        label: tr("已删除任务", "Task deleted").to_string(),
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

    fn row(&self, task: &TaskRecord, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens.theme(self.dark);
        let selected = self.selected.as_deref() == Some(task.id.as_str());
        let id = task.id.clone();
        let select_id = id.clone();
        let toggle_id = id.clone();
        let restore_id = id.clone();
        let done = task.status == TaskStatus::Done;
        let trash = self.nav == Nav::Trash && task.deleted_at.is_some();
        let title = if task.title.trim().is_empty() {
            tr("未命名任务", "Untitled task").to_string()
        } else {
            task.title.clone()
        };
        let due_label = task
            .due_at
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|due| due.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string());
        let overdue = is_overdue(task);
        let mut row = rsx! {
            <div id={SharedString::from(format!("task-row-{id}"))} flex items_center
                gap={px(14.0)} h={px(56.0)} px={px(16.0)} rounded={px(10.0)} cursor_pointer />
        };
        row = row
            .when(selected, |row| row.bg(color(&t.text).opacity(0.05)))
            .when(!selected, |row| {
                row.hover(|style| style.bg(color(&t.text).opacity(0.03)))
            });
        if trash {
            row = row.child(
                div()
                    .id(SharedString::from(format!("task-restore-{restore_id}")))
                    .flex_none()
                    .size(px(22.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_color(color(&t.accent))
                    .hover(|style| style.bg(color(&t.text).opacity(0.06)))
                    .child(self.icon("refresh", 15.0, color(&t.accent)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.restore_task(restore_id.clone(), cx)
                    })),
            );
        } else {
            row = row.child(
                div()
                    .id(SharedString::from(format!("task-check-{toggle_id}")))
                    .flex_none()
                    .size(px(22.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .border_2()
                    .border_color(color(if done { &t.accent } else { &t.border }))
                    .when(done, |checkbox| {
                        checkbox
                            .bg(color(&t.accent))
                            .child(self.icon("check", 14.0, color(&t.surface)))
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_done(toggle_id.clone(), cx)
                    })),
            );
        }
        row.child(
            div()
                .flex_1()
                .min_w_0()
                .text_ellipsis()
                .text_size(px(16.0))
                .font_weight(if done {
                    FontWeight::NORMAL
                } else {
                    FontWeight::MEDIUM
                })
                .when(done || trash, |title| title.text_color(color(&t.text_muted)))
                .child(title),
        )
        .when_some(due_label, |row, due| {
            row.child(
                div()
                    .flex_none()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .text_size(px(12.0))
                    .text_color(color(if overdue { &t.error } else { &t.text_muted }))
                    .when(overdue, |due| due.bg(color(&t.error).opacity(0.08)))
                    .child(due),
            )
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            this.start_edit(select_id.clone(), window, cx)
        }))
        .into_any_element()
    }

    fn sidebar_icon(&self, key: &str, tint: Hsla) -> AnyElement {
        self.icon(key, 18.0, tint)
    }

    /// Renders a list icon: an emoji by default, or a custom image.
    fn list_icon_element(
        &mut self,
        value: &str,
        size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(path) = value.strip_prefix(LIST_ICON_IMAGE_PREFIX) {
            if let Some(image) = self.icon_image(path, cx) {
                return gpui::img(gpui::ImageSource::Image(image))
                    .size(px(size))
                    .rounded(px(4.0))
                    .object_fit(gpui::ObjectFit::Cover)
                    .flex_none()
                    .into_any_element();
            }
            return div()
                .size(px(size))
                .rounded(px(4.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .bg(color(&self.tokens.theme(self.dark).text).opacity(0.06))
                .into_any_element();
        }
        div()
            .w(px(size))
            .h(px(size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .font_family("Segoe UI Emoji")
            .text_size(px(size * 0.85))
            .child(value.to_string())
            .into_any_element()
    }

    /// Decodes a custom icon file off the UI thread and caches it.
    fn icon_image(&mut self, path: &str, cx: &mut Context<Self>) -> Option<Arc<gpui::Image>> {
        if let Some(slot) = self.icon_images.get(path) {
            return slot.clone();
        }
        self.icon_images.insert(path.to_string(), None);
        let source = path.to_string();
        let read_path = source.clone();
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let bytes = std::fs::read(&read_path).map_err(|error| error.to_string())?;
                    crate::native_content::list_image(bytes)
                        .ok_or_else(|| "Unsupported image".to_owned())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(content) = loaded {
                    this.icon_images
                        .insert(source, Some(content.image.clone()));
                }
                cx.notify();
            });
        })
        .detach();
        None
    }

    /// Header icon and title follow the selected sidebar destination.
    fn nav_presentation(&self) -> (&str, String) {
        match &self.nav {
            Nav::Today => ("📅", tr("今天", "Today").to_string()),
            Nav::Week => ("🗓️", tr("最近7天", "Last 7 days").to_string()),
            Nav::Inbox => ("📥", tr("收集箱", "Inbox").to_string()),
            Nav::List(name) => {
                let icon = self
                    .lists
                    .iter()
                    .find(|list| &list.name == name)
                    .map(|list| list.icon.as_str())
                    .unwrap_or("📋");
                (icon, name.clone())
            }
            Nav::Tag(tag) => ("🏷️", format!("# {tag}")),
            Nav::Filter(QuickFilter::Overdue) => ("⚠️", tr("已逾期", "Overdue").to_string()),
            Nav::Filter(QuickFilter::Today) => ("📅", tr("今天到期", "Due today").to_string()),
            Nav::Filter(QuickFilter::HighPriority) => {
                ("🚩", tr("高优先级", "High priority").to_string())
            }
            Nav::Done => ("✅", tr("已完成", "Completed").to_string()),
            Nav::Cancelled => ("🚫", tr("已放弃", "Abandoned").to_string()),
            Nav::Trash => ("🗑️", tr("垃圾桶", "Trash").to_string()),
        }
    }

    fn composer_card(&self, t: &ThemeTokens, cx: &mut Context<Self>) -> AnyElement {
        let has_text = !self.composer.read(cx).text().trim().is_empty();
        let can_save = has_text || self.has_due() || self.editing.is_some();
        let date_label = self
            .due_date
            .map(|date| date.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| tr("选择日期", "Pick date").to_string());
        let time_label = if self.due_date.is_some() {
            format!("{:02}:{:02}", self.due_hour, self.due_minute)
        } else {
            "--:--".to_string()
        };
        let date_open = self.due_picker == Some(DuePicker::Date);
        let time_open = self.due_picker == Some(DuePicker::Time);
        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(12.0))
            .rounded(px(12.0))
            .bg(color(&t.surface))
            .border_1()
            .border_color(color(&t.border))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.composer.clone()),
                    )
                    .child(
                        div()
                            .id("task-composer-save")
                            .size(px(32.0))
                            .flex_none()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .when(can_save, |button| button.bg(color(&t.accent)))
                            .when(!can_save, |button| button.bg(color(&t.secondary)))
                            .child(self.icon(
                                if self.editing.is_some() { "check" } else { "arrow-up" },
                                16.0,
                                color(if can_save { &t.surface } else { &t.text_secondary }),
                            ))
                            .on_click(cx.listener(|this, _, window, cx| this.save_task(window, cx))),
                    )
                    .child(
                        div()
                            .id("task-composer-cancel")
                            .size(px(26.0))
                            .flex_none()
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(15.0))
                            .text_color(color(&t.text_muted))
                            .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                            .child("×")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_compose(window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_end()
                    .gap(px(10.0))
                    .child(
                        div()
                            .w(px(150.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(color(&t.text_muted))
                                    .child(tr("截止日期", "Due date")),
                            )
                            .child(
                                div()
                                    .id("task-due-date")
                                    .h(px(34.0))
                                    .px(px(8.0))
                                    .rounded(px(7.0))
                                    .border_1()
                                    .border_color(color(if date_open { &t.accent } else { &t.border }))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(color(&t.text).opacity(0.04)))
                                    .when(self.due_date.is_none(), |field| {
                                        field.text_color(color(&t.text_muted))
                                    })
                                    .child(div().flex_1().min_w_0().text_ellipsis().child(date_label))
                                    .child(self.icon("chevron-down", 12.0, color(&t.text_muted)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.due_picker = if this.due_picker == Some(DuePicker::Date) {
                                            None
                                        } else {
                                            this.list_scroll
                                                .set_offset(gpui::point(px(0.0), px(0.0)));
                                            Some(DuePicker::Date)
                                        };
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .w(px(100.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(color(&t.text_muted))
                                    .child(tr("截止时间", "Due time")),
                            )
                            .child(
                                div()
                                    .id("task-due-time")
                                    .h(px(34.0))
                                    .px(px(8.0))
                                    .rounded(px(7.0))
                                    .border_1()
                                    .border_color(color(if time_open { &t.accent } else { &t.border }))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(color(&t.text).opacity(0.04)))
                                    .when(self.due_date.is_none(), |field| {
                                        field.text_color(color(&t.text_muted))
                                    })
                                    .child(div().flex_1().min_w_0().text_ellipsis().child(time_label))
                                    .child(self.icon("chevron-down", 12.0, color(&t.text_muted)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.due_picker = if this.due_picker == Some(DuePicker::Time) {
                                            None
                                        } else {
                                            this.list_scroll
                                                .set_offset(gpui::point(px(0.0), px(0.0)));
                                            Some(DuePicker::Time)
                                        };
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .pb(px(9.0))
                            .text_size(px(11.0))
                            .text_color(color(&t.text_muted))
                            .child(tr("可留空", "Optional")),
                    ),
            )
            .when_some(self.due_picker, |card, _| {
                card.child(self.due_picker_panel(t, cx))
            })
            .into_any_element()
    }

    fn due_picker_panel(&self, t: &ThemeTokens, cx: &mut Context<Self>) -> AnyElement {
        let panel = div()
            .w_full()
            .p(px(10.0))
            .rounded(px(10.0))
            .bg(color(&t.secondary))
            .border_1()
            .border_color(color(&t.border))
            .flex()
            .flex_col()
            .gap(px(8.0));
        let body = match self.due_picker {
            Some(DuePicker::Time) => self.due_time_panel(t, cx),
            _ => self.due_date_panel(t, cx),
        };
        panel.child(body).into_any_element()
    }

    fn due_date_panel(&self, t: &ThemeTokens, cx: &mut Context<Self>) -> AnyElement {
        let month = self.due_month;
        let english = cliphost_core::i18n::is_english();
        let title = if english {
            format!("{} {}", english_month_name(month.month()), month.year())
        } else {
            format!("{}年{}月", month.year(), month.month())
        };
        let prev = shift_month(month, -1);
        let next = shift_month(month, 1);
        let nav_button = |id: &'static str, icon: &'static str, target: NaiveDate| {
            div()
                .id(id)
                .size(px(24.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                .child(self.icon(icon, 12.0, color(&t.text_muted)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.due_month = target;
                    cx.notify();
                }))
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(nav_button("task-due-prev", "chevron-left", prev))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(nav_button("task-due-next", "chevron-right", next));

        let weekdays = if english {
            ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
        } else {
            ["一", "二", "三", "四", "五", "六", "日"]
        };
        let weekday_row = div().flex().w(px(236.0)).gap(px(2.0)).children(weekdays.into_iter().map(|label| {
            div()
                .w(px(32.0))
                .h(px(22.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .text_color(color(&t.text_muted))
                .child(label)
        }));

        let today = Local::now().date_naive();
        let offset = month.weekday().num_days_from_monday() as i64;
        let days = days_in_month(month.year(), month.month()) as i64;
        let cell_count = ((offset + days + 6) / 7) * 7;
        let mut cells: Vec<AnyElement> = Vec::with_capacity(cell_count as usize);
        for index in 0..cell_count {
            let day = index - offset + 1;
            let Some(date) = (day >= 1 && day <= days).then(|| month.with_day(day as u32)).flatten()
            else {
                cells.push(div().w(px(32.0)).h(px(30.0)).into_any_element());
                continue;
            };
            let selected = self.due_date == Some(date);
            let is_today = date == today;
            cells.push(
                div()
                    .id(SharedString::from(format!("task-due-day-{day}")))
                    .w(px(32.0))
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .text_size(px(12.0))
                    .cursor_pointer()
                    .when(selected, |cell| {
                        cell.bg(color(&t.accent)).text_color(color(&t.surface))
                    })
                    .when(!selected, |cell| {
                        cell.hover(|style| style.bg(color(&t.text).opacity(0.08)))
                    })
                    .when(is_today && !selected, |cell| {
                        cell.text_color(color(&t.accent))
                            .border_1()
                            .border_color(color(&t.accent))
                    })
                    .child(day.to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.due_date = Some(date);
                        this.due_month = month_start(date);
                        this.due_picker = None;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        let grid = div()
            .flex()
            .flex_wrap()
            .w(px(236.0))
            .gap(px(2.0))
            .children(cells);

        let footer = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                self.picker_text_button("task-due-today", tr("今天", "Today"), t)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let today = Local::now().date_naive();
                        this.due_date = Some(today);
                        this.due_month = month_start(today);
                        this.due_picker = None;
                        cx.notify();
                    })),
            )
            .when(self.due_date.is_some(), |row| {
                row.child(
                    self.picker_text_button("task-due-clear", tr("清除", "Clear"), t)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.due_date = None;
                            this.due_picker = None;
                            cx.notify();
                        })),
                )
            })
            .child(div().flex_1())
            .child(
                self.picker_text_button("task-due-done", tr("完成", "Done"), t)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.due_picker = None;
                        cx.notify();
                    })),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(header)
            .child(weekday_row)
            .child(grid)
            .child(footer)
            .into_any_element()
    }

    fn due_time_panel(&self, t: &ThemeTokens, cx: &mut Context<Self>) -> AnyElement {
        let date_row = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_ellipsis()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(match self.due_date {
                        Some(date) => date.format("%Y-%m-%d").to_string(),
                        None => tr("先选择日期", "Pick a date first").to_string(),
                    }),
            )
            .child(
                self.picker_text_button("task-due-time-close", tr("完成", "Done"), t)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.due_picker = None;
                        cx.notify();
                    })),
            );

        let selected_hour = self.due_hour;
        let hours = div()
            .flex()
            .flex_wrap()
            .w(px(236.0))
            .gap(px(2.0))
            .children((0..24u32).map(|hour| {
                let selected = selected_hour == hour;
                div()
                    .id(SharedString::from(format!("task-due-hour-{hour}")))
                    .w(px(36.0))
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .text_size(px(12.0))
                    .cursor_pointer()
                    .when(selected, |cell| {
                        cell.bg(color(&t.accent)).text_color(color(&t.surface))
                    })
                    .when(!selected, |cell| {
                        cell.hover(|style| style.bg(color(&t.text).opacity(0.08)))
                    })
                    .child(format!("{hour:02}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.due_hour = hour;
                        this.ensure_due_date();
                        cx.notify();
                    }))
            }));

        let selected_minute = self.due_minute;
        let minutes = div()
            .flex()
            .flex_wrap()
            .w(px(236.0))
            .gap(px(2.0))
            .children((0..60u32).step_by(5).map(|minute| {
                let selected = selected_minute == minute;
                div()
                    .id(SharedString::from(format!("task-due-minute-{minute}")))
                    .w(px(36.0))
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .text_size(px(12.0))
                    .cursor_pointer()
                    .when(selected, |cell| {
                        cell.bg(color(&t.accent)).text_color(color(&t.surface))
                    })
                    .when(!selected, |cell| {
                        cell.hover(|style| style.bg(color(&t.text).opacity(0.08)))
                    })
                    .child(format!("{minute:02}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.due_minute = minute;
                        this.ensure_due_date();
                        cx.notify();
                    }))
            }));

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(date_row)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(color(&t.text_muted))
                    .child(tr("小时", "Hour")),
            )
            .child(hours)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(color(&t.text_muted))
                    .child(tr("分钟", "Minute")),
            )
            .child(minutes)
            .into_any_element()
    }

    fn picker_text_button(
        &self,
        id: &'static str,
        label: &'static str,
        t: &ThemeTokens,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .h(px(24.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_size(px(12.0))
            .text_color(color(&t.text_secondary))
            .hover(|style| style.bg(color(&t.text).opacity(0.08)))
            .child(label)
    }

    /// Selecting a time before a date defaults the due date to today.
    fn ensure_due_date(&mut self) {
        if self.due_date.is_none() {
            let today = Local::now().date_naive();
            self.due_date = Some(today);
            self.due_month = month_start(today);
        }
    }

    fn render_sidebar(&mut self, t: &ThemeTokens, cx: &mut Context<Self>) -> AnyElement {
        let tags = self.tags();
        let mut children: Vec<AnyElement> = Vec::new();

        for (nav, id, label, icon) in [
            (Nav::Today, "task-nav-today", tr("今天", "Today"), "task"),
            (
                Nav::Week,
                "task-nav-week",
                tr("最近7天", "Last 7 days"),
                "refresh",
            ),
            (Nav::Inbox, "task-nav-inbox", tr("收集箱", "Inbox"), "list"),
        ] {
            let active = self.nav == nav;
            children.push(
                sidebar_row(SharedString::from(id), label, Some(self.sidebar_icon(icon, color(&t.text_secondary))), t, active)
                    .on_click(cx.listener(move |this, _, _, cx| this.select_nav(nav.clone(), cx)))
                    .into_any_element(),
            );
        }

        children.push(sidebar_divider(t));
        let list_add = div()
            .id("task-list-add")
            .size(px(22.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(self.list_creating, |button| {
                button.bg(color(&t.text).opacity(0.07))
            })
            .hover(|style| style.bg(color(&t.text).opacity(0.09)))
            .child(self.icon("plus", 14.0, color(&t.text_muted)))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_new_list(window, cx)));
        children.push(sidebar_section_header(
            tr("清单", "Lists"),
            t,
            Some(list_add.into_any_element()),
        ));

        if self.list_creating {
            let selected_icon = self.list_icon.clone();
            let mut picker = div().flex().flex_wrap().gap(px(2.0)).px(px(6.0)).pb(px(5.0));
            for (index, emoji) in LIST_ICON_CHOICES.iter().enumerate() {
                let selected = selected_icon == *emoji;
                let value = emoji.to_string();
                picker = picker.child(
                    div()
                        .id(SharedString::from(format!("task-list-icon-{index}")))
                        .size(px(24.0))
                        .rounded(px(5.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .when(selected, |item| item.bg(color(&t.accent).opacity(0.16)))
                        .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                        .font_family("Segoe UI Emoji")
                        .text_size(px(14.0))
                        .child(*emoji)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.list_icon = value.clone();
                            cx.notify();
                        })),
                );
            }
            let custom_selected = selected_icon.starts_with(LIST_ICON_IMAGE_PREFIX);
            picker = picker.child(
                div()
                    .id("task-list-icon-upload")
                    .size(px(24.0))
                    .rounded(px(5.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(custom_selected, |item| item.bg(color(&t.accent).opacity(0.16)))
                    .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                    .child(if custom_selected {
                        self.list_icon_element(&selected_icon, 16.0, cx)
                    } else {
                        self.sidebar_icon("image", color(&t.text_muted))
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.pick_list_icon(cx))),
            );
            children.push(
                div()
                    .mx(px(6.0))
                    .my(px(2.0))
                    .rounded(px(8.0))
                    .flex()
                    .flex_col()
                    .bg(color(&t.surface))
                    .border_1()
                    .border_color(color(&t.accent))
                    .child(
                        div()
                            .h(px(34.0))
                            .px(px(6.0))
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(div().flex_1().min_w_0().child(self.list_input.clone()))
                            .child(
                                div()
                                    .id("task-list-confirm")
                                    .size(px(24.0))
                                    .rounded(px(6.0))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                                    .child(self.icon("level-up", 15.0, color(&t.accent)))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.create_list(window, cx)
                                    })),
                            ),
                    )
                    .child(picker)
                    .into_any_element(),
            );
        }

        let lists = self.lists.clone();
        for list in lists {
            let name = list.name;
            let icon = list.icon;
            let nav = Nav::List(name.clone());
            let active = self.nav == nav;
            let mut row = sidebar_row(
                SharedString::from(format!("task-list-{name}")),
                name.clone(),
                Some(self.list_icon_element(&icon, 18.0, cx)),
                t,
                active,
            );
            let delete_name = name.clone();
            row = row.child(
                div()
                    .id(SharedString::from(format!("task-list-delete-{name}")))
                    .size(px(22.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(color(&t.error).opacity(0.12)))
                    .child(self.icon("delete", 13.0, color(&t.text_muted)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.delete_list(delete_name.clone(), cx);
                    })),
            );
            children.push(
                row.on_click(cx.listener(move |this, _, _, cx| this.select_nav(nav.clone(), cx)))
                    .into_any_element(),
            );
        }

        children.push(sidebar_label(tr("标签", "Tags"), t));
        if tags.is_empty() {
            children.push(sidebar_hint(
                tr(
                    "以标签的维度展示不同清单的任务。在添加任务时输入“#”可快速选择标签",
                    "Group tasks across lists by tag. Type \u{201c}#\u{201d} when adding a task to pick tags.",
                ),
                t,
            ));
        } else {
            for tag in tags {
                let nav = Nav::Tag(tag.clone());
                let active = self.nav == nav;
                children.push(
                    sidebar_row(
                        SharedString::from(format!("task-tag-{tag}")),
                        SharedString::from(format!("# {tag}")),
                        Some(self.sidebar_icon("star", color(&t.text_muted))),
                        t,
                        active,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select_nav(nav.clone(), cx)))
                    .into_any_element(),
                );
            }
        }

        children.push(sidebar_label(tr("过滤器", "Filters"), t));
        children.push(sidebar_hint(
            tr(
                "根据清单、时间、优先级、标签等过滤出特定的任务",
                "Filter tasks by list, time, priority or tag.",
            ),
            t,
        ));
        for (filter, id, label) in [
            (QuickFilter::Overdue, "task-filter-overdue", tr("已逾期", "Overdue")),
            (QuickFilter::Today, "task-filter-today", tr("今天到期", "Due today")),
            (
                QuickFilter::HighPriority,
                "task-filter-high",
                tr("高优先级", "High priority"),
            ),
        ] {
            let nav = Nav::Filter(filter);
            let active = self.nav == nav;
            children.push(
                sidebar_row(
                    SharedString::from(id),
                    label,
                    Some(self.sidebar_icon("filter", color(&t.text_muted))),
                    t,
                    active,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.select_nav(nav.clone(), cx)))
                .into_any_element(),
            );
        }

        children.push(sidebar_divider(t));
        for (nav, id, label, icon) in [
            (Nav::Done, "task-nav-done", tr("已完成", "Completed"), "check"),
            (Nav::Cancelled, "task-nav-cancelled", tr("已放弃", "Abandoned"), "close"),
            (Nav::Trash, "task-nav-trash", tr("垃圾桶", "Trash"), "delete"),
        ] {
            let active = self.nav == nav;
            children.push(
                sidebar_row(SharedString::from(id), label, Some(self.sidebar_icon(icon, color(&t.text_secondary))), t, active)
                    .on_click(cx.listener(move |this, _, _, cx| this.select_nav(nav.clone(), cx)))
                    .into_any_element(),
            );
        }

        div()
            .absolute()
            .top(px(56.0))
            .left(px(0.0))
            .bottom(px(0.0))
            .w(px(SIDEBAR_WIDTH))
            // The drawer floats over the task list; without occlusion a click
            // on a row would also hit the task row underneath and open its
            // editor.
            .occlude()
            .bg(color(&t.background))
            .border_r_1()
            .border_color(color(&t.border))
            .shadow_md()
            .child(
                div()
                    .id("task-sidebar-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .px(px(8.0))
                    .py(px(10.0))
                    .gap(px(2.0))
                    .children(children),
            )
            .into_any_element()
    }
}

impl Render for TaskUi {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A folded window is only a caption tall; the floating add button would
        // be pushed above the top edge and clipped into a blue arc.
        let tall_enough_for_fab = f32::from(window.viewport_size().height) >= 140.0;
        let tokens = self.tokens.clone();
        let t = tokens.theme(self.dark);
        let (nav_icon, nav_title) = {
            let (icon, title) = self.nav_presentation();
            (icon.to_string(), title)
        };
        let total = self.items.len();
        let visible = self.visible();
        let visible_count = visible.len();
        let mut rows: Vec<AnyElement> = Vec::new();
        rows.extend(visible.into_iter().map(|task| self.row(task, cx)));
        let undo = self.undo.as_ref().map(|undo| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(4.0))
                .py(px(2.0))
                .text_size(px(tokens.typography.small_font_size))
                .text_color(color(&t.text_secondary))
                .child(undo.label.clone())
                .child(
                    div()
                        .id("task-undo")
                        .h(px(20.0))
                        .px(px(6.0))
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
        let composer = self.composing.then(|| self.composer_card(&t, cx));
        let list = div()
            .w_full()
            .flex()
            .flex_col()
            .children(rows)
            .when(visible_count == 0, |list| {
                list.child(
                    div()
                        .px(px(16.0))
                        .py(px(20.0))
                        .text_size(px(14.0))
                        .text_color(color(&t.text_muted))
                        .child(if total == 0 {
                            tr(
                                "还没有任务。点右下角 + 新建。",
                                "No tasks yet. Use + to add one.",
                            )
                        } else {
                            tr("没有匹配的任务", "No matching tasks")
                        }),
                )
            });

        let mut more_items: Vec<AnyElement> = Vec::new();
        more_items.push(
            menu_item("task-menu-create", tr("新建任务", "New task"), true, &t)
                .on_click(cx.listener(|this, _, window, cx| this.start_compose(window, cx)))
                .into_any_element(),
        );
        if self.nav == Nav::Trash {
            more_items.push(
                menu_item(
                    "task-menu-restore",
                    tr("恢复所选任务", "Restore selected"),
                    self.selected.is_some(),
                    &t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(id) = this.selected.clone() {
                        this.restore_task(id, cx);
                    }
                    this.menu = None;
                    cx.notify();
                }))
                .into_any_element(),
            );
        } else {
            more_items.push(
                menu_item(
                    "task-menu-delete",
                    tr("删除所选任务", "Delete selected"),
                    self.selected.is_some(),
                    &t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(id) = this.selected.clone() {
                        this.delete(id, cx);
                    }
                    this.menu = None;
                    cx.notify();
                }))
                .into_any_element(),
            );
        }

        let menu_panel = match self.menu {
            Some(Menu::More) => Some(menu_panel(&t).right(px(8.0)).children(more_items)),
            None => None,
        };
        let menu_overlay = self.menu.is_some().then(|| {
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(MouseButton::Left, {
                    cx.listener(|this, _, _, cx| {
                        this.menu = None;
                        cx.notify();
                    })
                })
                .into_any_element()
        });

        let sidebar = self
            .sidebar_open
            .then(|| self.render_sidebar(t, cx));
        let sidebar_scrim = self.sidebar_open.then(|| {
            div()
                .absolute()
                .top(px(56.0))
                .left(px(SIDEBAR_WIDTH))
                .right(px(0.0))
                .bottom(px(0.0))
                .on_mouse_down(MouseButton::Left, {
                    cx.listener(|this, _, _, cx| {
                        this.sidebar_open = false;
                        cx.notify();
                    })
                })
                .into_any_element()
        });

        let page = div()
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
            .child(
                div()
                    .flex_none()
                    .h(px(56.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id("task-menu")
                            .size(px(36.0))
                            .rounded(px(8.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(4.0))
                            .cursor_pointer()
                            .when(self.sidebar_open, |button| {
                                button.bg(color(&t.text).opacity(0.06))
                            })
                            .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                            .child(div().w(px(18.0)).h(px(2.0)).rounded(px(1.0)).bg(color(&t.text)))
                            .child(div().w(px(18.0)).h(px(2.0)).rounded(px(1.0)).bg(color(&t.text)))
                            .child(div().w(px(18.0)).h(px(2.0)).rounded(px(1.0)).bg(color(&t.text)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_open = !this.sidebar_open;
                                if this.sidebar_open {
                                    this.menu = None;
                                }
                                cx.notify();
                            })),
                    )
                    .child(self.list_icon_element(&nav_icon, 20.0, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_ellipsis()
                            .text_size(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(nav_title),
                    )
                    .child(
                        div()
                            .id("task-more")
                            .size(px(36.0))
                            .rounded(px(8.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .when(self.menu == Some(Menu::More), |button| {
                                button.bg(color(&t.text).opacity(0.06))
                            })
                            .hover(|style| style.bg(color(&t.text).opacity(0.08)))
                            .child(self.icon("more", 18.0, color(&t.text_muted)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.menu = if this.menu == Some(Menu::More) {
                                    None
                                } else {
                                    Some(Menu::More)
                                };
                                this.sidebar_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("task-list-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.list_scroll)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .px(px(16.0))
                    .pb(px(16.0))
                    .children(composer)
                    .children(undo)
                    .child(list),
            )
            .children(sidebar_scrim)
            .children(sidebar)
            .children(menu_overlay)
            .children(menu_panel)
            .when(tall_enough_for_fab, |page| {
                page.child(
                    div()
                        .id("task-add")
                        .absolute()
                        .right(px(20.0))
                        .bottom(px(20.0))
                        .size(px(56.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(color(&t.accent))
                        .cursor_pointer()
                        .shadow_md()
                        .hover(|style| style.bg(color(&t.accent).opacity(0.9)))
                        .child(self.icon("plus", 24.0, color(&t.surface)))
                        .on_click(cx.listener(|this, _, window, cx| this.start_compose(window, cx))),
                )
            })
            .when_some(self.error.clone(), |page, error| {
                page.child(
                    div()
                        .absolute()
                        .left(px(16.0))
                        .right(px(16.0))
                        .bottom(px(84.0))
                        .text_size(px(11.0))
                        .text_color(color(&t.error))
                        .child(error),
                )
            });
        page
    }
}

fn sidebar_row(
    id: SharedString,
    label: impl Into<SharedString>,
    icon: Option<AnyElement>,
    t: &ThemeTokens,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    let row = div()
        .id(id)
        .flex_none()
        .h(px(38.0))
        .px(px(8.0))
        .rounded(px(8.0))
        .flex()
        .items_center()
        // Tighter gap keeps list names readable in the narrower sidebar.
        .gap(px(6.0))
        .text_size(px(14.0))
        .cursor_pointer()
        .when(active, |row| row.bg(color(&t.text).opacity(0.07)))
        .hover(|style| style.bg(color(&t.text).opacity(0.04)));
    let row = match icon {
        Some(icon) => row.child(icon),
        None => row,
    };
    row.child(
        div()
            .flex_1()
            .min_w_0()
            .text_ellipsis()
            .child(label.into()),
    )
}

fn sidebar_label(label: &'static str, t: &ThemeTokens) -> AnyElement {
    div()
        .px(px(8.0))
        .pt(px(12.0))
        .pb(px(4.0))
        .text_size(px(12.0))
        .text_color(color(&t.text_muted))
        .child(label)
        .into_any_element()
}

fn sidebar_section_header(
    label: &'static str,
    t: &ThemeTokens,
    action: Option<AnyElement>,
) -> AnyElement {
    let row = div()
        .px(px(8.0))
        .pt(px(12.0))
        .pb(px(4.0))
        .flex()
        .items_center()
        .child(
            div()
                .flex_1()
                .text_size(px(12.0))
                .text_color(color(&t.text_muted))
                .child(label),
        );
    match action {
        Some(action) => row.child(action).into_any_element(),
        None => row.into_any_element(),
    }
}

fn sidebar_hint(text: &'static str, t: &ThemeTokens) -> AnyElement {
    div()
        .mx(px(6.0))
        .my(px(2.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .bg(color(&t.text).opacity(0.04))
        .text_size(px(11.0))
        .line_height(px(16.0))
        .text_color(color(&t.text_muted))
        .child(text)
        .into_any_element()
}

fn sidebar_divider(t: &ThemeTokens) -> AnyElement {
    div()
        .flex_none()
        .h(px(1.0))
        .mx(px(8.0))
        .my(px(8.0))
        .bg(color(&t.border))
        .into_any_element()
}

fn menu_panel(t: &ThemeTokens) -> gpui::Div {
    div()
        .absolute()
        .top(px(52.0))
        .w(px(200.0))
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
    enabled: bool,
    t: &ThemeTokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .mx(px(6.0))
        .h(px(36.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .flex()
        .items_center()
        .text_size(px(13.0))
        .when(enabled, |item| item.cursor_pointer())
        .when(!enabled, |item| item.text_color(color(&t.text_muted)))
        .when(enabled, |item| item.hover(|style| style.bg(color(&t.text).opacity(0.08))))
        .child(label)
}

fn task_input_colors(tokens: &DesignTokens, dark: bool) -> InputColors {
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

pub(crate) fn load_lists(host: &HostState) -> Vec<TaskListDef> {
    let path = host.data_root().join("Configs").join(TASK_LISTS_FILE);
    let mut lists = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<TaskListsFile>(&raw).ok())
        .map(|file| file.lists)
        .unwrap_or_default();
    if lists.is_empty() {
        return default_lists();
    }
    for list in &mut lists {
        if list.icon.trim().is_empty() {
            list.icon = "📋".into();
        }
    }
    lists
}

fn task_list_name(task: &TaskRecord) -> Option<String> {
    let raw = task.extra_json.as_deref()?;
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    value
        .get("list")
        .and_then(|list| list.as_str())
        .map(str::to_string)
}

/// First day of the month that contains `date`; the calendar picker pages by month.
fn month_start(date: NaiveDate) -> NaiveDate {
    NaiveDate::from_ymd_opt(date.year(), date.month(), 1).unwrap_or(date)
}

fn shift_month(month: NaiveDate, delta: i32) -> NaiveDate {
    let index = month.year() * 12 + month.month0() as i32 + delta;
    let year = index.div_euclid(12);
    let month_number = index.rem_euclid(12) as u32 + 1;
    NaiveDate::from_ymd_opt(year, month_number, 1).unwrap_or(month)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return 30;
    };
    (shift_month(first, 1) - first).num_days() as u32
}

fn english_month_name(month: u32) -> &'static str {
    [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ][(month.clamp(1, 12) - 1) as usize]
}

fn local_day_start(offset_days: i64) -> i64 {
    let now = Local::now();
    let date = now.date_naive() + chrono::Duration::days(offset_days);
    let naive = match date.and_hms_opt(0, 0, 0) {
        Some(naive) => naive,
        None => now.naive_local(),
    };
    naive
        .and_local_timezone(Local)
        .earliest()
        .map(|value| value.timestamp_millis())
        .unwrap_or_else(|| now.timestamp_millis())
}

fn due_in_range(task: &TaskRecord, start: i64, end: i64) -> bool {
    task.due_at.is_some_and(|due| due >= start && due < end)
}

/// Today / Last 7 days follow when the task was added, so tasks captured from
/// the clipboard appear there even though they carry no due date.
fn created_in_range(task: &TaskRecord, start: i64, end: i64) -> bool {
    task.created_at >= start && task.created_at < end
}

fn is_overdue(task: &TaskRecord) -> bool {
    task.status == TaskStatus::Open
        && task
            .due_at
            .is_some_and(|due| due < Local::now().timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_start_and_shift_page_across_year_boundaries() {
        let december = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
        assert_eq!(month_start(december), NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        assert_eq!(
            shift_month(month_start(december), 1),
            NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()
        );
        assert_eq!(
            shift_month(month_start(december), -11),
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()
        );
    }

    #[test]
    fn days_in_month_handles_leap_and_regular_years() {
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2028, 2), 29);
        assert_eq!(days_in_month(2026, 4), 30);
        assert_eq!(days_in_month(2026, 12), 31);
    }

    #[test]
    fn english_month_names_are_bounded() {
        assert_eq!(english_month_name(1), "January");
        assert_eq!(english_month_name(12), "December");
        assert_eq!(english_month_name(0), "January");
        assert_eq!(english_month_name(99), "December");
    }
}
