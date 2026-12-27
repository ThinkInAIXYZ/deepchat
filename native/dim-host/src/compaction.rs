use dim_agent_capabilities::host::{ContextCounter, ContextModel};
use dim_agent_types::ModelRequest;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, RwLock},
};

/// A trigger set to the product default leaves the native threshold in charge.
pub(crate) const DEFAULT_TRIGGER_PERCENT: f64 = 80.0;

/// Keeps the trigger percent for recently configured Sessions. Native Session ids are unique, so
/// an evicted entry can only fall back to the native threshold; it can never reach another
/// conversation.
const CAPACITY: usize = 256;

#[derive(Default)]
struct Entries {
    values: HashMap<String, f64>,
    order: VecDeque<String>,
    seen: HashSet<String>,
}

#[derive(Serialize, Deserialize)]
struct Persisted {
    version: u32,
    entries: Vec<(String, f64)>,
}

/// Per-Session trigger percentages supplied by the product. The value is a percentage of the
/// effective input budget (context window minus output allowance); the native threshold still
/// wins when it is earlier. The store is process-owned and keyed by the native Session id, so a
/// desktop Session's branches and delegated child Sessions follow the value last written for
/// that owner. It is persisted outside Timeline request metadata so a host restart does not
/// resurrect an old branch's superseded value.
pub(crate) struct AutoCompactionTriggers {
    entries: RwLock<Entries>,
    path: Option<PathBuf>,
}

impl AutoCompactionTriggers {
    pub(crate) fn load() -> Self {
        let path = persistence_path();
        let entries = path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice::<Persisted>(&bytes).ok())
            .filter(|persisted| persisted.version == 1)
            .map(entries_from_persisted)
            .unwrap_or_default();
        Self {
            entries: RwLock::new(entries),
            path,
        }
    }

    /// Stores a custom trigger, or removes the override when the product default is selected.
    /// Returns whether ContextUsage must rebuild its branch limits: the value changed, or this
    /// host process has not yet seen this Session (a restart may have left persisted stale limits).
    pub(crate) fn set(&self, session: &str, percent: f64) -> bool {
        let mut entries = self.entries.write().unwrap();
        let next = (percent != DEFAULT_TRIGGER_PERCENT).then_some(percent);
        let previous = entries.values.get(session).copied();
        let first = entries.seen.insert(session.to_owned());
        if next.is_none() {
            entries.values.remove(session);
            entries.order.retain(|entry| entry != session);
        } else {
            entries.values.insert(session.to_owned(), percent);
            entries.order.retain(|entry| entry != session);
            entries.order.push_back(session.to_owned());
            while entries.order.len() > CAPACITY {
                if let Some(oldest) = entries.order.pop_front() {
                    entries.values.remove(&oldest);
                }
            }
        }
        if entries.seen.len() > CAPACITY * 4 {
            entries.seen.clear();
        }
        let changed = previous != next;
        if changed {
            persist(self.path.as_deref(), &entries);
        }
        first || changed
    }

    /// The override for one Session, if this host still remembers it.
    pub(crate) fn get(&self, session: &str) -> Option<f64> {
        self.entries.read().unwrap().values.get(session).copied()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.read().unwrap().values.len()
    }
}

fn entries_from_persisted(persisted: Persisted) -> Entries {
    let mut entries = Entries::default();
    for (session, percent) in persisted.entries {
        if session.is_empty()
            || !percent.is_finite()
            || !(5.0..=95.0).contains(&percent)
            || percent == DEFAULT_TRIGGER_PERCENT
            || entries.values.contains_key(&session)
        {
            continue;
        }
        entries.values.insert(session.clone(), percent);
        entries.order.push_back(session);
        if entries.values.len() == CAPACITY {
            break;
        }
    }
    entries
}

fn persistence_path() -> Option<PathBuf> {
    let home = crate::PAYLOAD_ROOT.get()?.parent()?;
    Some(home.join("deepchat-auto-compaction.json"))
}

fn persist(path: Option<&std::path::Path>, entries: &Entries) {
    let Some(path) = path else {
        return;
    };
    let persisted = Persisted {
        version: 1,
        entries: entries
            .order
            .iter()
            .filter_map(|session| {
                entries
                    .values
                    .get(session)
                    .map(|percent| (session.clone(), *percent))
            })
            .collect(),
    };
    let Ok(bytes) = serde_json::to_vec(&persisted) else {
        return;
    };
    let temporary = path.with_extension("json.tmp");
    if std::fs::write(&temporary, bytes).is_ok() {
        let _ = std::fs::rename(temporary, path);
    }
}

