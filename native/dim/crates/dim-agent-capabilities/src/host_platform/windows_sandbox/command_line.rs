use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

fn cmd_script_command_line<S: AsRef<str>>(executable: &str, args: &[S]) -> Option<String> {
    let name = executable.rsplit(['/', '\\']).next()?;
    if !(name.eq_ignore_ascii_case("cmd.exe") || name.eq_ignore_ascii_case("cmd"))
        || executable.contains(['"', '\0'])
    {
        return None;
    }
    let (script, switches) = args.split_last()?;
    let script = script.as_ref();
    if switches.is_empty() || script.contains('\0') {
        return None;
    }
    let last_switch = switches.last()?.as_ref();
    if !(last_switch.eq_ignore_ascii_case("/c") || last_switch.eq_ignore_ascii_case("/k")) {
        return None;
    }
    if !switches.iter().all(|switch| {
        let bytes = switch.as_ref().as_bytes();
        bytes.len() >= 2
            && bytes[0] == b'/'
            && bytes[1..]
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b':')
    }) {
        return None;
    }
    let has_s = switches
        .iter()
        .any(|switch| switch.as_ref().eq_ignore_ascii_case("/s"));
    let mut rendered_switches: Vec<&str> = Vec::with_capacity(switches.len() + usize::from(!has_s));
    for (index, switch) in switches.iter().enumerate() {
        if !has_s && index + 1 == switches.len() {
            rendered_switches.push("/s");
        }
        rendered_switches.push(switch.as_ref());
    }
    Some(format!(
        r#""{executable}" {} "{script}""#,
        rendered_switches.join(" ")
    ))
}

pub(crate) fn windows_create_process_command_line<S: AsRef<str>>(
    executable: &str,
    args: &[S],
) -> Result<String, String> {
    if executable.is_empty()
        || executable.contains('\0')
        || args.iter().any(|arg| arg.as_ref().contains('\0'))
    {
        return Err(
            "Windows command arguments must not have an empty executable or contain NUL".to_owned(),
        );
    }
    if let Some(script_line) = cmd_script_command_line(executable, args) {
        return Ok(script_line);
    }
    let mut out = String::new();
    append_windows_arg(&mut out, executable);
    for arg in args {
        out.push(' ');
        append_windows_arg(&mut out, arg.as_ref());
    }
    Ok(out)
}

