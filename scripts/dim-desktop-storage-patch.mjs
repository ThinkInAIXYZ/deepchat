function replaceOnce(source, before, after) {
  if (source.split(before).length !== 2) throw new Error('Pinned desktop history storage seam changed')
  return source.replace(before, after)
}

const fence = `
// A desktop extension, not a Dim schema upgrade. Earlier builds compare the
// complete on-disk schema and must refuse a store with private generations.
const DESKTOP_HISTORY_FENCE: &str = "deepchat_native_history_profile";
const DESKTOP_HISTORY_FENCE_SQL: &str = "CREATE TABLE deepchat_native_history_profile (reserved INTEGER CHECK (0))";
pub(super) const DESKTOP_HISTORY_NAMESPACE: &str = "deepchat/internal/history-v1";

pub(super) fn has_desktop_history_records(connection: &Connection) -> Result<bool> {
    let has_settings: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'settings_documents')",
        [],
        |row| row.get(0),
    ).map_err(storage)?;
    if !has_settings {
        return Ok(false);
    }
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM settings_documents WHERE source >= ?1 AND source < ?2)",
        rusqlite::params![format!("{DESKTOP_HISTORY_NAMESPACE}/"), format!("{DESKTOP_HISTORY_NAMESPACE}0")],
        |row| row.get(0),
    ).map_err(storage)
}

impl SqliteStorage {
    /// Only the production storage plugin with private IPC can create a fence.
    /// The caller places the DDL and the first history records in one transaction.
    pub(super) fn ensure_desktop_history_fence(&self, connection: &Connection) -> Result<()> {
        if !self.desktop_history_enabled {
            return Err(storage("Native conversation generations require the private desktop runtime"));
        }
        // At startup the exact schema was checked. IF NOT EXISTS allows later
        // reservations in the same open database without rewriting the marker.
        let sql = DESKTOP_HISTORY_FENCE_SQL.replacen("CREATE TABLE ", "CREATE TABLE IF NOT EXISTS ", 1);
        connection.execute_batch(&sql).map_err(storage)
    }
}
`

export function patchDesktopHistoryStorage(source) {
  source = replaceOnce(
    source,
    '    upgraded_from: Option<u32>,\n}',
    '    upgraded_from: Option<u32>,\n    desktop_history_enabled: bool,\n}'
  )
  source = replaceOnce(
    source,
    `        Self::open_reporting(path, None)
    }
    /// Opens the store; with \`ctx\`, a format upgrade reports its progress to
    /// that plugin's opening and keeps the CLI's progress note current.
    pub(crate) fn open_reporting(path: PathBuf, ctx: Option<&Ctx>) -> Result<Arc<Self>> {`,
    `        Self::open_reporting(path, None, false)
    }
    /// Opens the store; with \`ctx\`, a format upgrade reports its progress to
    /// that plugin's opening and keeps the CLI's progress note current.
    fn open_reporting(path: PathBuf, ctx: Option<&Ctx>, desktop_history_enabled: bool) -> Result<Arc<Self>> {`
  )
  source = replaceOnce(
    source,
    '        let actual = schema(&connection)?;\n        let unsupported_version = || {',
    `        let mut actual = schema(&connection)?;
        let history_fence = actual.iter().position(|(name, _)| name == DESKTOP_HISTORY_FENCE);
        if let Some(fence) = history_fence {
            if !desktop_history_enabled || actual[fence].1 != DESKTOP_HISTORY_FENCE_SQL {
                return Err(storage("Native conversation generations require a compatible private desktop runtime"));
            }
            actual.remove(fence);
            if known_format(&actual) != Some(FORMAT) {
                return Err(storage("Unsupported native conversation history schema; the database was preserved"));
            }
        }
        let unsupported_version = || {`
  )
  source = replaceOnce(
    source,
    '        } else if let Some(version) = known_format(&actual) {\n            let markers = markers(&connection)?;',
    `        } else if let Some(version) = known_format(&actual) {
            if history_fence.is_none() && has_desktop_history_records(&connection)? {
                return Err(storage("Native conversation history is missing its format fence; the database was preserved"));
            }
            let markers = markers(&connection)?;`
  )
  source = replaceOnce(
    source,
    '            upgraded_from,\n        }))',
    '            upgraded_from,\n            desktop_history_enabled,\n        }))'
  )
  source = replaceOnce(
    source,
    '        if markers(&connection)? != [i64::from(format)] {',
    '        if markers(&connection)? != [i64::from(format)] || has_desktop_history_records(&connection)? {'
  )
  source = replaceOnce(
    source,
    '                upgraded_from: None,\n            }),',
    '                upgraded_from: None,\n                desktop_history_enabled: false,\n            }),'
  )
  source = replaceOnce(
    source,
    '        || markers(&connection)? != [i64::from(FORMAT)]\n    {',
    '        || markers(&connection)? != [i64::from(FORMAT)]\n        || has_desktop_history_records(&connection)?\n    {'
  )
  source = replaceOnce(
    source,
    '            SqliteStorage::open_reporting(path, Some(&reports))',
    `            SqliteStorage::open_reporting(path, Some(&reports), crate::transport::in_process_unix_clients_required())`
  )
  return source + fence
}
