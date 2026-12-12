#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::Shutdown,
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Fixture {
    control: BufReader<UnixStream>,
    peer: BufReader<UnixStream>,
    host: Child,
}

fn send(socket: &mut BufReader<UnixStream>, value: Value) {
    let stream = socket.get_mut();
    serde_json::to_writer(&mut *stream, &value).unwrap();
    stream.write_all(b"\n").unwrap();
}

fn receive(socket: &mut BufReader<UnixStream>) -> Value {
    let mut line = String::new();
    assert!(socket.read_line(&mut line).unwrap() > 0);
    serde_json::from_str(&line).unwrap()
}

impl Fixture {
    fn new() -> Self {
        let (control, child_control) = UnixStream::pair().unwrap();
        let (peer, child_peer) = UnixStream::pair().unwrap();
        for socket in [&control, &peer] {
            socket
                .set_read_timeout(Some(Duration::from_secs(7)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(7)))
                .unwrap();
        }
        let host = Command::new(env!("CARGO_BIN_EXE_deepchat-dim-host"))
            .arg("acp-text")
            .env_clear()
            .env("RUST_LOG", "trace")
            .stdin(Stdio::from(OwnedFd::from(child_control)))
            .stdout(Stdio::from(OwnedFd::from(child_peer)))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            control: BufReader::new(control),
            peer: BufReader::new(peer),
            host,
        }
    }

    fn open(&mut self) {
        // The cwd is a synthetic protocol value. The helper must not access it.
        send(
            &mut self.control,
            json!({"type":"prompt","cwd":"/synthetic/acp","text":"private-test-prompt"}),
        );
        let initialize = receive(&mut self.peer);
        assert_eq!(
            initialize,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}
            }})
        );
        send(
            &mut self.peer,
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}),
        );
        assert_eq!(
            receive(&mut self.peer),
            json!({"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/synthetic/acp","mcpServers":[]}})
        );
        send(
            &mut self.peer,
            json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}),
        );
        assert_eq!(
            receive(&mut self.peer),
            json!({"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{
                "sessionId":"s1","prompt":[{"type":"text","text":"private-test-prompt"}]
            }})
        );
    }

    fn finish(mut self, result: Value) {
        assert_eq!(receive(&mut self.control), result);
        // Closing the turn must not cause a second prompt or handshake.
        assert_eq!(self.peer.read_line(&mut String::new()).unwrap(), 0);
        let output = self.host.wait_with_output().unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn connection_check_initializes_without_creating_a_session() {
    let mut f = Fixture::new();
    send(&mut f.control, json!({"type":"check"}));
    assert_eq!(receive(&mut f.peer)["method"], "initialize");
    send(
        &mut f.peer,
        json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}),
    );
    f.finish(json!({"status":"ready"}));

    let mut f = Fixture::new();
    send(&mut f.control, json!({"type":"check","cwd":"/unexpected"}));
    f.finish(json!({"status":"failed"}));
}

#[test]
fn text_turn_projects_only_its_session_and_declines_agent_requests() {
    let mut f = Fixture::new();
    f.open();
    for (session, kind, text) in [
        ("s2", "agent_message_chunk", "foreign"),
        ("s1", "agent_thought_chunk", "hidden"),
        ("s1", "agent_message_chunk", "private-"),
        ("s1", "agent_message_chunk", "reply"),
    ] {
        send(
            &mut f.peer,
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,
            "update":{"sessionUpdate":kind,"content":{"type":"text","text":text}}}}),
        );
    }
    for method in [
        "session/request_permission",
        "fs/read_text_file",
        "terminal/create",
    ] {
        send(
            &mut f.peer,
            json!({"jsonrpc":"2.0","id":"agent-1","method":method,"params":{"sessionId":"s1","_meta":{"fixture":"private-peer-payload"}}}),
        );
        let result = receive(&mut f.peer);
        assert_eq!(result["id"], "agent-1");
        if method == "session/request_permission" {
            assert_eq!(result["result"], json!({"outcome":{"outcome":"cancelled"}}));
        } else {
            assert_eq!(result["error"]["code"], -32601);
        }
    }
    send(
        &mut f.peer,
        json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}),
    );
    f.finish(json!({"status":"completed","text":"private-reply","stopReason":"end_turn"}));
}

#[test]
fn cancel_and_parent_eof_both_request_cancellation_once() {
    for close in [false, true] {
        let mut f = Fixture::new();
        f.open();
        // Interrupt a partial peer frame: completion must resume from its retained bytes.
        f.peer.get_mut().write_all(b"{\"jsonrpc\":").unwrap();
        if close {
            f.control.get_ref().shutdown(Shutdown::Write).unwrap()
        } else {
            send(&mut f.control, json!({"type":"cancel"}));
        }
        assert_eq!(
            receive(&mut f.peer),
            json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"s1"}})
        );
        f.peer
            .get_mut()
            .write_all(b"\"2.0\",\"id\":3,\"result\":{\"stopReason\":\"cancelled\"}}\n")
            .unwrap();
        f.finish(json!({"status":"cancelled"}));
    }
}

#[test]
fn a_silent_peer_cannot_hold_a_cancelled_turn_open() {
    let mut f = Fixture::new();
    f.open();
    send(&mut f.control, json!({"type":"cancel"}));
    assert_eq!(receive(&mut f.peer)["method"], "session/cancel");
    // The peer leaves its socket open and never confirms cancellation.
    f.finish(json!({"status":"unknown"}));
}

#[test]
fn lost_prompt_response_is_unknown_and_peer_errors_are_private() {
    for close in [false, true] {
        let mut f = Fixture::new();
        f.open();
        if close {
            f.peer.get_ref().shutdown(Shutdown::Write).unwrap()
        } else {
            send(
                &mut f.peer,
                json!({"jsonrpc":"2.0","id":3,"error":{"code":-32603,"message":"private-error","data":"private-data"}}),
            );
        }
        f.finish(json!({"status":"unknown"}));
    }
}

#[test]
fn rejects_oversize_unterminated_frames_and_unsupported_protocol() {
    let mut f = Fixture::new();
    send(
        &mut f.control,
        json!({"type":"prompt","cwd":"/synthetic/acp","text":"private-test-prompt","command":"unsupported"}),
    );
    f.finish(json!({"status":"failed"}));

    let mut f = Fixture::new();
    f.open();
    f.peer.get_mut().write_all(&vec![b' '; 256 * 1024]).unwrap();
    f.finish(json!({"status":"unknown"}));

    let mut f = Fixture::new();
    send(
        &mut f.control,
        json!({"type":"prompt","cwd":"/synthetic/acp","text":"private-test-prompt"}),
    );
    assert_eq!(receive(&mut f.peer)["method"], "initialize");
    send(
        &mut f.peer,
        json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":2}}),
    );
    f.finish(json!({"status":"failed"}));
}
