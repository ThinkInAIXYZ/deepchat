use crate::sandbox_http::SandboxHttpServer;
use serde_json::{Value, json};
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
            let csp = params.get("csp").and_then(Value::as_str).map(String::from);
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
            Some(
                server
                    .unregister_view(view_id)
                    .map(|_| json!({ "ok": true })),
            )
        }
        "shell.openExternal" => {
            let url = match params.get("url").and_then(Value::as_str) {
                Some(u)
                    if u.starts_with("http://")
                        || u.starts_with("https://")
                        || u.starts_with("mailto:")
                        || u == "traceengine://connect" =>
                {
                    u
                }
                _ => {
                    return Some(Err(
                        "shell.openExternal rejected disallowed URL scheme".into()
                    ));
                }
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
        "dialog.showOpenDialog" => Some(show_native_open_dialog(params)),
        "dialog.showSaveDialog" => Some(show_native_save_dialog(params)),
        "dialog.showMessageBox" => Some(show_native_message_box(params)),
        "file.extractDocument" => {
            let path = match params.get("path").and_then(Value::as_str) {
                Some(p) if !p.is_empty() => p,
                _ => return Some(Err("file.extractDocument requires path".into())),
            };
            Some(
                deepchat_core::files::extract_document(std::path::Path::new(path))
                    .and_then(|doc| serde_json::to_value(doc).map_err(|e| e.to_string())),
            )
        }
        _ => None,
    }
}

fn show_native_open_dialog(params: &Value) -> Result<Value, String> {
    let props: Vec<&str> = params
        .get("properties")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let open_directory = props.contains(&"openDirectory");
    let multi_selections = props.contains(&"multiSelections");
    let title = params
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(if open_directory {
            "Select Folder"
        } else {
            "Select File"
        });
    let default_path = params.get("defaultPath").and_then(Value::as_str);
    #[cfg(target_os = "macos")]
    let extensions: Vec<String> = params
        .get("filters")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .flat_map(|f| {
                    f.get("extensions")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|ext| *ext != "*")
                        .map(|ext| ext.trim_start_matches('.').to_string())
                })
                .collect()
        })
        .unwrap_or_default();

    #[cfg(target_os = "macos")]
    {
        let escaped_title = title.replace('\\', "\\\\").replace('"', "\\\"");
        let default_clause = default_path
            .filter(|p| !p.is_empty() && std::path::Path::new(p).exists())
            .map(|p| {
                let esc = p.replace('\\', "\\\\").replace('"', "\\\"");
                format!(" default location (POSIX file \"{esc}\")")
            })
            .unwrap_or_default();
        let multi_clause = if multi_selections {
            " with multiple selections allowed"
        } else {
            ""
        };
        let type_clause = if !open_directory && !extensions.is_empty() {
            let quoted: Vec<String> = extensions
                .iter()
                .map(|ext| format!("\"{}\"", ext.replace('"', "")))
                .collect();
            format!(" of type {{{}}}", quoted.join(", "))
        } else {
            String::new()
        };
        let script = if open_directory {
            if multi_selections {
                format!(
                    "set chosen to choose folder with prompt \"{escaped_title}\"{default_clause}{multi_clause}\nset out to \"\"\nrepeat with f in chosen\nset out to out & (POSIX path of f) & linefeed\nend repeat\nreturn out"
                )
            } else {
                format!(
                    "POSIX path of (choose folder with prompt \"{escaped_title}\"{default_clause})"
                )
            }
        } else if multi_selections {
            format!(
                "set chosen to choose file with prompt \"{escaped_title}\"{type_clause}{default_clause}{multi_clause}\nset out to \"\"\nrepeat with f in chosen\nset out to out & (POSIX path of f) & linefeed\nend repeat\nreturn out"
            )
        } else {
            format!(
                "POSIX path of (choose file with prompt \"{escaped_title}\"{type_clause}{default_clause})"
            )
        };
        let output = Command::new("osascript")
            .args(["-e", &script])
            .output()
            .map_err(|e| format!("failed to launch native file dialog: {e}"))?;
        if !output.status.success() {
            return Ok(json!({ "canceled": true, "filePaths": [] }));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let paths: Vec<String> = stdout
            .lines()
            .map(|line| line.trim().trim_end_matches('/').to_string())
            .filter(|line| !line.is_empty())
            .map(|p| if p.is_empty() { "/".to_string() } else { p })
            .collect();
        if paths.is_empty() {
            return Ok(json!({ "canceled": true, "filePaths": [] }));
        }
        Ok(json!({ "canceled": false, "filePaths": paths }))
    }

    #[cfg(target_os = "windows")]
    {
        let escaped_title = title.replace('\'', "''");
        let ps = if open_directory {
            format!(
                "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description = '{escaped_title}'; if ($d.ShowDialog() -eq 'OK') {{ Write-Output $d.SelectedPath }}"
            )
        } else {
            let multi = if multi_selections { "$true" } else { "$false" };
            format!(
                "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Title = '{escaped_title}'; $d.Multiselect = {multi}; if ($d.ShowDialog() -eq 'OK') {{ $d.FileNames }}"
            )
        };
        let output = Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", &ps])
            .output()
            .map_err(|e| format!("failed to launch native file dialog: {e}"))?;
        if !output.status.success() {
            return Ok(json!({ "canceled": true, "filePaths": [] }));
        }
        let paths: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        Ok(json!({ "canceled": paths.is_empty(), "filePaths": paths }))
    }

    #[cfg(target_os = "linux")]
    {
        let mut cmd = Command::new("zenity");
        cmd.arg("--file-selection").arg(format!("--title={title}"));
        if open_directory {
            cmd.arg("--directory");
        }
        if multi_selections {
            cmd.arg("--multiple").arg("--separator=\n");
        }
        if let Some(p) = default_path.filter(|p| !p.is_empty()) {
            cmd.arg(format!("--filename={p}"));
        }
        let output = cmd
            .output()
            .map_err(|e| format!("failed to launch native file dialog: {e}"))?;
        if !output.status.success() {
            return Ok(json!({ "canceled": true, "filePaths": [] }));
        }
        let paths: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        Ok(json!({ "canceled": paths.is_empty(), "filePaths": paths }))
    }
}

