function replace(source, before, after) {
  if (source.split(before).length !== 2) throw new Error('Native desktop visibility seam changed')
  return source.replace(before, after)
}

export function patchDesktopVisibilityCatalog(source) {
  source = replace(
    source,
    `            let mut sql = format!(\n                "SELECT c.session_id`,
    `            let joins = super::timeline::desktop_history_visibility_joins("c.session_id");
            let visible = super::timeline::desktop_history_visible_sql("c.session_id");
            let mut sql = format!(
                "SELECT c.session_id`
  )
  return replace(
    source,
    `                 WHERE o.protocol_version<=?1`,
    `                 {joins}\n                 WHERE ({visible}) AND o.protocol_version<=?1`
  )
}

export function patchDesktopVisibilityExport(source) {
  return replace(
    source,
    `        .run(move |connection| {
            connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM agent_sessions WHERE session_id = ?1)",`,
    `        .run(move |connection| {
            let sql = if super::timeline::has_settings_documents(connection)? {
                format!(
                    "SELECT EXISTS(SELECT 1 FROM agent_sessions s {} WHERE s.session_id = ?1 AND ({}))",
                    super::timeline::desktop_history_visibility_joins("s.session_id"),
                    super::timeline::desktop_history_visible_sql("s.session_id"),
                )
            } else {
                "SELECT EXISTS(SELECT 1 FROM agent_sessions WHERE session_id = ?1)".into()
            };
            connection
                .query_row(
                    &sql,`
  )
}
