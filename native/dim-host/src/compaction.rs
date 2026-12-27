use dim_agent_capabilities::host::{ContextCounter, ContextModel};
use dim_agent_types::ModelRequest;
use std::{
    collections::{HashMap, VecDeque},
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
    values: HashMap<String, Option<f64>>,
    order: VecDeque<String>,
}

/// Per-Session trigger percentages supplied by the product. The value is a percentage of the
/// effective input budget (context window minus output allowance); the native threshold still
/// wins when it is earlier.
#[derive(Default)]
pub(crate) struct AutoCompactionTriggers {
    entries: RwLock<Entries>,
}

impl AutoCompactionTriggers {
    /// Stores a custom trigger, or removes the override when the product default is selected.
    pub(crate) fn set(&self, session: &str, percent: f64) {
        let mut entries = self.entries.write().unwrap();
        let value = (percent != DEFAULT_TRIGGER_PERCENT).then_some(percent);
        if entries.values.insert(session.to_owned(), value).is_none() {
            entries.order.push_back(session.to_owned());
            while entries.order.len() > CAPACITY {
                if let Some(oldest) = entries.order.pop_front() {
                    entries.values.remove(&oldest);
                }
            }
        }
    }

    /// The override for one Session, if this host still remembers it. `Some(None)` means the
    /// Session was explicitly configured with the native default.
    pub(crate) fn get(&self, session: &str) -> Option<Option<f64>> {
        self.entries.read().unwrap().values.get(session).copied()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.read().unwrap().values.len()
    }
}

/// A revision carried in the existing typed run id. It lets a restarted or evicted host recover
/// the Session's trigger from the persisted native configuration.
pub(crate) fn revision(percent: f64) -> String {
    format!("auto-compaction/v1:{percent}")
}

pub(crate) fn from_revision(value: &str) -> Option<f64> {
    let percent = value
        .strip_prefix("auto-compaction/v1:")?
        .parse::<f64>()
        .ok()?;
    (percent.is_finite() && (5.0..=95.0).contains(&percent) && percent != DEFAULT_TRIGGER_PERCENT)
        .then_some(percent)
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
        let store = AutoCompactionTriggers::default();
        store.set("a", 50.0);
        store.set("b", 25.0);
        assert_eq!(store.get("a"), Some(Some(50.0)));
        store.set("a", DEFAULT_TRIGGER_PERCENT);
        assert_eq!(store.get("a"), Some(None));
        assert_eq!(store.len(), 2);
        for index in 0..CAPACITY {
            store.set(&format!("session-{index}"), 50.0);
        }
        assert_eq!(store.len(), CAPACITY);
        assert_eq!(store.get("b"), None);
    }

    #[test]
    fn revision_recovers_only_custom_triggers() {
        assert_eq!(from_revision(&revision(50.0)), Some(50.0));
        assert_eq!(from_revision(&revision(5.0)), Some(5.0));
        assert_eq!(from_revision(&revision(95.0)), Some(95.0));
        assert_eq!(from_revision(&revision(80.0)), None);
        assert_eq!(from_revision("auto-compaction/v1:4"), None);
        assert_eq!(from_revision("auto-compaction/v1:96"), None);
        assert_eq!(from_revision("auto-compaction/v1:NaN"), None);
        assert_eq!(from_revision("other:50"), None);
    }
}
