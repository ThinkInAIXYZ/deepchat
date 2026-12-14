use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde::Serialize;
use std::{
    fs::{self, File},
    io::ErrorKind,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    time::Duration,
};
use uuid::Uuid;

const FILE_NAME: &str = "native-acp-history.sqlite";
const PROMPT_BYTES: usize = 256 * 1024;
const REPLY_BYTES: usize = 1024 * 1024;
// SQLite application_id, ASCII "DACP".
const APP_ID: i64 = 0x44414350;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ACPConversationSummary {
    id: String,
    agent_id: String,
    sequence: i64,
    title: String,
}

#[derive(Serialize)]
pub(crate) struct ACPHistoryTurn {
    id: String,
    sequence: i64,
    prompt: String,
    status: String,
    reply: Option<String>,
}

fn valid_id(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
}

// The session helper writes only after the user has opened an ACP conversation.
// Cold reads never create a database or initialize a peer.
fn open(home: &Path, writable: bool) -> Result<Option<Connection>, ()> {
    let dir = fs::symlink_metadata(home).map_err(|_| ())?;
    if !home.is_absolute() || !dir.is_dir() || dir.mode() & 0o077 != 0 {
        return Err(());
    }
    let path = home.canonicalize().map_err(|_| ())?.join(FILE_NAME);
    if writable {
        // Reserve a private file on first use. Opening and closing an existing database
        // through a non-SQLite fd would release this process's SQLite advisory locks.
        match File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(_) => (),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
            Err(_) => return Err(()),
        }
    }
    let info = match fs::symlink_metadata(&path) {
        Ok(info) => info,
        Err(e) if !writable && e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    if !info.is_file() || info.mode() & 0o077 != 0 || info.nlink() != 1 || info.uid() != dir.uid() {
        return Err(());
    }
    // Our database always uses SQLite's default rollback journal. SQLite can
    // recover a hot journal on a writable connection after a killed writer.
    let db = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| ())?;
    if !writable {
        db.pragma_update(None, "query_only", true).map_err(|_| ())?;
    }
    let current = fs::symlink_metadata(&path).map_err(|_| ())?;
    if (current.dev(), current.ino()) != (info.dev(), info.ino()) {
        return Err(());
    }
    db.busy_timeout(Duration::from_millis(800))
        .map_err(|_| ())?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;")
        .map_err(|_| ())?;
    Ok(Some(db))
}

fn schema(db: &Connection) -> Result<(i64, i64), ()> {
    db.query_row(
        "SELECT application_id, user_version FROM pragma_application_id(), pragma_user_version()",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .map_err(|_| ())
}

pub(crate) struct AcpHistory {
    db: Connection,
    conversation: String,
}

impl AcpHistory {
    pub(crate) fn create(home: &Path, agent: &str, conversation: &str) -> Result<Self, ()> {
        Self::open_internal(home, agent, conversation, false)
    }

    pub(crate) fn open_or_create(home: &Path, agent: &str, conversation: &str) -> Result<Self, ()> {
        Self::open_internal(home, agent, conversation, true)
    }

    fn open_internal(
        home: &Path,
        agent: &str,
        conversation: &str,
        allow_existing: bool,
    ) -> Result<Self, ()> {
        if !valid_id(agent)
            || !valid_id(conversation)
            || home.canonicalize().map_err(|_| ())? != home
        {
            return Err(());
        }
        let mut db = open(home, true)?.ok_or(())?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| ())?;
        match schema(&tx)? {
            (APP_ID, 1) => (),
            (0, 0) => {
                let empty = tx
                    .query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                        r.get::<_, bool>(0)
                    })
                    .map_err(|_| ())?;
                if !empty {
                    return Err(());
                }
                tx.execute_batch("CREATE TABLE conversations (
                    sequence INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, agent_id TEXT NOT NULL, title TEXT
                );
                CREATE TABLE turns (
                    sequence INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, conversation TEXT NOT NULL REFERENCES conversations(id),
                    prompt TEXT NOT NULL, status TEXT NOT NULL CHECK(status IN ('unknown','completed','cancelled')), reply TEXT,
                    CHECK((status = 'completed') = (reply IS NOT NULL))
                );
                CREATE INDEX turns_by_conversation ON turns(conversation, sequence);
                PRAGMA user_version=1;").map_err(|_| ())?;
                tx.pragma_update(None, "application_id", APP_ID)
                    .map_err(|_| ())?;
            }
            _ => return Err(()),
        }
        if allow_existing {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT agent_id FROM conversations WHERE id=?1",
                    [conversation],
                    |row| row.get(0),
                )
                .ok();
            match existing {
                Some(existing_agent) if existing_agent == agent => {}
                Some(_) => return Err(()),
                None => {
                    tx.execute(
                        "INSERT INTO conversations(id,agent_id) VALUES(?1,?2)",
                        [conversation, agent],
                    )
                    .map_err(|_| ())?;
                }
            }
        } else {
            tx.execute(
                "INSERT INTO conversations(id,agent_id) VALUES(?1,?2)",
                [conversation, agent],
            )
            .map_err(|_| ())?;
        }
        tx.commit().map_err(|_| ())?;
        Ok(Self {
            db,
            conversation: conversation.to_owned(),
        })
    }

    pub(crate) fn begin_turn(&mut self, id: &str, prompt: &str) -> Result<(), ()> {
        if !valid_id(id) || prompt.len() > PROMPT_BYTES || prompt.trim().is_empty() {
            return Err(());
        }
        let title: String = prompt
            .trim()
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(96)
            .collect();
        let tx = self.db.transaction().map_err(|_| ())?;
        tx.execute(
            "INSERT INTO turns(id,conversation,prompt,status) VALUES(?1,?2,?3,'unknown')",
            [id, &self.conversation, prompt],
        )
        .map_err(|_| ())?;
        tx.execute(
            "UPDATE conversations SET title=?1 WHERE id=?2 AND title IS NULL",
            [&title, &self.conversation],
        )
        .map_err(|_| ())?;
        tx.commit().map_err(|_| ())
    }

    pub(crate) fn finish_turn(
        &self,
        id: &str,
        status: &str,
        reply: Option<&str>,
    ) -> Result<(), ()> {
        match (status, reply) {
            ("completed", Some(text)) if text.len() <= REPLY_BYTES => (),
            ("cancelled", None) => (),
            _ => return Err(()),
        }
        let changed = self.db.execute(
            "UPDATE turns SET status=?1, reply=?2 WHERE id=?3 AND conversation=?4 AND status='unknown'",
            params![status, reply, id, self.conversation],
        ).map_err(|_| ())?;
        if changed != 1 {
            return Err(());
        }
        Ok(())
    }
}

