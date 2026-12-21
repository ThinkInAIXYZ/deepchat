use crate::sandbox_http::SandboxHttpServer;
use serde_json::{json, Value};
use std::process::Command;

/// Handles reverse `host_req` callbacks from Headless Core that can be fulfilled natively in Rust.
/// Returns `Some(Ok(result) | Err(msg))` if handled natively, or `None` if it must be forwarded
/// to TSX listeners (e.g. interactive unlock dialog or app relaunch).
pub fn try_handle_native_host_callback(
    method: &str,
    params: &Value,
    sandbox: Option<&SandboxHttpServer>,
) -> Option<Result<Value, String>> {
    match method {
        "sandbox.registerView" => {
            let server = match sandbox {
                Some(s) => s,
                None => return Some(Err("sandbox HTTP server is not running".into())),
            };
            let view_id = params
                .get("viewId")
                .and_then(Value::as_str)
                .unwrap_or("default")
                .to_string();
            let csp = params
                .get("csp")
                .and_then(Value::as_str)
                .map(String::from);
            if let Some(root_dir) = params.get("rootDir").and_then(Value::as_str) {
                Some(server.register_view(view_id, "dir", root_dir.to_string(), csp))
            } else if let Some(html) = params.get("html").and_then(Value::as_str) {
                Some(server.register_view(view_id, "html", html.to_string(), csp))
            } else {
                Some(Err("sandbox.registerView requires html or rootDir".into()))
            }
        }
        "sandbox.unregisterView" => {
            let server = match sandbox {
                Some(s) => s,
                None => return Some(Ok(json!({ "ok": true }))),
            };
            let view_id = params.get("viewId").and_then(Value::as_str).unwrap_or("");
            Some(server.unregister_view(view_id).map(|_| json!({ "ok": true })))
        }
        "shell.openExternal" => {
            let url = match params.get("url").and_then(Value::as_str) {
                Some(u) if u.starts_with("http://") || u.starts_with("https://") || u.starts_with("mailto:") => u,
                _ => return Some(Err("shell.openExternal rejected disallowed URL scheme".into())),
            };
            Some(open_system_target(url).map(|_| json!({ "ok": true })))
        }
        "shell.openPath" => {
            let target = match params.get("path").and_then(Value::as_str) {
                Some(p) if !p.is_empty() => p,
                _ => return Some(Err("shell.openPath requires path".into())),
            };
            Some(open_system_target(target).map(|_| json!({ "error": "" })))
        }
        "shell.showItemInFolder" => {
            let target = match params.get("path").and_then(Value::as_str) {
                Some(p) if !p.is_empty() => p,
                _ => return Some(Err("shell.showItemInFolder requires path".into())),
            };
            Some(reveal_system_target(target).map(|_| json!({ "ok": true })))
        }
        _ => None,
    }
}

fn open_system_target(target: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(target)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("cmd")
            .args(["/C", "start", "", target])
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn reveal_system_target(target: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .args(["-R", target])
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer")
            .arg(format!("/select,{target}"))
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let parent = std::path::Path::new(target)
            .parent()
            .and_then(|p| p.to_str())
            .unwrap_or(target);
        Command::new("xdg-open")
            .arg(parent)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}
