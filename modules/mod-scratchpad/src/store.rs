use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use nookim_kernel::ScopedStorage;
use nookim_kernel::storage::StorageError;
use serde::{Deserialize, Serialize};

pub const SCRATCHPAD_MODULE_ID: &str = "builtin.scratchpad";
pub const MAX_TABS: usize = 5;
pub const DEFAULT_TABS: usize = 3;
const STORAGE_KEY_TABS: &str = "tabs_v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchpadTab {
    pub id: String,
    pub title: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchpadState {
    pub tabs: Vec<ScratchpadTab>,
    pub active_index: usize,
}

impl Default for ScratchpadState {
    fn default() -> Self {
        let tabs = (1..=DEFAULT_TABS)
            .map(|i| ScratchpadTab {
                id: format!("tab-{i}"),
                title: format!("草稿 {i}"),
                content: String::new(),
            })
            .collect();
        Self {
            tabs,
            active_index: 0,
        }
    }
}

fn next_id_from_state(state: &ScratchpadState) -> u64 {
    let max_existing = state
        .tabs
        .iter()
        .filter_map(|t| t.id.strip_prefix("tab-")?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    max_existing + 1
}

fn sanitize_state(mut state: ScratchpadState) -> ScratchpadState {
    if state.tabs.is_empty() {
        return ScratchpadState::default();
    }
    if state.tabs.len() > MAX_TABS {
        state.tabs.truncate(MAX_TABS);
    }
    if state.active_index >= state.tabs.len() {
        state.active_index = state.tabs.len() - 1;
    }
    state
}

#[derive(Clone)]
pub struct ScratchpadHandle {
    storage: Arc<ScopedStorage>,
    state: Arc<RwLock<ScratchpadState>>,
    next_id: Arc<AtomicU64>,
}

impl ScratchpadHandle {
    pub fn new(storage: Arc<ScopedStorage>) -> Self {
        let loaded = storage
            .get_kv(SCRATCHPAD_MODULE_ID, STORAGE_KEY_TABS)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<ScratchpadState>(&raw).ok())
            .map(sanitize_state)
            .unwrap_or_default();
        let next_id = next_id_from_state(&loaded);
        Self {
            storage,
            state: Arc::new(RwLock::new(loaded)),
            next_id: Arc::new(AtomicU64::new(next_id)),
        }
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let storage = Arc::new(ScopedStorage::open_in_memory()?);
        Ok(Self::new(storage))
    }

    pub fn state(&self) -> ScratchpadState {
        self.state
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn active_content(&self) -> String {
        self.state
            .read()
            .ok()
            .and_then(|g| g.tabs.get(g.active_index).map(|t| t.content.clone()))
            .unwrap_or_default()
    }

    pub fn set_active_index(&self, idx: usize) -> bool {
        let snapshot = {
            let Ok(mut guard) = self.state.write() else {
                return false;
            };
            if idx >= guard.tabs.len() {
                return false;
            }
            guard.active_index = idx;
            guard.clone()
        };
        self.persist_state(&snapshot)
    }

    pub fn update_content(&self, idx: usize, text: impl Into<String>) -> bool {
        let snapshot = {
            let Ok(mut guard) = self.state.write() else {
                return false;
            };
            let Some(tab) = guard.tabs.get_mut(idx) else {
                return false;
            };
            tab.content = text.into();
            guard.clone()
        };
        self.persist_state(&snapshot)
    }

    pub fn rename_tab(&self, idx: usize, title: impl Into<String>) -> bool {
        let next_title = title.into();
        let trimmed = next_title.trim();
        if trimmed.is_empty() {
            return false;
        }
        let snapshot = {
            let Ok(mut guard) = self.state.write() else {
                return false;
            };
            let Some(tab) = guard.tabs.get_mut(idx) else {
                return false;
            };
            tab.title = trimmed.to_string();
            guard.clone()
        };
        self.persist_state(&snapshot)
    }

    pub fn add_tab(&self) -> Option<ScratchpadTab> {
        let (tab, snapshot) = {
            let Ok(mut guard) = self.state.write() else {
                return None;
            };
            if guard.tabs.len() >= MAX_TABS {
                return None;
            }
            let num = self.next_id.fetch_add(1, Ordering::Relaxed);
            let tab = ScratchpadTab {
                id: format!("tab-{num}"),
                title: format!("草稿 {num}"),
                content: String::new(),
            };
            guard.tabs.push(tab.clone());
            guard.active_index = guard.tabs.len() - 1;
            (tab, guard.clone())
        };
        if self.persist_state(&snapshot) {
            Some(tab)
        } else {
            None
        }
    }

    pub fn remove_tab(&self, idx: usize) -> bool {
        let snapshot = {
            let Ok(mut guard) = self.state.write() else {
                return false;
            };
            if guard.tabs.len() <= 1 || idx >= guard.tabs.len() {
                return false;
            }
            guard.tabs.remove(idx);
            if guard.active_index >= guard.tabs.len() {
                guard.active_index = guard.tabs.len() - 1;
            } else if idx < guard.active_index {
                guard.active_index -= 1;
            }
            guard.clone()
        };
        self.persist_state(&snapshot)
    }

    fn persist_state(&self, state: &ScratchpadState) -> bool {
        let Ok(json) = serde_json::to_string(state) else {
            return false;
        };
        self.storage
            .put_kv(SCRATCHPAD_MODULE_ID, STORAGE_KEY_TABS, &json)
            .is_ok()
    }
}
