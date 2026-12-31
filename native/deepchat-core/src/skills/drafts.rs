//! Conversation-owned, inert drafts. Only the desktop review route can publish a skill.
use super::*;
use std::{fs, io::Write};

const RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const MISSING: &str = "Skill draft expired or no longer available";
const STALE: &str = "Skill draft changed. Review the latest contents first.";

type Files = BTreeMap<String, String>;

pub(crate) fn purge_expired_drafts(db: &Connection) -> Result<(), String> {
    db.execute(
        "DELETE FROM deepchat_skill_drafts WHERE updated_at<=?1",
        [now_ms() - RETENTION_MS],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn field<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    input[key].as_str().ok_or_else(|| format!("Missing {key}"))
}

fn auxiliary_path(path: &str) -> bool {
    let Some((root, tail)) = path.split_once('/') else {
        return false;
    };
    matches!(root, "references" | "templates" | "scripts" | "assets")
        && path.len() <= 240
        && tail.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with('.')
                && part
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
        })
}

fn validate(files: &Files) -> Result<String, String> {
    let doc = files.get("SKILL.md").ok_or("Missing SKILL.md")?;
    let mut lines = doc.lines();
    if lines.next() != Some("---")
        || !lines.by_ref().take(40).any(|line| line == "---")
        || !lines.any(|line| !line.trim().is_empty())
    {
        return Err("SKILL.md requires YAML frontmatter and a nonempty body".into());
    }
    let meta = parse_skill_frontmatter(doc);
    let name = meta
        .name
        .filter(|name| is_valid_skill_name(name))
        .ok_or("Use a lowercase skill name with letters, digits, dots, underscores or hyphens")?;
    // Discovery, agent assignments and deletion must all identify the same directory.
    let canonical = normalize_skill_name(&name);
    if canonical != name {
        return Err(format!("Use the canonical skill name '{canonical}'"));
    }
    if meta.description.trim().is_empty() {
        return Err("Missing skill description".into());
    }
    if files.len() > 32 || files.values().map(String::len).sum::<usize>() > 512 * 1024 {
        return Err("Skill draft exceeds 32 files or 512 KiB".into());
    }
    let mut paths = HashSet::new();
    for (path, text) in files {
        if (path != "SKILL.md" && !auxiliary_path(path))
            || !paths.insert(path.to_lowercase())
            || text.contains('\0')
            || text.chars().count() > 100_000
        {
            return Err("Invalid draft path or text content".into());
        }
    }
    if paths
        .iter()
        .any(|p| p.match_indices('/').any(|(i, _)| paths.contains(&p[..i])))
    {
        return Err("A draft file cannot also be a directory".into());
    }
    Ok(name)
}

