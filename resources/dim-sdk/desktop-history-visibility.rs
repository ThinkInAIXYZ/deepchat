// Included in storage/timeline.rs. This is a transport visibility rule,
// independent of origin or whether an AgentIndex happens to know the row.
// With no desktop mapping, ordinary Runtime Session IDs pass unchanged.
pub(super) fn desktop_history_visible_sql(id: &str) -> String {
    // A generated physical id first resolves through its reverse mapping. A
    // product with no generation record still names its original physical id.
    // Comparing with NULL safely hides malformed/incomplete mapping documents.
    format!(
        "(CASE WHEN dp.source IS NULL THEN CASE WHEN dr.source IS NULL THEN {id} END \
         WHEN dr.source IS NOT NULL AND json_valid(dp.document) THEN \
           CASE WHEN json_type(dp.document, '$.generation') = 'integer' \
                     AND json_extract(dp.document, '$.generation') > 0 \
                THEN json_extract(dp.document, '$.physical_id') END \
         END) = {id}"
    )
}

// `id` is a SQL expression chosen by callers, never request text.
pub(super) fn desktop_history_visibility_joins(id: &str) -> String {
    format!(
        "LEFT JOIN settings_documents dr ON dr.source = '{DESKTOP_HISTORY_NAMESPACE}/physical/' || {id} \
         LEFT JOIN settings_documents dp ON dp.source = '{DESKTOP_HISTORY_NAMESPACE}/product/' || \
         CASE WHEN dr.source IS NULL THEN {id} WHEN json_valid(dr.document) THEN json_extract(dr.document, '$') END"
    )
}

pub(super) fn has_settings_documents(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'settings_documents')",
        [],
        |row| row.get(0),
    )
    .map_err(error)
}

impl SessionStore {
    /// A legacy bundle cannot preserve stable aliases or their receipts. Its
    /// importer/exporter must refuse a profile with any desktop generations.
    pub async fn has_desktop_history(&self) -> Result<bool> {
        self.timeline
            .db
            .run_read(move |db| {
                if !has_settings_documents(db)? {
                    return Ok(false);
                }
                db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM settings_documents WHERE source >= ?1 AND source < ?2)",
                    params![
                        format!("{DESKTOP_HISTORY_NAMESPACE}/"),
                        format!("{DESKTOP_HISTORY_NAMESPACE}0"),
                    ],
                    |row| row.get(0),
                )
                .map_err(error)
            })
            .await
    }
}
