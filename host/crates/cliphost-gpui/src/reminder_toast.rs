//! Sticky reminder card (M5).
//!
//! A small standalone window that never auto-dismisses and stays out of the
//! way: one card for a single occurrence, or a merged "N reminders due" card
//! for a startup/wake backlog. Actions are complete / snooze / open tasks.

use std::sync::Arc;

use cliphost_core::{host::HostState, i18n::tr};
use gpui::{
    div, point, prelude::*, px, size, AnyElement, App, Bounds, Context, FontWeight, Pixels,
    Window, WindowBounds, WindowHandle, WindowKind, WindowOptions,
};
use serde_json::Value;

use crate::{platform, preview::DesignTokens, view::color};

/// Snooze action duration shared by the card and its tests.
pub const SNOOZE_MS: i64 = 10 * 60 * 1_000;

const WINDOW_WIDTH: f32 = 360.0;
const WINDOW_HEIGHT: f32 = 148.0;
const EDGE_MARGIN: f32 = 16.0;
/// Leave the taskbar visible: the card sits above the bottom edge.
const BOTTOM_MARGIN: f32 = 48.0;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReminderItem {
    id: String,
    title: String,
    due_at: Option<i64>,
}

fn reminder_from_event(event: &Value) -> Option<ReminderItem> {
    let task = &event["task"];
    let id = task["id"].as_str()?.to_string();
    let title = task["title"].as_str().unwrap_or("").trim().to_string();
    Some(ReminderItem {
        id,
        title: if title.is_empty() {
            tr("未命名任务", "Untitled task").to_string()
        } else {
            title
        },
        due_at: task["dueAt"].as_i64(),
    })
}

/// Union by task id. A repeated task may fire several occurrences in a batch;
/// only the newest claimed occurrence is presented once.
fn merge_items(existing: Vec<ReminderItem>, incoming: Vec<ReminderItem>) -> Vec<ReminderItem> {
    let mut merged = existing;
    for item in incoming {
        if !merged.iter().any(|current| current.id == item.id) {
            merged.push(item);
        }
    }
    merged
}

fn snooze_until(now_ms: i64) -> i64 {
    now_ms.saturating_add(SNOOZE_MS)
}

fn format_time(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|time| time.format("%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

fn reminder_bounds(cx: &App) -> Bounds<Pixels> {
    let area = cx
        .primary_display()
        .map(|display| display.bounds())
        .unwrap_or_else(|| Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(720.0))));
    let origin = point(
        area.origin.x + area.size.width - px(WINDOW_WIDTH) - px(EDGE_MARGIN),
        area.origin.y + area.size.height - px(WINDOW_HEIGHT) - px(BOTTOM_MARGIN),
    );
    Bounds::new(origin, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)))
}

pub struct ReminderOverlay {
    host: Arc<HostState>,
    tokens: DesignTokens,
    dark: bool,
    items: Vec<ReminderItem>,
}

impl ReminderOverlay {
    /// Open or update the reminder window with a freshly claimed batch.
    pub fn show(
        existing: &mut Option<WindowHandle<Self>>,
        host: Arc<HostState>,
        batch: Vec<Value>,
        tokens: DesignTokens,
        dark: bool,
        cx: &mut App,
    ) -> Result<(), String> {
        let incoming: Vec<ReminderItem> = batch.iter().filter_map(reminder_from_event).collect();
        if incoming.is_empty() {
            return Ok(());
        }
        if let Some(handle) = *existing {
            let updated = handle.update(cx, |this, window, cx| {
                this.tokens = tokens.clone();
                this.dark = dark;
                this.items = merge_items(std::mem::take(&mut this.items), incoming.clone());
                cx.notify();
                let _ = platform::show_no_activate(window);
                let _ = platform::raise_notification(window);
            });
            if updated.is_ok() {
                return Ok(());
            }
            *existing = None;
        }
        let bounds = reminder_bounds(cx);
        let handle = cx
            .open_window(
                WindowOptions {
                    titlebar: None,
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    kind: WindowKind::PopUp,
                    focus: false,
                    show: true,
                    is_resizable: false,
                    is_minimizable: false,
                    ..Default::default()
                },
                move |window, cx| {
                    window.set_window_title(tr(
                        "Trove · 任务提醒",
                        "Trove · Task reminder",
                    ));
                    cx.new(|_cx| Self {
                        host,
                        tokens,
                        dark,
                        items: incoming,
                    })
                },
            )
            .map_err(|error| error.to_string())?;
        *existing = Some(handle);
        let _ = handle.update(cx, |_, window, _| {
            let _ = platform::set_no_activate(window, true);
            let _ = platform::raise_notification(window);
        });
        Ok(())
    }

    fn dismiss_item(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.items.retain(|item| item.id != id);
        if self.items.is_empty() {
            window.remove_window();
        } else {
            cx.notify();
        }
    }

    fn complete(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = self.host.task_complete(&id) {
            log::warn!(target: "cliphost_gpui::reminder", "complete failed: {error}");
            return;
        }
        self.dismiss_item(&id, window, cx);
    }

    fn snooze(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let until = snooze_until(chrono::Utc::now().timestamp_millis());
        if let Err(error) = self.host.task_snooze(&id, until) {
            log::warn!(target: "cliphost_gpui::reminder", "snooze failed: {error}");
            return;
        }
        self.dismiss_item(&id, window, cx);
    }

