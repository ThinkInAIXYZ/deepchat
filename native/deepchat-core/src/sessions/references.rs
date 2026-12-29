//! Bounded desktop transcript reads for Dim. Only a committed operator
//! reference grants access to another session, and only until its next reset.
use super::{
    Connection, OptionalExtension, SessionService, Value, extract_message_display_text,
    finalize_message_record, json, params, read_raw_message_row,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const PREVIEW: usize = 800;
const DETAIL: usize = 8192;
const STALE: &str = "Session unavailable or reset. Ask the user for a fresh @session reference.";
const INVALID: &str = "Invalid read_session arguments for this action";
const CURSOR_ERROR: &str = "Session or query changed. Restart the read without a cursor.";
const READABLE: &str = "FROM deepchat_messages WHERE session_id=?1
    AND role IN ('user','assistant') AND status IN ('sent','error')
    AND (?2 IS NULL OR role=?2)
    AND (CASE WHEN json_valid(metadata) THEN json_extract(metadata,'$.messageType') END) IS NOT 'compaction'";
const FIELDS: &str =
    "id,session_id,order_seq,role,content,status,is_context_edge,metadata,created_at,updated_at";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    action: String,
    session_id: Option<String>,
    role: Option<String>,
    query: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
    message_id: Option<String>,
    before: Option<u8>,
    after: Option<u8>,
    offset: Option<usize>,
    revision: Option<String>,
}

type Position = (i64, String);

#[derive(Serialize, Deserialize)]
struct Cursor {
    scope: String,
    end: Position,
    last: Position,
}