fn load(db: &Connection, sid: &str, id: &str) -> Result<Option<(Files, i64)>, String> {
    let row: Option<(String, i64)> = db
        .query_row(
            "SELECT d.files, d.revision FROM deepchat_skill_drafts d
             JOIN deepchat_messages m ON m.id=d.message_id
             WHERE d.id=?1 AND m.session_id=?2 AND d.updated_at>?3",
            params![id, sid, now_ms() - RETENTION_MS],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    row.map(|(raw, revision)| {
        let files = serde_json::from_str(&raw).map_err(|_| "Invalid skill draft")?;
        Ok((files, revision))
    })
    .transpose()
}

fn remove(db: &Connection, id: &str, revision: i64) -> Result<(), String> {
    let removed = db
        .execute(
            "DELETE FROM deepchat_skill_drafts WHERE id=?1 AND revision=?2",
            params![id, revision],
        )
        .map_err(|e| e.to_string())?;
    if removed == 1 {
        Ok(())
    } else {
        Err(STALE.into())
    }
}

impl SkillService {
    pub(crate) fn drafts_enabled(&self) -> bool {
        with_main_db(&self.storage, &self.main_db_handle, |db| {
            Ok(get_app_setting(db, "enableSkills") != Some(Value::Bool(false)))
        })
        .unwrap_or(false)
    }

    pub(crate) fn draft_guidance(&self) -> &'static str {
        let suggest = with_main_db(&self.storage, &self.main_db_handle, |db| {
            Ok(get_app_setting(db, "skillDraftSuggestionsEnabled") == Some(Value::Bool(true)))
        })
        .unwrap_or(false);
        if suggest {
            "After a complex task, you may use skill_manage to propose one reusable workflow. \
             Leave out personal data and secrets. The user reviews the files in DeepChat."
        } else {
            ""
        }
    }

    pub(crate) fn manage_draft(
        &self,
        sid: &str,
        message: &str,
        input: &Value,
    ) -> Result<String, String> {
        let _gate = self
            .mutation_lock
            .lock()
            .map_err(|_| "Skill store unavailable")?;
        with_main_db(&self.storage, &self.main_db_handle, |db| {
            if get_app_setting(db, "enableSkills") == Some(Value::Bool(false)) {
                return Err("Skills disabled".into());
            }
            let action = field(input, "action")?;
            let now = now_ms();
            purge_expired_drafts(db)?;
            let (id, mut files, revision) = if action == "create" {
                (uuid::Uuid::new_v4().to_string(), Files::new(), 0)
            } else {
                let id = field(input, "draftId")?;
                let (files, revision) = load(db, sid, id)?.ok_or(MISSING)?;
                (id.to_owned(), files, revision)
            };
            match action {
                "create" | "edit" => {
                    files.insert("SKILL.md".into(), field(input, "content")?.into());
                }
                "write_file" | "remove_file" => {
                    let path = field(input, "filePath")?;
                    if !auxiliary_path(path) {
                        return Err("Expected a relative path under references/, templates/, scripts/ or assets/".into());
                    }
                    if action == "write_file" {
                        files.insert(path.into(), field(input, "fileContent")?.into());
                    } else {
                        files.remove(path).ok_or("Draft file does not exist")?;
                    }
                }
                "delete" => {
                    remove(db, &id, revision)?;
                    return Ok(json!({"success":true,"action":action,"draftId":id}).to_string());
                }
                _ => return Err("Unsupported skill draft action".into()),
            }
            let name = validate(&files)?;
            let raw = serde_json::to_string(&files).map_err(|e| e.to_string())?;
            let changed = if revision == 0 {
                db.execute(
                    "INSERT INTO deepchat_skill_drafts(id, message_id, revision, files, updated_at)
                     SELECT ?1, id, 1, ?2, ?3 FROM deepchat_messages
                     WHERE id=?4 AND session_id=?5 AND role='assistant'",
                    params![id, raw, now, message, sid],
                )
            } else {
                db.execute(
                    "UPDATE deepchat_skill_drafts SET files=?1, revision=revision+1, updated_at=?2
                     WHERE id=?3 AND revision=?4",
                    params![raw, now, id, revision],
                )
            }
            .map_err(|e| e.to_string())?;
            if changed != 1 {
                return Err(STALE.into());
            }
            Ok(
                json!({"success":true,"action":action,"draftId":id,"skillName":name,
                "revision":revision+1,"installed":false})
                .to_string(),
            )
        })
    }

    pub(super) fn review_draft(&self, input: &Value) -> Result<Value, String> {
        let sid = field(input, "sessionId")?;
        let id = field(input, "draftId")?;
        let action = field(input, "action")?;
        let gate = self
            .mutation_lock
            .lock()
            .map_err(|_| "Skill store unavailable")?;
        let Some((files, revision)) =
            with_main_db(&self.storage, &self.main_db_handle, |db| load(db, sid, id))?
        else {
            return Ok(json!({"status":"unavailable"}));
        };
        if action == "view" {
            return Ok(
                json!({"status":"pending","name":validate(&files)?,"revision":revision,"files":files}),
            );
        }
        if input["revision"].as_i64() != Some(revision) {
            return Ok(json!({"status":"changed"}));
        }
        let result = match action {
            "discard" => json!({"status":"discarded"}),
            "install" => {
                let name = validate(&files)?;
                // A missing legacy package may still have an agent assignment.
                if self.find_skill(&name, None).is_some()
                    || self
                        .load_agent_bindings()
                        .values()
                        .any(|list| list.contains(&name))
                {
                    return Ok(json!({"status":"conflict"}));
                }
                self.install_locked(name.clone(), "error", "created", |stage| {
                    fs::create_dir(stage).map_err(|e| e.to_string())?;
                    for (path, text) in &files {
                        let target = stage.join(path);
                        fs::create_dir_all(target.parent().unwrap()).map_err(|e| e.to_string())?;
                        fs::File::create_new(target)
                            .and_then(|mut f| f.write_all(text.as_bytes()))
                            .map_err(|e| e.to_string())?;
                    }
                    Ok(())
                })?;
                json!({"status":"installed","name":name})
            }
            _ => return Err("Unknown skill draft decision".into()),
        };
        with_main_db(&self.storage, &self.main_db_handle, |db| {
            remove(db, id, revision)
        })?;
        drop(gate);
        if let Some(name) = result["name"].as_str() {
            self.emit_catalog_changed("installed", Some(name), None);
        }
        Ok(result)
    }
}