fn reader(home: &Path) -> Result<Option<Connection>, ()> {
    let db = open(home, false)?;
    if let Some(db) = &db
        && schema(db)? != (APP_ID, 1)
    {
        return Err(());
    }
    Ok(db)
}

pub(crate) fn conversations(
    home: &Path,
    before: Option<u64>,
) -> Result<Vec<ACPConversationSummary>, ()> {
    let Some(db) = reader(home)? else {
        return Ok(vec![]);
    };
    let before = before.and_then(|value| i64::try_from(value).ok());
    let mut statement = db
        .prepare(
            "SELECT id, agent_id, sequence, title FROM conversations
         WHERE title IS NOT NULL AND (?1 IS NULL OR sequence < ?1)
         ORDER BY sequence DESC LIMIT 100",
        )
        .map_err(|_| ())?;
    statement
        .query_map([before], |row| {
            Ok(ACPConversationSummary {
                id: row.get(0)?,
                agent_id: row.get(1)?,
                sequence: row.get(2)?,
                title: row.get(3)?,
            })
        })
        .map_err(|_| ())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ())
}

pub(crate) fn turns(
    home: &Path,
    conversation_id: &str,
    after: u64,
) -> Result<Vec<ACPHistoryTurn>, ()> {
    if !valid_id(conversation_id) {
        return Err(());
    }
    let Some(db) = reader(home)? else {
        return Ok(vec![]);
    };
    let mut statement = db
        .prepare(
            "SELECT id, sequence, prompt, status, reply FROM turns
         WHERE conversation=?1 AND sequence>?2 ORDER BY sequence LIMIT 4",
        )
        .map_err(|_| ())?;
    statement
        .query_map(
            params![conversation_id, i64::try_from(after).unwrap_or(i64::MAX)],
            |row| {
                Ok(ACPHistoryTurn {
                    id: row.get(0)?,
                    sequence: row.get(1)?,
                    prompt: row.get(2)?,
                    status: row.get(3)?,
                    reply: row.get(4)?,
                })
            },
        )
        .map_err(|_| ())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;

    #[test]
    fn recovers_completed_cancelled_and_unconfirmed_turns_by_conversation() {
        let id = || Uuid::new_v4().to_string();
        let path = std::env::temp_dir().canonicalize().unwrap().join(id());
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let agent = id();
        let conversation = id();
        let first = id();
        assert!(conversations(&path, None).unwrap().is_empty());
        assert!(!path.join(FILE_NAME).exists());
        let mut history = AcpHistory::create(&path, &agent, &conversation).unwrap();
        assert!(conversations(&path, None).unwrap().is_empty());
        assert!(AcpHistory::create(&path, &agent, &conversation).is_err());
        history.begin_turn(&first, "First\nline").unwrap();
        assert!(history.begin_turn(&first, "different").is_err());
        history
            .finish_turn(&first, "completed", Some("answer"))
            .unwrap();
        assert!(history.finish_turn(&first, "cancelled", None).is_err());
        let second = id();
        history.begin_turn(&second, "Stop me").unwrap();
        history.finish_turn(&second, "cancelled", None).unwrap();
        for _ in 0..3 {
            history.begin_turn(&id(), "Pending").unwrap();
        }
        drop(history);
        let entries = conversations(&path, None).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            (&entries[0].id, &entries[0].agent_id),
            (&conversation, &agent)
        );
        assert_eq!(entries[0].title, "First");
        assert!(
            conversations(&path, Some(entries[0].sequence.try_into().unwrap()))
                .unwrap()
                .is_empty()
        );
        let page = turns(&path, &conversation, 0).unwrap();
        assert_eq!(page.len(), 4);
        assert_eq!(page[0].reply.as_deref(), Some("answer"));
        assert_eq!(page[0].prompt, "First\nline");
        assert_eq!(page[1].status, "cancelled");
        assert_eq!(page[2].status, "unknown");
        assert_eq!(
            turns(&path, &conversation, page[3].sequence.try_into().unwrap())
                .unwrap()
                .len(),
            1
        );
        assert!(turns(&path, &id(), 0).unwrap().is_empty());
        fs::remove_dir_all(path).unwrap();
    }
}