pub(super) fn reset_if_empty(db: &Connection, sid: &str) -> Result<(), String> {
    db.execute(
        "INSERT INTO session_reference_epochs(session_id,epoch)
         SELECT ?1,?2 WHERE NOT EXISTS(SELECT 1 FROM deepchat_messages WHERE session_id=?1)
         ON CONFLICT(session_id) DO UPDATE SET epoch=excluded.epoch",
        params![sid, format!("native:{}", uuid::Uuid::new_v4())],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

// Electron read the identity from the first tape anchor before it introduced
// session_reference_epochs. An explicit epoch (including a reset) always wins.
fn anchor_epoch(
    sid: &str,
    meta: &str,
    provenance: Option<String>,
    payload: &str,
    created_at: i64,
) -> Option<String> {
    let metadata = serde_json::from_str::<Value>(meta).ok()?;
    if let Some(value) = metadata.as_object()?.get("tapeIncarnationId") {
        let value = value.as_str()?;
        let id = uuid::Uuid::try_parse(value).ok()?;
        return (id.get_variant() == uuid::Variant::RFC4122
            && (1..=8).contains(&id.get_version_num())
            && id.to_string() == value)
            .then(|| value.to_owned());
    }
    // Match Electron's computeTapeIdentity for anchors predating the UUID.
    let row = json!([
        sid,
        1,
        "anchor",
        "session/start",
        "session",
        sid,
        0,
        provenance,
        payload,
        meta,
        created_at
    ]);
    Some(format!("legacy:{:x}", Sha256::digest(row.to_string())))
}

pub(super) fn source(db: &Connection, sid: &str) -> Result<Value, String> {
    db.query_row(
        "SELECT substr(s.title,1,1024),s.project_dir,e.epoch,s.created_at,
                t.meta_json,t.provenance_key,t.payload_json,t.created_at
         FROM new_sessions s LEFT JOIN session_reference_epochs e ON e.session_id=s.id
         LEFT JOIN deepchat_tape_entries t ON e.epoch IS NULL AND t.session_id=s.id
           AND t.entry_id=1 AND t.kind='anchor' AND t.name='session/start'
           AND t.source_type='session' AND t.source_id=t.session_id AND t.source_seq=0
         WHERE s.id=?1 AND s.is_draft=0 AND s.session_kind='regular'",
        [sid],
        |row| {
            let epoch = if let Some(epoch) = row.get::<_, Option<String>>(2)? {
                epoch
            } else if let Some(meta) = row.get::<_, Option<String>>(4)? {
                let Some(epoch) = anchor_epoch(
                    sid,
                    &meta,
                    row.get(5)?,
                    &row.get::<_, String>(6)?,
                    row.get(7)?,
                ) else {
                    return Ok(None);
                };
                epoch
            } else {
                format!("inc-{sid}-{}", row.get::<_, i64>(3)?)
            };
            Ok(Some(json!({
                "sessionId": sid,
                "title": row.get::<_, String>(0)?,
                "projectDir": row.get::<_, Option<String>>(1)?,
                "tapeIncarnationId": epoch,
            })))
        },
    )
    .optional()
    .map_err(|e| e.to_string())?
    .flatten()
    .ok_or_else(|| STALE.into())
}

// A transcript edit can move or remove a grant. Only a fresh operator input
// can authorize another source or a new incarnation of a reset session.
pub(super) fn edited_items(original: &Value, edited: &Value) -> Result<Value, String> {
    let mut items = edited.as_array().ok_or("Expected inline items")?.clone();
    for item in items.iter_mut().filter(|item| item["type"] == "session") {
        let grant = original
            .as_array()
            .into_iter()
            .flatten()
            .find(|source| {
                source["type"] == "session"
                    && source["sessionId"] == item["sessionId"]
                    && source["tapeIncarnationId"] == item["tapeIncarnationId"]
            })
            .ok_or(
                "Edited message contains a session reference that was not originally granted.",
            )?;
        let offset = item["offset"].clone();
        *item = grant.clone();
        item["offset"] = offset;
    }
    Ok(Value::Array(items))
}

impl SessionService {
    pub(crate) fn read_session(&self, caller: &str, args: &Value) -> Result<Value, String> {
        let req = Request::parse(args)?;
        let sid = req.session_id.as_deref().unwrap_or(caller);
        self.database(|db| {
            // Resolve, authorize and read in a single snapshot. Neither a session
            // ID in model text nor a continuation cursor is a grant.
            let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
            let source = source(&tx, sid)?;
            let authorized: bool = tx.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM new_sessions s JOIN deepchat_sessions d ON d.id=s.id
                    WHERE s.id=?1 AND s.is_draft=0 AND s.session_kind='regular'
                 ) AND (?1=?2 OR EXISTS(
                    SELECT 1 FROM deepchat_messages m,
                    json_each(CASE WHEN json_valid(m.content) THEN m.content ELSE '{}' END,'$.inlineItems') item
                    WHERE m.session_id=?1 AND m.role='user' AND m.status='sent'
                      AND coalesce(json_extract(CASE WHEN json_valid(m.metadata) THEN m.metadata END,'$.dim.nonOperator'),0)=0
                      AND item.type='object' AND typeof(item.key)='integer'
                      AND json_extract(item.value,'$.type')='session'
                      AND json_extract(item.value,'$.sessionId')=?2
                      AND json_extract(item.value,'$.tapeIncarnationId')=?3
                 ))",
                params![caller, sid, source["tapeIncarnationId"].as_str()],
                |row| row.get(0),
            ).map_err(|e| e.to_string())?;
            if !authorized {
                return Err(STALE.into());
            }
            let result = match req.action.as_str() {
                "message" => req.detail(&tx, sid, &source),
                "context" => req.context(&tx, sid, &source),
                _ => req.page(&tx, sid, &source),
            }?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(result)
        })
    }
}

