use super::*;
use crate::acp::{AcpPermissionDecision, AcpPermissionOption};

fn permission_choices(extra: &Value) -> &'static [&'static str] {
    if extra["toolSource"] != "acp" {
        return &["ALLOW", "DENY"];
    }
    if extra["acpContentOmitted"] == true {
        return &[];
    }
    let Ok(options) =
        serde_json::from_value::<Vec<AcpPermissionOption>>(extra["acpOptions"].clone())
    else {
        return &[];
    };
    // Use the same option ID and scope checks as the ACP response, including ambiguous IDs.
    match (
        AcpPermissionDecision::AllowOnce.resolve(&options),
        AcpPermissionDecision::RejectOnce.resolve(&options),
    ) {
        (Some(_), Some(_)) => &["ALLOW", "DENY"],
        (Some(_), None) => &["ALLOW"],
        (None, Some(_)) => &["DENY"],
        _ => &[],
    }
}

pub(super) enum Prompt {
    Question {
        key: String,
        batch: Vec<Value>,
    },
    Permission {
        message: String,
        call: String,
        request: String,
        code: Option<String>,
        choices: &'static [&'static str],
        text: String,
    },
}

impl Prompt {
    pub(super) fn pending(
        channel: &str,
        chat: &ChatService,
        sid: &str,
        message: &str,
        actions: &[Value],
    ) -> Option<(Self, CancellationToken)> {
        if let Some((key, batch, closed)) = chat.pending_question(sid, message) {
            return Some((Self::Question { key, batch }, closed));
        }
        actions.iter().find_map(|action| {
            if action["action_type"] != "tool_call_permission" {
                return None;
            }
            let tool = &action["tool_call"];
            let extra = &action["extra"];
            let call = tool["id"].as_str()?;
            let request = extra["permissionRequestId"].as_str()?;
            let closed = chat.pending_permission(sid, message, call, request)?;
            let name = field(tool, "name");
            let details = field(action, "content");
            let params = field(tool, "params");
            let choices = permission_choices(extra);
            let mut text = format!(
                "Permission Required\nType: {}\nTool: {name}",
                field(extra, "permissionType")
            );
            if !details.is_empty() && details != name {
                text.push_str(&format!("\n{details}"));
            }
            if !params.is_empty() && params != "{}" {
                text.push_str(&format!("\nArguments: {params}"));
            }
            // Never forward credentials or invite approval of a redacted or partial command.
            // Leave space on QQ for the reply code and last-window hint.
            let code = if choices.is_empty()
                || text.encode_utf16().count() > 1250
                || (channel == "discord" && text.contains("```"))
                || crate::acp::sanitize_acp_diagnostic(&text, text.len()).as_deref()
                    != Some(text.as_str())
            {
                text = "Permission Required\nReview the full request in DeepChat.".into();
                None
            } else {
                if channel == "discord" {
                    text = format!("```\n{text}\n```");
                }
                let code = permission_reply_code(message, call, name, params, extra);
                let replies = choices
                    .iter()
                    .map(|verb| format!("{verb} {code}"))
                    .collect::<Vec<_>>()
                    .join(" or ");
                text.push_str(&format!("\nReply with {replies}."));
                Some(code)
            };
            Some((
                Self::Permission {
                    message: message.into(),
                    call: call.into(),
                    request: request.into(),
                    code,
                    choices,
                    text,
                },
                closed,
            ))
        })
    }

    pub(super) fn text(&self) -> String {
        match self {
            Self::Question { batch, .. } => prompt(batch),
            Self::Permission { text, .. } => text.clone(),
        }
    }

    pub(super) fn answer(&self, chat: &ChatService, sid: &str, text: &str) -> Result<bool, String> {
        match self {
            Self::Question { key, batch } => {
                Ok(chat.answer_remote_question(sid, key, parse(batch, text)?))
            }
            Self::Permission { code: None, .. } => Err(self.text()),
            Self::Permission {
                message,
                call,
                request,
                code: Some(code),
                choices,
                ..
            } => {
                let approved = parse_permission_reply(text, code)
                    .filter(|approved| choices.contains(&if *approved { "ALLOW" } else { "DENY" }))
                    .ok_or_else(|| "Permission reply did not match. Use /pending to review the current request.".to_string())?;
                Ok(chat.answer_remote_permission(sid, message, call, request, approved))
            }
        }
    }
}