    fn snooze_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let until = snooze_until(chrono::Utc::now().timestamp_millis());
        for item in std::mem::take(&mut self.items) {
            if let Err(error) = self.host.task_snooze(&item.id, until) {
                log::warn!(target: "cliphost_gpui::reminder", "snooze failed: {error}");
            }
        }
        window.remove_window();
        cx.notify();
    }

    fn open_tasks(&mut self, window: &mut Window) {
        self.host.show_web_route("/tasks");
        window.remove_window();
    }

    fn dismiss(&mut self, window: &mut Window) {
        self.items.clear();
        window.remove_window();
    }

    fn button(
        &self,
        id: &'static str,
        label: String,
        primary: bool,
        cx: &mut Context<Self>,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let t = self.tokens.theme(self.dark);
        let (background, foreground) = if primary {
            (color(&t.tab_active), color(&t.text))
        } else {
            (gpui::transparent_black(), color(&t.text_secondary))
        };
        let hover = color(&t.hover);
        div()
            .id(id)
            .flex_none()
            .h(px(24.0))
            .px(px(9.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .bg(background)
            .text_size(px(self.tokens.typography.small_font_size))
            .text_color(foreground)
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| handler(this, window, cx)))
            .into_any_element()
    }
}

impl Render for ReminderOverlay {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.tokens.theme(self.dark);
        let items = self.items.clone();
        let merged = items.len() > 1;
        let header = if merged {
            format!("{} · {}", tr("任务提醒", "Task reminders"), items.len())
        } else {
            tr("任务提醒", "Task reminders").to_string()
        };
        let title = if merged {
            trf_due(items.len())
        } else {
            items.first().map(|item| item.title.clone()).unwrap_or_default()
        };
        let subtitle = if merged {
            items
                .iter()
                .take(3)
                .map(|item| item.title.as_str())
                .collect::<Vec<_>>()
                .join(" · ")
        } else {
            match items.first().and_then(|item| item.due_at) {
                Some(due) => format!("{} {}", tr("到期", "Due"), format_time(due)),
                None => tr("提醒已到点", "Reminder due").to_string(),
            }
        };

        let actions: Vec<AnyElement> = if merged {
            vec![
                self.button("reminder-snooze-all", tr("稍后 10 分钟", "Snooze 10 min").into(), false, cx, |this, window, cx| {
                    this.snooze_all(window, cx);
                }),
                self.button("reminder-open", tr("打开任务视图", "Open tasks").into(), true, cx, |this, window, _| {
                    this.open_tasks(window);
                }),
                self.button("reminder-dismiss", tr("关闭", "Dismiss").into(), false, cx, |this, window, _| {
                    this.dismiss(window);
                }),
            ]
        } else {
            let item = items.first().cloned();
            let id = item.as_ref().map(|item| item.id.clone()).unwrap_or_default();
            let complete_id = id.clone();
            let snooze_id = id;
            vec![
                self.button("reminder-complete", tr("完成", "Complete").into(), true, cx, move |this, window, cx| {
                    this.complete(complete_id.clone(), window, cx);
                }),
                self.button("reminder-snooze", tr("稍后 10 分钟", "Snooze 10 min").into(), false, cx, move |this, window, cx| {
                    this.snooze(snooze_id.clone(), window, cx);
                }),
                self.button("reminder-open", tr("打开", "Open").into(), false, cx, |this, window, _| {
                    this.open_tasks(window);
                }),
            ]
        };

        div()
            .size_full()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .font_family(self.tokens.typography.font_family.clone())
            .text_color(color(&t.text))
            .bg(color(&t.surface))
            .border_1()
            .border_color(color(&t.border))
            .rounded(px(8.0))
            .child(
                div()
                    .flex_none()
                    .text_size(px(self.tokens.typography.small_font_size))
                    .text_color(color(&t.text_muted))
                    .child(header),
            )
            .child(
                div()
                    .flex_none()
                    .min_w_0()
                    .text_ellipsis()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .flex_none()
                    .min_w_0()
                    .text_ellipsis()
                    .text_size(px(self.tokens.typography.small_font_size))
                    .text_color(color(&t.text_secondary))
                    .child(subtitle),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(6.0))
                    .children(actions),
            )
    }
}

fn trf_due(count: usize) -> String {
    cliphost_core::trf!("有 {} 条提醒到期", "{} reminders are due", count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str, title: &str) -> ReminderItem {
        ReminderItem {
            id: id.into(),
            title: title.into(),
            due_at: None,
        }
    }

    #[test]
    fn merged_backlog_dedupes_repeated_occurrences_of_one_task() {
        let merged = merge_items(
            vec![item("a", "first")],
            vec![item("a", "first again"), item("b", "second")],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].id, "b");
    }

    #[test]
    fn event_projection_reads_camel_case_task_fields_and_falls_back_to_title() {
        let event = json!({"task": {"id":"t1","title":"  ","dueAt": 1234}});
        let projected = reminder_from_event(&event).expect("projected reminder");
        assert_eq!(projected.id, "t1");
        assert_eq!(projected.title, tr("未命名任务", "Untitled task"));
        assert_eq!(projected.due_at, Some(1234));
    }

    #[test]
    fn snooze_target_is_ten_minutes_ahead() {
        assert_eq!(snooze_until(1_000), 1_000 + SNOOZE_MS);
    }
}
