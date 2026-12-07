use chrono::Local;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};
use tokio::sync::broadcast;

const MAX_RECENT_LOGS: usize = 200;

#[derive(Clone, Debug, Serialize)]
pub struct LogEntry {
    pub id: u64,
    pub timestamp: String,
    pub level: String,
    pub category: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", content = "payload")]
pub enum ServerSseEvent {
    Log(LogEntry),
    Update(Value),
    Flash(Value),
    Models(Value),
}

pub struct EventBus {
    sender: broadcast::Sender<ServerSseEvent>,
    recent_logs: Mutex<VecDeque<LogEntry>>,
    seq: AtomicU64,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        let (sender, _) = broadcast::channel(512);
        Self {
            sender,
            recent_logs: Mutex::new(VecDeque::with_capacity(MAX_RECENT_LOGS)),
            seq: AtomicU64::new(1),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ServerSseEvent> {
        self.sender.subscribe()
    }

    pub fn recent_logs(&self) -> Vec<LogEntry> {
        self.recent_logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn push_log(&self, level: &str, category: &str, message: &str) {
        let entry = LogEntry {
            id: self.seq.fetch_add(1, Ordering::Relaxed),
            timestamp: Local::now().format("%H:%M:%S").to_string(),
            level: level.to_owned(),
            category: category.to_owned(),
            message: message.to_owned(),
        };
        {
            let mut logs = self.recent_logs.lock().unwrap_or_else(|e| e.into_inner());
            if logs.len() >= MAX_RECENT_LOGS {
                logs.pop_front();
            }
            logs.push_back(entry.clone());
        }
        let _ = self.sender.send(ServerSseEvent::Log(entry));
    }

    pub fn emit(&self, event: ServerSseEvent) {
        let _ = self.sender.send(event);
    }

    pub fn emit_flash(
        &self,
        account_id: &str,
        email: &str,
        status: &str,
        model: &str,
        route: &str,
    ) {
        self.emit(ServerSseEvent::Flash(serde_json::json!({
            "account_id": account_id,
            "email": email,
            "status": status,
            "model": model,
            "route": route,
        })));
    }
}
