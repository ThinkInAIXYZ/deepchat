use dim_agent_types::TimelinePosition;
use serde::{Deserialize, Serialize};
use std::marker::PhantomData;

mod evaluate;
mod properties;
pub use evaluate::{
    evaluate_timeline_query, evaluate_timeline_query_with_filter, text_candidate_terms,
};
pub use properties::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimelineQueryScope {
    Branch,
    Chain,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimelineQueryDirection {
    #[default]
    Ascending,
    Descending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowQuery;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScalarQuery;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NonEmptyGroups {
    first: String,
    rest: Vec<String>,
}

impl NonEmptyGroups {
    pub fn one(field: impl Into<String>) -> Self {
        Self {
            first: field.into(),
            rest: Vec::new(),
        }
    }

    pub fn new(first: impl Into<String>, rest: Vec<String>) -> Self {
        Self {
            first: first.into(),
            rest,
        }
    }

    fn into_vec(self) -> Vec<String> {
        let mut fields = Vec::with_capacity(1 + self.rest.len());
        fields.push(self.first);
        fields.extend(self.rest);
        fields
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventOrder {
    pub key: EventOrderKey,
    pub direction: TimelineQueryDirection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventOrderKey {
    Position,
    Field { path: String },
}

impl From<EventOrder> for QueryOrder {
    fn from(order: EventOrder) -> Self {
        Self {
            key: match order.key {
                EventOrderKey::Position => QueryOrderKey::Position,
                EventOrderKey::Field { path } => QueryOrderKey::Field { path },
            },
            direction: order.direction,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupedCountOrder {
    pub key: GroupedCountOrderKey,
    pub direction: TimelineQueryDirection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupedCountOrderKey {
    Field { path: String },
    Count,
}

impl From<GroupedCountOrder> for QueryOrder {
    fn from(order: GroupedCountOrder) -> Self {
        Self {
            key: match order.key {
                GroupedCountOrderKey::Field { path } => QueryOrderKey::Field { path },
                GroupedCountOrderKey::Count => QueryOrderKey::Count,
            },
            direction: order.direction,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScalarQuerySpec {
    Count {
        filter: Option<QueryFilter>,
    },
    Exists {
        filter: Option<QueryFilter>,
    },
    Characters {
        field: String,
        filter: Option<QueryFilter>,
    },
}

impl From<ScalarQuerySpec> for QuerySpec {
    fn from(spec: ScalarQuerySpec) -> Self {
        match spec {
            ScalarQuerySpec::Count { filter } => Self {
                filter,
                select: QuerySelect::Count,
                group_by: Vec::new(),
                pick: None,
                order_by: Vec::new(),
            },
            ScalarQuerySpec::Exists { filter } => Self {
                filter,
                select: QuerySelect::Exists,
                group_by: Vec::new(),
                pick: None,
                order_by: Vec::new(),
            },
            ScalarQuerySpec::Characters { field, filter } => Self {
                filter,
                select: QuerySelect::Characters { field },
                group_by: Vec::new(),
                pick: None,
                order_by: Vec::new(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RowQuerySpec {
    Events {
        filter: Option<QueryFilter>,
        pick: Option<QueryPick>,
        order_by: Vec<EventOrder>,
    },
    Fields {
        filter: Option<QueryFilter>,
        fields: Vec<String>,
        pick: Option<QueryPick>,
        order_by: Vec<EventOrder>,
    },
    GroupedEvents {
        filter: Option<QueryFilter>,
        group_by: NonEmptyGroups,
        pick: QueryPick,
        order_by: Vec<EventOrder>,
    },
    GroupedFields {
        filter: Option<QueryFilter>,
        fields: Vec<String>,
        group_by: NonEmptyGroups,
        pick: QueryPick,
        order_by: Vec<EventOrder>,
    },
    GroupedCount {
        filter: Option<QueryFilter>,
        group_by: NonEmptyGroups,
        order_by: Vec<GroupedCountOrder>,
    },
}

impl From<RowQuerySpec> for QuerySpec {
    fn from(spec: RowQuerySpec) -> Self {
        match spec {
            RowQuerySpec::Events {
                filter,
                pick,
                order_by,
            } => Self {
                filter,
                select: QuerySelect::Events,
                group_by: Vec::new(),
                pick,
                order_by: order_by.into_iter().map(Into::into).collect(),
            },
            RowQuerySpec::Fields {
                filter,
                fields,
                pick,
                order_by,
            } => Self {
                filter,
                select: QuerySelect::Fields { fields },
                group_by: Vec::new(),
                pick,
                order_by: order_by.into_iter().map(Into::into).collect(),
            },
            RowQuerySpec::GroupedEvents {
                filter,
                group_by,
                pick,
                order_by,
            } => Self {
                filter,
                select: QuerySelect::Events,
                group_by: group_by.into_vec(),
                pick: Some(pick),
                order_by: order_by.into_iter().map(Into::into).collect(),
            },
            RowQuerySpec::GroupedFields {
                filter,
                fields,
                group_by,
                pick,
                order_by,
            } => Self {
                filter,
                select: QuerySelect::Fields { fields },
                group_by: group_by.into_vec(),
                pick: Some(pick),
                order_by: order_by.into_iter().map(Into::into).collect(),
            },
            RowQuerySpec::GroupedCount {
                filter,
                group_by,
                order_by,
            } => Self {
                filter,
                select: QuerySelect::Count,
                group_by: group_by.into_vec(),
                pick: None,
                order_by: order_by.into_iter().map(Into::into).collect(),
            },
        }
    }
}

/// ```compile_fail
/// use dim_agent_runtime::{NonEmptyGroups, RowQuerySpec, TypedQuery};
/// let _ = TypedQuery::scalar(RowQuerySpec::GroupedCount {
///     filter: None,
///     group_by: NonEmptyGroups::one("kind"),
///     order_by: Vec::new(),
/// });
/// ```
/// ```compile_fail
/// use dim_agent_runtime::{QueryPage, ScalarQuerySpec, TypedQuery};
/// let page = QueryPage { limit: std::num::NonZeroU64::MIN, after: None };
/// let _ = TypedQuery::rows(ScalarQuerySpec::Count { filter: None }, page);
/// ```
/// ```compile_fail
/// use dim_agent_runtime::{Agent, NonEmptyGroups, QueryPage, TimelineReadScope, TypedQuery};
/// async fn check(agent: &Agent, scope: &TimelineReadScope) {
///     let page = QueryPage { limit: std::num::NonZeroU64::MIN, after: None };
///     let query = TypedQuery::grouped_count(NonEmptyGroups::one("kind"), None, Vec::new(), page);
///     let _ = agent.query_scalar(scope, query).await;
/// }
/// ```
/// ```compile_fail
/// use dim_agent_runtime::{Agent, TimelineReadScope, TypedQuery};
/// async fn check(agent: &Agent, scope: &TimelineReadScope) {
///     let _ = agent.query_rows(scope, TypedQuery::count(None)).await;
/// }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct TypedQuery<K> {
    spec: QuerySpec,
    page: Option<QueryPage>,
    kind: PhantomData<K>,
}

impl TypedQuery<RowQuery> {
    pub fn rows(spec: RowQuerySpec, page: QueryPage) -> Self {
        Self {
            spec: spec.into(),
            page: Some(page),
            kind: PhantomData,
        }
    }

    pub fn events(filter: Option<QueryFilter>, page: QueryPage) -> Self {
        Self::rows(
            RowQuerySpec::Events {
                filter,
                pick: None,
                order_by: Vec::new(),
            },
            page,
        )
    }

    pub fn grouped_count(
        group_by: NonEmptyGroups,
        filter: Option<QueryFilter>,
        order_by: Vec<GroupedCountOrder>,
        page: QueryPage,
    ) -> Self {
        Self::rows(
            RowQuerySpec::GroupedCount {
                filter,
                group_by,
                order_by,
            },
            page,
        )
    }

    pub fn required_page(&self) -> &QueryPage {
        self.page.as_ref().expect("row query holds a page")
    }
}

impl TypedQuery<ScalarQuery> {
    pub fn scalar(spec: ScalarQuerySpec) -> Self {
        Self {
            spec: spec.into(),
            page: None,
            kind: PhantomData,
        }
    }

    pub fn count(filter: Option<QueryFilter>) -> Self {
        Self::scalar(ScalarQuerySpec::Count { filter })
    }

    pub fn exists(filter: Option<QueryFilter>) -> Self {
        Self::scalar(ScalarQuerySpec::Exists { filter })
    }

    pub fn characters(field: impl Into<String>, filter: Option<QueryFilter>) -> Self {
        Self::scalar(ScalarQuerySpec::Characters {
            field: field.into(),
            filter,
        })
    }
}

impl<K> TypedQuery<K> {
    pub fn spec(&self) -> &QuerySpec {
        &self.spec
    }

    pub fn page(&self) -> Option<&QueryPage> {
        self.page.as_ref()
    }

    pub fn into_parts(self) -> (QuerySpec, Option<QueryPage>) {
        (self.spec, self.page)
    }

    pub fn into_timeline_query(
        self,
        scope: TimelineQueryScope,
        from: Option<TimelinePosition>,
        through: Option<u64>,
    ) -> TimelineQuery {
        TimelineQuery {
            scope,
            from,
            through,
            include_publishing: false,
            query: self.spec,
            page: self.page,
        }
    }
}