/// Wraps a native context model so that a custom product trigger can only move the automatic
/// compaction threshold earlier. Window, output allowance, counting and counter identity remain
/// the native model's.
pub(crate) fn apply(base: Arc<dyn ContextModel>, percent: Option<f64>) -> Arc<dyn ContextModel> {
    match percent {
        Some(percent) if percent != DEFAULT_TRIGGER_PERCENT => {
            Arc::new(TriggeredContext { base, percent })
        }
        _ => base,
    }
}

struct TriggeredContext {
    base: Arc<dyn ContextModel>,
    percent: f64,
}

impl ContextModel for TriggeredContext {
    fn context_window(&self) -> f64 {
        self.base.context_window()
    }
    fn output_tokens(&self) -> f64 {
        self.base.output_tokens()
    }
    fn threshold_tokens(&self) -> f64 {
        let budget = (self.base.context_window() - self.base.output_tokens()).max(0.0);
        self.base
            .threshold_tokens()
            .min(budget * self.percent / 100.0)
    }
    fn count_tokens(&self, request: &ModelRequest) -> f64 {
        self.base.count_tokens(request)
    }
    fn contribution_counter(&self) -> Option<&dyn ContextCounter> {
        self.base.contribution_counter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Facts {
        window: f64,
        output: f64,
        threshold: f64,
    }

    impl ContextModel for Facts {
        fn context_window(&self) -> f64 {
            self.window
        }
        fn output_tokens(&self) -> f64 {
            self.output
        }
        fn threshold_tokens(&self) -> f64 {
            self.threshold
        }
        fn count_tokens(&self, _: &ModelRequest) -> f64 {
            0.0
        }
    }

    fn facts(window: f64, output: f64, threshold: f64) -> Arc<dyn ContextModel> {
        Arc::new(Facts {
            window,
            output,
            threshold,
        })
    }

    fn store() -> AutoCompactionTriggers {
        AutoCompactionTriggers {
            entries: RwLock::new(Entries::default()),
            path: None,
        }
    }

    #[test]
    fn default_and_absent_leave_the_native_threshold() {
        let base = facts(1_000_000.0, 8_000.0, 892_800.0);
        assert_eq!(apply(base.clone(), None).threshold_tokens(), 892_800.0);
        assert_eq!(
            apply(base, Some(DEFAULT_TRIGGER_PERCENT)).threshold_tokens(),
            892_800.0
        );
    }

    #[test]
    fn custom_percent_uses_the_effective_input_budget() {
        let base = facts(70_000.0, 4_000.0, 52_800.0);
        assert_eq!(apply(base, Some(50.0)).threshold_tokens(), 33_000.0);
    }

    #[test]
    fn native_threshold_stays_when_it_is_earlier() {
        let base = facts(70_000.0, 4_000.0, 30_000.0);
        assert_eq!(apply(base, Some(50.0)).threshold_tokens(), 30_000.0);
    }

    #[test]
    fn a_custom_trigger_can_only_lower_the_requested_threshold() {
        let base = facts(1_000_000.0, 8_000.0, 892_800.0);
        assert_eq!(apply(base, Some(95.0)).threshold_tokens(), 892_800.0);
        let base = facts(70_000.0, 4_000.0, 52_800.0);
        assert_eq!(apply(base, Some(95.0)).threshold_tokens(), 52_800.0);
    }

    #[test]
    fn trigger_store_clears_defaults_and_evicts_oldest_sessions() {
        let store = store();
        store.set("a", 50.0);
        store.set("b", 25.0);
        assert_eq!(store.get("a"), Some(50.0));
        store.set("a", DEFAULT_TRIGGER_PERCENT);
        assert_eq!(store.get("a"), None);
        assert_eq!(store.len(), 1);
        for index in 0..CAPACITY {
            store.set(&format!("session-{index}"), 50.0);
        }
        assert_eq!(store.len(), CAPACITY);
        assert_eq!(store.get("b"), None);
    }

    #[test]
    fn persisted_entries_reject_defaults_and_invalid_values() {
        let entries = entries_from_persisted(Persisted {
            version: 1,
            entries: vec![
                ("custom".into(), 50.0),
                ("default".into(), 80.0),
                ("low".into(), 4.0),
                ("high".into(), 96.0),
                ("empty".into(), f64::NAN),
                ("custom".into(), 25.0),
            ],
        });
        assert_eq!(entries.values.get("custom"), Some(&50.0));
        assert_eq!(entries.values.len(), 1);
    }
}