impl Request {
    fn parse(args: &Value) -> Result<Self, String> {
        let mut req: Self = serde_json::from_value(args.clone()).map_err(|_| INVALID)?;
        let page = matches!(req.action.as_str(), "messages" | "search");
        let detail = req.action == "message";
        let context = req.action == "context";
        if let Some(query) = &mut req.query {
            *query = query.trim().to_lowercase();
        }
        let valid = |s: &Option<String>, max| {
            s.as_ref()
                .is_none_or(|v| !v.is_empty() && v.chars().count() <= max)
        };
        if !args
            .as_object()
            .is_some_and(|v| v.values().all(|x| !x.is_null()))
            || !(page || detail || context)
            || !valid(&req.session_id, 256)
            || !valid(&req.message_id, 256)
            || !valid(&req.cursor, 4096)
            || !valid(&req.revision, 4096)
            || !valid(&req.query, 500)
            || !matches!(req.role.as_deref(), None | Some("user" | "assistant"))
            || (req.query.is_some() != (req.action == "search"))
            || (req.message_id.is_some() == page)
            || (!page && (req.cursor.is_some() || req.limit.is_some()))
            || (!context && (req.before.is_some() || req.after.is_some()))
            || (!detail && (req.offset.is_some() || req.revision.is_some()))
            || !(1..=20).contains(&req.limit.unwrap_or(20))
            || req.before.unwrap_or(0) > 5
            || req.after.unwrap_or(0) > 5
            || (req.offset.unwrap_or(0) > 0 && req.revision.is_none())
        {
            return Err(INVALID.into());
        }
        Ok(req)
    }