fn show_native_save_dialog(params: &Value) -> Result<Value, String> {
    let title = params
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Save File");
    let default_path = params.get("defaultPath").and_then(Value::as_str);

    #[cfg(target_os = "macos")]
    {
        let escaped_title = title.replace('\\', "\\\\").replace('"', "\\\"");
        let default_name = default_path
            .and_then(|p| std::path::Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .map(|n| {
                let esc = n.replace('\\', "\\\\").replace('"', "\\\"");
                format!(" default name \"{esc}\"")
            })
            .unwrap_or_default();
        let script = format!(
            "POSIX path of (choose file name with prompt \"{escaped_title}\"{default_name})"
        );
        let output = Command::new("osascript")
            .args(["-e", &script])
            .output()
            .map_err(|e| format!("failed to launch save dialog: {e}"))?;
        if !output.status.success() {
            return Ok(json!({ "canceled": true }));
        }
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if path.is_empty() {
            return Ok(json!({ "canceled": true }));
        }
        Ok(json!({ "canceled": false, "filePath": path }))
    }

    #[cfg(target_os = "windows")]
    {
        let escaped_title = title.replace('\'', "''");
        let default_name = default_path
            .and_then(|p| std::path::Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .replace('\'', "''");
        let ps = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.SaveFileDialog; $d.Title = '{escaped_title}'; $d.FileName = '{default_name}'; if ($d.ShowDialog() -eq 'OK') {{ Write-Output $d.FileName }}"
        );
        let output = Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", &ps])
            .output()
            .map_err(|e| format!("failed to launch save dialog: {e}"))?;
        if !output.status.success() {
            return Ok(json!({ "canceled": true }));
        }
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if path.is_empty() {
            return Ok(json!({ "canceled": true }));
        }
        Ok(json!({ "canceled": false, "filePath": path }))
    }

    #[cfg(target_os = "linux")]
    {
        let mut cmd = Command::new("zenity");
        cmd.arg("--file-selection")
            .arg("--save")
            .arg("--confirm-overwrite")
            .arg(format!("--title={title}"));
        if let Some(p) = default_path.filter(|p| !p.is_empty()) {
            cmd.arg(format!("--filename={p}"));
        }
        let output = cmd
            .output()
            .map_err(|e| format!("failed to launch save dialog: {e}"))?;
        if !output.status.success() {
            return Ok(json!({ "canceled": true }));
        }
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if path.is_empty() {
            return Ok(json!({ "canceled": true }));
        }
        Ok(json!({ "canceled": false, "filePath": path }))
    }
}

fn show_native_message_box(params: &Value) -> Result<Value, String> {
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Confirm");
    let detail = params.get("detail").and_then(Value::as_str).unwrap_or("");
    let buttons: Vec<String> = params
        .get("buttons")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .filter(|b: &Vec<String>| !b.is_empty())
        .unwrap_or_else(|| vec!["OK".to_string()]);

    #[cfg(target_os = "macos")]
    {
        let full = if detail.is_empty() {
            message.to_string()
        } else {
            format!("{message}\n\n{detail}")
        };
        let esc_msg = full.replace('\\', "\\\\").replace('"', "\\\"");
        let btn_list = buttons
            .iter()
            .take(3)
            .map(|b| format!("\"{}\"", b.replace('"', "")))
            .collect::<Vec<_>>()
            .join(", ");
        let script =
            format!("button returned of (display dialog \"{esc_msg}\" buttons {{{btn_list}}})");
        let output = Command::new("osascript")
            .args(["-e", &script])
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            let cancel_id = params.get("cancelId").and_then(Value::as_i64).unwrap_or(0);
            return Ok(json!({ "response": cancel_id }));
        }
        let clicked = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let idx = buttons.iter().position(|b| b == &clicked).unwrap_or(0);
        Ok(json!({ "response": idx }))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (message, detail, buttons);
        Ok(json!({ "response": 0 }))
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
