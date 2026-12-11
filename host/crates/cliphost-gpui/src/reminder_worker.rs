//! Reminder scheduling worker (M5).
//!
//! Sleeps until the next reminder, never longer than 30 s, and recomputes from
//! the system clock on every wake so sleep/resume and clock changes cannot
//! stall or double-fire a reminder. Claiming stays in the occurrence ledger,
//! so restarts and multiple instances still fire each occurrence once.

use std::sync::Arc;
use std::time::Duration;

use cliphost_core::HostState;
use tokio::sync::broadcast;

use crate::service::HostEvent;

/// Keep the worker responsive to wall-clock jumps and new tasks.
pub const MAX_SLEEP_MS: i64 = 30_000;

/// Sleep length for the next iteration; `None` means nothing is scheduled.
pub fn bounded_sleep_ms(delay_ms: Option<i64>) -> i64 {
    delay_ms.unwrap_or(MAX_SLEEP_MS).clamp(1, MAX_SLEEP_MS)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Start the reminder worker on its own thread and tokio runtime. It owns a
/// broadcast receiver (independent of the UI pump) so `taskChanged` can
/// recompute the next wake immediately without consuming UI event wake-ups.
pub fn start(host: Arc<HostState>, events: broadcast::Receiver<HostEvent>) {
    let _ = std::thread::Builder::new()
        .name("cliphost-reminder".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    log::warn!(target: "cliphost_gpui::reminder", "reminder runtime failed: {error}");
                    return;
                }
            };
            let mut events = events;
            runtime.block_on(async move {
                // Startup backlog is presented on the first pass.
                let mut wake_at: Option<i64> = None;
                loop {
                    let now = now_ms();
                    if wake_at.is_none_or(|at| now + 5 >= at) {
                        if let Err(error) = host.pump_agent_reminders(now, 0) {
                            log::warn!(target: "cliphost_gpui::reminder", "reminder pump failed: {error}");
                        }
                    }
                    let now = now_ms();
                    let sleep_ms = bounded_sleep_ms(host.next_agent_reminder_delay(now, MAX_SLEEP_MS));
                    wake_at = Some(now.saturating_add(sleep_ms));
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(sleep_ms as u64)) => {}
                        event = events.recv() => match event {
                            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                            Err(broadcast::error::RecvError::Closed) => break,
                        },
                    }
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_is_bounded_by_the_cap_and_never_zero() {
        assert_eq!(bounded_sleep_ms(Some(10)), 10);
        assert_eq!(bounded_sleep_ms(Some(120_000)), MAX_SLEEP_MS);
        assert_eq!(bounded_sleep_ms(Some(0)), 1);
        assert_eq!(bounded_sleep_ms(Some(-5)), 1);
        assert_eq!(bounded_sleep_ms(None), MAX_SLEEP_MS);
    }
}