    fn center(&self, db: &Connection, sid: &str) -> Result<Value, String> {
        let raw = db
            .query_row(
                &format!("SELECT {FIELDS} {READABLE} AND id=?3"),
                params![sid, self.role, self.message_id],
                read_raw_message_row,
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or("Message is unavailable for this session and role")?;
        Ok(finalize_message_record(db, raw))
    }

    fn detail(&self, db: &Connection, sid: &str, source: &Value) -> Result<Value, String> {
        let msg = self.center(db, sid)?;
        let text = msg["content"].as_str().ok_or(INVALID)?;
        if text.contains('\0') {
            return Err("Cannot read a message containing NUL".into());
        }
        let offset = self.offset.unwrap_or(0);
        let revision = format!(
            "{}/{:x}",
            source["tapeIncarnationId"].as_str().ok_or(STALE)?,
            Sha256::digest(text)
        );
        if self.revision.as_ref().is_some_and(|r| *r != revision) {
            return Err("Message changed. Restart at offset zero.".into());
        }
        let total = text.chars().count();
        if offset > total {
            return Err(INVALID.into());
        }
        let chunk: String = text.chars().skip(offset).take(DETAIL).collect();
        let next = (offset + DETAIL).min(total);
        let format = if serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok() {
            "stored_message_json"
        } else {
            "text"
        };
        Ok(json!({
            "source": source,
            "message": {
                "messageId": msg["id"], "role": msg["role"], "status": msg["status"],
                "orderSeq": msg["orderSeq"], "content": chunk, "totalCharacters": total,
                "format": format, "revision": revision, "offset": offset, "nextOffset": next
            },
            "hasMore": next < total, "maxCharacters": DETAIL, "offsetUnit": "unicode_code_points"
        }))
    }

    fn context(&self, db: &Connection, sid: &str, source: &Value) -> Result<Value, String> {
        let center = self.center(db, sid)?;
        let neighbors = |before: bool| -> Result<Vec<Value>, String> {
            let (op, order, limit) = if before {
                ("<", "DESC", self.before)
            } else {
                (">", "ASC", self.after)
            };
            let sql = format!(
                "SELECT {FIELDS} {READABLE} AND (order_seq,id){op}(?3,?4)
                 ORDER BY order_seq {order},id {order} LIMIT ?5"
            );
            let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(
                    params![
                        sid,
                        self.role,
                        center["orderSeq"].as_i64(),
                        self.message_id,
                        limit.unwrap_or(3)
                    ],
                    read_raw_message_row,
                )
                .map_err(|e| e.to_string())?;
            let mut items = Vec::new();
            for row in rows {
                let msg = finalize_message_record(db, row.map_err(|e| e.to_string())?);
                items.push(preview(&msg, None).ok_or(INVALID)?);
            }
            Ok(items)
        };
        let mut items = neighbors(true)?;
        items.reverse();
        items.push(preview(&center, None).ok_or(INVALID)?);
        items.extend(neighbors(false)?);
        Ok(json!({
            "source": source, "items": items,
            "previewFormat": "search_text", "previewMaxCharacters": PREVIEW
        }))
    }

    fn page(&self, db: &Connection, sid: &str, source: &Value) -> Result<Value, String> {
        let scope = json!([
            sid,
            source["tapeIncarnationId"],
            self.action,
            self.role,
            self.query
        ]);
        let scope = format!("{:x}", Sha256::digest(scope.to_string()));
        let (end, last) = if let Some(encoded) = &self.cursor {
            let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| CURSOR_ERROR)?;
            let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| CURSOR_ERROR)?;
            if cursor.scope != scope || cursor.last >= cursor.end {
                return Err(CURSOR_ERROR.into());
            }
            let sql = format!("SELECT 1 {READABLE} AND order_seq=?3 AND id=?4");
            let mut check = db.prepare(&sql).map_err(|e| e.to_string())?;
            for (order, id) in [&cursor.end, &cursor.last] {
                if !check
                    .exists(params![sid, self.role, order, id])
                    .map_err(|e| e.to_string())?
                {
                    return Err(CURSOR_ERROR.into());
                }
            }
            (cursor.end, cursor.last)
        } else {
            let sql =
                format!("SELECT order_seq,id {READABLE} ORDER BY order_seq DESC,id DESC LIMIT 1");
            let end = db
                .query_row(&sql, params![sid, self.role], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()
                .map_err(|e| e.to_string())?
                .unwrap_or_default();
            (end, (i64::MIN, String::new()))
        };
        let sql = format!(
            "SELECT {FIELDS} {READABLE} AND (order_seq,id)>(?3,?4)
             AND (order_seq,id)<=(?5,?6) ORDER BY order_seq,id"
        );
        let mut stmt = db.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(
                params![sid, self.role, last.0, last.1, end.0, end.1],
                read_raw_message_row,
            )
            .map_err(|e| e.to_string())?;
        let mut items = Vec::new();
        let mut next = None;
        let mut last = last;
        for row in rows {
            let raw = row.map_err(|e| e.to_string())?;
            let position = (raw.order_seq, raw.id.clone());
            let msg = finalize_message_record(db, raw);
            if let Some(item) = preview(&msg, self.query.as_deref()) {
                if items.len() == self.limit.unwrap_or(20) {
                    let encoded = serde_json::to_vec(&Cursor { scope, end, last })
                        .map_err(|e| e.to_string())?;
                    next = Some(URL_SAFE_NO_PAD.encode(encoded));
                    break;
                }
                last = position;
                items.push(item);
            }
        }
        Ok(json!({
            "source": source, "items": items, "hasMore": next.is_some(), "nextCursor": next,
            "previewFormat": "search_text", "previewMaxCharacters": PREVIEW,
            "guidance": "Use action=message and a returned messageId for the stored message."
        }))
    }
}