fn prompt(batch: &[Value]) -> String {
    let mut lines = Vec::new();
    for (i, q) in batch.iter().enumerate() {
        lines.push(format!("Question {}: {}", i + 1, field(q, "question")));
        for (n, opt) in q["options"].as_array().into_iter().flatten().enumerate() {
            let mut line = format!("{}. {}", n + 1, field(opt, "label"));
            let desc = field(opt, "description");
            if !desc.is_empty() {
                line.push_str(" - ");
                line.push_str(desc);
            }
            lines.push(line);
        }
        if q["multiSelect"] == true {
            lines.push("Pick one or more, for example: 1, 2".into());
        }
        if q["allowCustom"] == false {
            lines.push("Options only".into());
        }
        lines.push(String::new());
    }
    lines.push(
        "Reply with one line per question, in order. Use an option number or a label.".into(),
    );
    if batch.iter().any(|q| q["allowCustom"] == true) {
        lines.push(
            "You can also write your own answer unless the question says options only.".into(),
        );
    }
    lines.join("\n")
}

pub(super) fn parse(batch: &[Value], text: &str) -> Result<Vec<Value>, String> {
    let lines: Vec<_> = text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if lines.len() != batch.len() {
        return Err(prompt(batch));
    }
    let mut answers = Vec::new();
    for (idx, (q, line)) in batch.iter().zip(lines).enumerate() {
        let labels: Vec<_> = q["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|opt| field(opt, "label"))
            .collect();
        let mut selected = Vec::new();
        let numbered = line.split([',', '，', '、']).all(|part| {
            let part = part.trim();
            let Some(index) = part.parse::<usize>().ok().and_then(|n| n.checked_sub(1)) else {
                return false;
            };
            let Some(label) = labels.get(index) else {
                return false;
            };
            if part.starts_with('+') {
                return false;
            }
            if !selected.contains(label) {
                selected.push(*label);
            }
            true
        });
        if !numbered || (q["multiSelect"] != true && line.contains([',', '，', '、'])) {
            selected.clear();
            if labels.contains(&line) {
                selected.push(line);
            } else {
                let folded = line.to_lowercase();
                selected.extend(
                    labels
                        .iter()
                        .copied()
                        .filter(|s| s.to_lowercase() == folded),
                );
                if selected.len() > 1 {
                    return Err(format!(
                        "\"{line}\" fits more than one option of question {}. Use the option number.\n\n{}",
                        idx + 1,
                        prompt(batch)
                    ));
                }
            }
        }
        let mut answer = json!({"questionId":q["id"],"selected":selected});
        if selected.is_empty() {
            if q["allowCustom"] != true {
                return Err(prompt(batch));
            }
            answer["custom"] = json!(line);
        }
        answers.push(answer);
    }
    Ok(answers)
}

#[test]
fn batch_answers_respect_labels_numbers_and_custom_policy() {
    let batch = crate::chat::parse_ask_user_questions(&json!({"questions":[
        {"question":"Targets?", "options":["prod","PROD","0","1"], "multiSelect":true, "allowCustom":false},
        {"question":"Notes?"}
    ]}).to_string()).unwrap();
    assert!(
        parse(&batch, "Prod\nOK")
            .unwrap_err()
            .contains("more than one option")
    );
    let custom = json!({"id":"1","options":[{"label":"Today"}],"allowCustom":true});
    for text in ["1 week after the release", "1.5", "+1"] {
        assert_eq!(
            parse(std::slice::from_ref(&custom), text).unwrap()[0]["custom"],
            text
        );
    }
    assert!(parse(&batch, "other\nOK").is_err());
    assert!(parse(&batch, "1").is_err());
    assert_eq!(
        parse(&batch, "PROD\nDone").unwrap()[0]["selected"],
        json!(["PROD"])
    );
    assert_eq!(
        parse(&batch, "1、3，1\nYes, once").unwrap(),
        vec![
            json!({"questionId":"1","selected":["prod","0"]}),
            json!({"questionId":"2","selected":[],"custom":"Yes, once"})
        ]
    );
}
