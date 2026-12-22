use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Notification {
    pub id: u64,
    pub title: String,
    pub message: String,
    pub source: String,
    /// Chosen by the sender. A newer notification with the same tag replaces this one.
    #[serde(default)]
    pub tag: String,
    pub received_at: u64,
    pub count: u32,
    pub read: bool,
}

impl Notification {
    pub fn new(title: &str, message: &str, source: &str) -> Self {
        Self {
            id: now(),
            title: title.into(),
            message: message.into(),
            source: source.into(),
            tag: String::new(),
            received_at: now(),
            count: 1,
            read: false,
        }
    }

    pub fn age_label(&self) -> String {
        let minutes = now().saturating_sub(self.received_at) / 60;
        if minutes == 0 {
            "just now".into()
        } else if minutes < 60 {
            format!("{minutes} min ago")
        } else if minutes < 48 * 60 {
            format!("{} hr ago", minutes / 60)
        } else {
            format!("{} days ago", minutes / 60 / 24)
        }
    }
}

#[derive(Default)]
pub struct NotificationStore {
    items: Vec<Notification>,
}

impl NotificationStore {
    pub fn load() -> Result<Self, Box<dyn std::error::Error>> {
        let path = history_path();
        if !path.exists() {
            return Ok(Self::default());
        }
        let items = serde_json::from_slice(&fs::read(path)?)?;
        Ok(Self { items })
    }

    pub fn items(&self) -> &[Notification] {
        &self.items
    }

    pub fn unread(&self) -> usize {
        self.items.iter().filter(|item| !item.read).count()
    }

    pub fn mark_all_read(&mut self) {
        self.items.iter_mut().for_each(|item| item.read = true);
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn dismiss(&mut self, id: u64) {
        self.items.retain(|item| item.id != id);
    }

    pub fn clear_tag(&mut self, tag: &str) {
        self.items.retain(|item| tag.is_empty() || item.tag != tag);
    }

    pub fn push(&mut self, mut notification: Notification) {
        self.clear_tag(&notification.tag);
        // Several can arrive within one second.
        while self.items.iter().any(|item| item.id == notification.id) {
            notification.id += 1;
        }
        if let Some(existing) = self.items.iter_mut().find(|item| {
            item.title == notification.title
                && item.message == notification.message
                && item.source == notification.source
                && item.tag == notification.tag
                && now().saturating_sub(item.received_at) < 300
        }) {
            existing.count += 1;
            existing.received_at = notification.received_at;
            existing.read = false;
        } else {
            self.items.insert(0, notification);
        }
        self.items.truncate(100);
    }

    pub fn save(&self) -> Result<(), Box<dyn std::error::Error>> {
        let path = history_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, serde_json::to_vec_pretty(&self.items)?)?;
        fs::rename(temporary, path)?;
        Ok(())
    }
}

fn history_path() -> PathBuf {
    rosebush_protocol::data_directory().join("notifications.json")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::{Notification, NotificationStore};

    #[test]
    fn repeated_alerts_aggregate_into_one_history_item() {
        let mut store = NotificationStore::default();
        store.push(Notification::new("Door", "Opened", "home_assistant"));
        store.push(Notification::new("Door", "Opened", "home_assistant"));
        assert_eq!(store.items().len(), 1);
        assert_eq!(store.items()[0].count, 2);
    }

    #[test]
    fn tags_replace_and_dismissing_takes_only_one() {
        let mut store = NotificationStore::default();
        let washer = |message: &str| Notification { tag: "washer".into(), ..Notification::new("Washer", message, "home_assistant") };
        store.push(washer("Running"));
        store.push(Notification::new("Door", "Opened", "home_assistant"));
        store.push(washer("Done"));
        let messages: Vec<_> = store.items().iter().map(|item| item.message.as_str()).collect();
        assert_eq!(messages, ["Done", "Opened"]);
        store.dismiss(store.items()[1].id);
        assert_eq!(store.items()[0].message, "Done");
        store.clear_tag("");
        assert_eq!(store.items().len(), 1);
        store.clear_tag("washer");
        assert!(store.items().is_empty());
    }
}