fn preview(msg: &Value, query: Option<&str>) -> Option<Value> {
    let text = extract_message_display_text(msg);
    let total = text.chars().count();
    let start = if let Some(q) = query {
        let lower = text.to_lowercase();
        let pos = lower.find(q)?;
        lower[..pos].chars().count().saturating_sub(160)
    } else {
        0
    };
    let text: String = text.chars().skip(start).take(PREVIEW).collect();
    Some(json!({
        "messageId":msg["id"],"role":msg["role"],"status":msg["status"],
        "orderSeq":msg["orderSeq"],"createdAt":msg["createdAt"],"preview":text,
        "totalCharacters":total,"previewUnavailable":total==0,"truncated":total==0||total>PREVIEW
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn electron_anchors_without_uuid_keep_their_original_identity() {
        assert_eq!(
            anchor_epoch("legacy-source", "{}", None, "{}", 123).as_deref(),
            Some("legacy:f8394ae7d7aebe2b8561bec7f92c73fde4a77e167d2aad3266019ab87e5d6027")
        );
        assert!(
            anchor_epoch(
                "legacy-source",
                r#"{"tapeIncarnationId":"bad"}"#,
                None,
                "{}",
                123
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn only_a_committed_operator_reference_grants_access_until_reset() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(dir.path());
        let svc = &core.sessions;
        let create = |title| {
            svc.create_session("deepchat", title, None, "local", "test", false)
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let caller = create("Caller");
        let target = create("Source");
        let epoch = uuid::Uuid::new_v4().to_string();
        svc.database(|db| {
            db.execute(
                "UPDATE deepchat_tape_entries SET kind='anchor',name='session/start',
                     source_type='session',source_id=session_id,source_seq=0,meta_json=?2
                 WHERE session_id=?1 AND entry_id=1",
                params![target, json!({"tapeIncarnationId":epoch}).to_string()],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        })
        .unwrap();
        let grant = svc.database(|db| source(db, &target)).unwrap();
        assert_eq!(grant["tapeIncarnationId"], epoch);
        let args = json!({"sessionId":target,"action":"messages"});
        let read = || svc.read_session(&caller, &args);
        let mut reference = grant.clone();
        reference["type"] = json!("session");
        reference["offset"] = json!(0);
        let payload = json!({"text":"Check this","inlineItems":[reference]}).to_string();
        svc.append_message(&target, "user", "source text", "sent", &json!({}))
            .unwrap();
        // A quoted reference, assistant content or a scheduled input is not a grant.
        svc.append_message(
            &caller,
            "user",
            &json!({"text":payload}).to_string(),
            "sent",
            &json!({}),
        )
        .unwrap();
        svc.append_message(&caller, "assistant", &payload, "sent", &json!({}))
            .unwrap();
        svc.append_message(
            &caller,
            "user",
            &payload,
            "sent",
            &json!({"dim":{"nonOperator":true}}),
        )
        .unwrap();
        assert!(read().is_err());
        let user = svc
            .append_message(&caller, "user", &payload, "sent", &json!({}))
            .unwrap();
        assert_eq!(read().unwrap()["items"][0]["preview"], "source text");
        let edit = |items: Value| {
            json!({
                "sessionId":caller, "messageId":user["id"], "text":"Edited", "inlineItems":items
            })
        };
        core.handle_route("sessions.editUserMessage", &edit(json!([])), 1)
            .await
            .unwrap();
        let saved = svc
            .get_message(user["id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        let content: Value = serde_json::from_str(saved["content"].as_str().unwrap()).unwrap();
        assert_eq!(content["text"], "Edited");
        assert_eq!(content["inlineItems"], json!([]));
        assert!(
            core.handle_route("sessions.editUserMessage", &edit(json!([reference])), 1)
                .await
                .is_err()
        );
        assert!(read().is_err());
        svc.append_message(&caller, "user", &payload, "sent", &json!({}))
            .unwrap();
        core.handle_route("sessions.clearMessages", &json!({"sessionId":target}), 1)
            .await
            .unwrap();
        svc.append_message(&target, "user", "new history", "sent", &json!({}))
            .unwrap();
        assert!(read().is_err());
        assert!(
            core.handle_route(
                "sessions.resolveReference",
                &json!({
                    "sessionId":target,"expectedTapeIncarnationId":grant["tapeIncarnationId"]
                }),
                1
            )
            .await
            .is_err()
        );
        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn editing_one_reference_preserves_other_grants_files_and_skills() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(dir.path());
        let svc = &core.sessions;
        let create = |title| {
            svc.create_session("deepchat", title, None, "local", "test", false)
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let caller = create("Caller");
        let reference = |title| {
            let id = create(title);
            let mut item = svc.database(|db| source(db, &id)).unwrap();
            item["type"] = json!("session");
            item["offset"] = json!(0);
            item
        };
        let a = reference("Remove");
        let b = reference("Keep");
        let skill = json!({"type":"skill","skillName":"notes","offset":0});
        let file = json!({"type":"file","filePath":"/note","fileName":"note","offset":0});
        let payload = json!({
            "text":"Read", "files":[{"name":"note","path":"/note"}], "inlineItems":[a,skill,b,file]
        });
        let message = svc
            .append_message(&caller, "user", &payload.to_string(), "sent", &json!({}))
            .unwrap();
        let mut kept = b.clone();
        kept["title"] = json!("Changed");
        let edit = json!({"sessionId":caller,"messageId":message["id"],"text":"","inlineItems":[skill,kept,file]});
        let saved = core
            .handle_route("sessions.editUserMessage", &edit, 1)
            .await
            .unwrap();
        let stored: Value =
            serde_json::from_str(saved["message"]["content"].as_str().unwrap()).unwrap();
        assert_eq!(stored["inlineItems"], json!([skill, b, file]));
        assert_eq!(stored["files"], payload["files"]);
        assert_eq!(stored["text"], "");
        let read = |item: &Value| {
            svc.read_session(
                &caller,
                &json!({"sessionId":item["sessionId"],"action":"messages"}),
            )
        };
        assert!(read(&a).is_err());
        let sid = b["sessionId"].as_str().unwrap();
        let first = svc
            .append_message(sid, "user", "first", "sent", &json!({}))
            .unwrap();
        let last = svc
            .append_message(sid, "user", "last", "sent", &json!({}))
            .unwrap();
        let delete = |message: &Value| json!({"sessionId":sid, "messageId":message["id"]});
        core.handle_route("sessions.deleteMessage", &delete(&last), 1)
            .await
            .unwrap();
        assert_eq!(read(&b).unwrap()["items"][0]["preview"], "first");
        core.handle_route("sessions.deleteMessage", &delete(&first), 1)
            .await
            .unwrap();
        svc.append_message(sid, "user", "replacement", "sent", &json!({}))
            .unwrap();
        assert!(read(&b).is_err());
        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn session_reads_bound_pages_and_reject_edits_between_unicode_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(dir.path());
        let svc = &core.sessions;
        let session = svc
            .create_session("deepchat", "Archive", None, "local", "test", false)
            .unwrap();
        let sid = session["id"].as_str().unwrap();
        let append = |text: &str| {
            svc.append_message(sid, "user", text, "sent", &json!({}))
                .unwrap()
        };
        let text = format!("{}尾部", "🍑".repeat(DETAIL));
        let msg = append(&text);
        append("second");
        let read = |args| svc.read_session(sid, &args);
        let first = read(json!({"action":"messages","limit":1})).unwrap();
        let cursor = &first["nextCursor"];
        append("after page one");
        let next = read(json!({"action":"messages","cursor":cursor})).unwrap();
        assert_eq!(next["items"].as_array().unwrap().len(), 1);
        assert_eq!(next["items"][0]["preview"], "second");
        assert!(read(json!({"action":"search","query":"second","cursor":cursor})).is_err());
        let matched = read(json!({"action":"search","query":"尾部"})).unwrap();
        assert!(
            matched["items"][0]["preview"]
                .as_str()
                .unwrap()
                .ends_with("尾部")
        );
        let mut args = json!({"action":"message","messageId":msg["id"]});
        let chunk = read(args.clone()).unwrap();
        args["offset"] = chunk["message"]["nextOffset"].clone();
        assert_eq!(args["offset"], DETAIL);
        assert!(read(args.clone()).is_err());
        args["revision"] = chunk["message"]["revision"].clone();
        assert_eq!(read(args.clone()).unwrap()["message"]["content"], "尾部");
        svc.update_message_content(msg["id"].as_str().unwrap(), "edited", "sent", None)
            .unwrap();
        assert!(read(args).is_err());
        core.shutdown_async().await;
    }
}