fn append_windows_arg(out: &mut String, arg: &str) {
    let needs_quotes = arg.is_empty()
        || arg
            .chars()
            .any(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0b' | '"'));
    if !needs_quotes {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..backslashes * 2 + 1 {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..backslashes * 2 {
        out.push('\\');
    }
    out.push('"');
}

#[cfg(windows)]
fn extend_wide(out: &mut Vec<u16>, value: &OsStr) {
    use std::os::windows::ffi::OsStrExt;
    out.extend(value.encode_wide());
}

#[cfg(not(windows))]
fn extend_wide(out: &mut Vec<u16>, value: &OsStr) {
    out.extend(value.to_string_lossy().encode_utf16());
}

pub(crate) fn to_wide_nul(value: &OsStr) -> Vec<u16> {
    let mut wide = Vec::new();
    extend_wide(&mut wide, value);
    wide.push(0);
    wide
}

pub(crate) fn encode_wide_env_block(entries: &[(OsString, OsString)]) -> Vec<u16> {
    let mut deduped: BTreeMap<String, (&OsStr, &OsStr)> = BTreeMap::new();
    for (key, value) in entries {
        let upper = key.to_string_lossy().to_ascii_uppercase();
        deduped.insert(upper, (key.as_os_str(), value.as_os_str()));
    }
    let mut block = Vec::new();
    for (key, value) in deduped.into_values() {
        extend_wide(&mut block, key);
        block.push(u16::from(b'='));
        extend_wide(&mut block, value);
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_wide_env_block(block: &[u16]) -> Vec<String> {
        assert!(block.len() >= 2, "env block must end with double NUL");
        assert_eq!(block[block.len() - 2..], [0, 0]);
        if block == [0, 0] {
            return Vec::new();
        }
        block[..block.len() - 2]
            .split(|unit| *unit == 0)
            .map(|entry| String::from_utf16(entry).unwrap())
            .collect()
    }

    #[test]
    fn cmd_script_quoting_preserves_inner_quotes_with_slash_s() {
        let line = windows_create_process_command_line(
            r"C:\Windows\System32\cmd.exe",
            &[
                "/d",
                "/s",
                "/v:off",
                "/c",
                r#"echo "hello world" > "C:\work\out.txt""#,
            ],
        )
        .unwrap();
        assert_eq!(
            line,
            r#""C:\Windows\System32\cmd.exe" /d /s /v:off /c "echo "hello world" > "C:\work\out.txt"""#
        );

        let added_s = windows_create_process_command_line(
            r"C:\Windows\System32\cmd.exe",
            &["/c", r#"echo "hi""#],
        )
        .unwrap();
        assert_eq!(
            added_s,
            r#""C:\Windows\System32\cmd.exe" /s /c "echo "hi"""#
        );

        let keep_shell = windows_create_process_command_line(
            r"C:\Windows\System32\cmd.exe",
            &["/d", "/k", r#"echo "stay""#],
        )
        .unwrap();
        assert_eq!(
            keep_shell,
            r#""C:\Windows\System32\cmd.exe" /d /s /k "echo "stay"""#
        );

        let fallback = windows_create_process_command_line(
            r"C:\Windows\System32\cmd.exe",
            &["/bad arg", "/c", r#"echo "hi""#],
        )
        .unwrap();
        assert_eq!(
            fallback,
            r#"C:\Windows\System32\cmd.exe "/bad arg" /c "echo \"hi\"""#
        );

        let ps = windows_create_process_command_line(
            r"C:\Program Files\PowerShell\7\pwsh.exe",
            &["-NoProfile", "-Command", r#"Write-Output "hi""#],
        )
        .unwrap();
        assert_eq!(
            ps,
            r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoProfile -Command "Write-Output \"hi\"""#
        );
    }

    #[test]
    fn windows_arg_quoting_handles_whitespace_backslashes_and_empty_args() {
        let line = windows_create_process_command_line(
            r"C:\bin\tool.exe",
            &[
                "",
                "plain",
                "two words",
                "tab\there",
                "line\nbreak",
                "cr\rhere",
                "vt\x0bhere",
                r"C:\trailing dir\",
                r#"quote\"mix\\"#,
            ],
        )
        .unwrap();
        assert_eq!(
            line,
            concat!(
                r#"C:\bin\tool.exe "" plain "two words" "#,
                "\"tab\there\" \"line\nbreak\" \"cr\rhere\" \"vt\x0bhere\" ",
                r#""C:\trailing dir\\" "quote\\\"mix\\\\""#
            )
        );
    }

    #[test]
    fn command_line_rejects_empty_executable_and_nul_bytes() {
        assert!(windows_create_process_command_line("", &["arg"]).is_err());
        assert!(windows_create_process_command_line("cmd\0.exe", &["/c", "echo hi"]).is_err());
        assert!(
            windows_create_process_command_line(r"C:\Windows\System32\cmd.exe", &["/c", "echo \0"])
                .is_err()
        );
        assert!(windows_create_process_command_line(r"C:\bin\tool.exe", &["a\0b"]).is_err());
    }

    #[test]
    fn encode_wide_env_block_dedups_case_insensitively_sorts_and_double_nuls() {
        assert_eq!(encode_wide_env_block(&[]), vec![0, 0]);
        assert_eq!(
            decode_wide_env_block(&encode_wide_env_block(&[])),
            Vec::<String>::new()
        );

        let block = encode_wide_env_block(&[
            (OsString::from("PATH"), OsString::from(r"C:\old")),
            (OsString::from("zeta"), OsString::from("1")),
            (OsString::from("Path"), OsString::from(r"C:\new")),
            (OsString::from("ALPHA"), OsString::from("2")),
        ]);
        assert_eq!(
            decode_wide_env_block(&block),
            vec!["ALPHA=2", r"Path=C:\new", "zeta=1"]
        );

        assert_eq!(
            to_wide_nul(OsStr::new("abc")),
            vec![u16::from(b'a'), u16::from(b'b'), u16::from(b'c'), 0]
        );
    }
}
