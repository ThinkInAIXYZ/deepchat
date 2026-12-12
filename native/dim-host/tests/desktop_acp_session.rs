#![cfg(target_os = "macos")]

use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::Shutdown,
    os::{
        fd::OwnedFd,
        unix::{
            fs::{DirBuilderExt, MetadataExt, PermissionsExt},
            net::UnixStream,
        },
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;

// A real local executable with one session. Each successive prompt observes the same
// process and session. It only emits status data derived from these synthetic commands.
const SCRIPT: &str = r##"#!/usr/bin/perl
use strict;
use warnings;
use Cwd 'getcwd';
use JSON::PP;
$| = 1;
@ARGV == 0 && $ENV{HOME} eq getcwd() && $ENV{TMPDIR} eq getcwd() && !exists $ENV{INHERIT_ME} or die;
open(my $pidfile, '>', 'peer.pid') or die;
print $pidfile $$;
close $pidfile;
sub out { print encode_json({jsonrpc => '2.0', @_}), "\n" }
my ($session, $pending, $count) = ('', undef, 0);
while (<STDIN>) {
    my $q = decode_json($_);
    my $id = $q->{id}; my $method = $q->{method} // '';
    if ($method eq 'initialize' && !$session) {
        out(id => $id, result => {protocolVersion => 1});
    } elsif ($method eq 'session/new' && !$session) {
        $q->{params}{cwd} eq getcwd() or die;
        $session = 'synthetic-session';
        out(id => $id, result => {sessionId => $session});
    } elsif ($method eq 'session/prompt' && $q->{params}{sessionId} eq $session) {
        ++$count; $id == $count + 2 or die;
        my $text = $q->{params}{prompt}[0]{text};
        out(method => 'session/update', params => {sessionId => 'foreign', update => {sessionUpdate => 'agent_message_chunk', content => {type => 'text', text => 'hidden'}}});
        out(method => 'session/update', params => {sessionId => $session, update => {sessionUpdate => 'agent_message_chunk', content => {type => 'text', text => "reply $count"}}});
        exit 0 if $text eq 'disconnect';
        if ($text eq 'finish') { out(id => $id, result => {stopReason => 'end_turn'}); exit 0; }
        $pending = $id;
        if ($text ne 'wait' && $text ne 'silent') {
            out(id => 'perm', method => 'session/request_permission', params => {sessionId => $session});
        }
        if ($text eq 'silent') { $pending = undef; }
    } elsif ($method eq 'session/cancel') {
        if (defined $pending) {
            out(id => $pending, result => {stopReason => 'cancelled'}); $pending = undef;
        }
    } elsif ($id eq 'perm' && $q->{result}{outcome}{outcome} eq 'cancelled') {
        out(id => $pending, result => {stopReason => 'end_turn'}); $pending = undef;
    } else { die; }
}
"##;

struct Session {
    root: PathBuf,
    socket: BufReader<UnixStream>,
    host: Child,
    open: Value,
}

impl Session {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("deepchat-acp-test-{}", Uuid::new_v4()));
        let cwd = root.join("workspace");
        let profile = root.join("profile");
        for dir in [&root, &cwd, &profile] {
            fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
        }
        let executable = root.join("agent");
        fs::write(&executable, SCRIPT).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let m = fs::metadata(&executable).unwrap();
        let open = json!({"type":"open","executable":executable,"productHome":profile,
            "agentId":Uuid::new_v4().to_string(),"conversationId":Uuid::new_v4().to_string(),
            "identity":{"device":m.dev(),"inode":m.ino(),"size":m.len(),"changedSeconds":m.ctime(),"changedNanoseconds":m.ctime_nsec()}});
        let (control, child) = UnixStream::pair().unwrap();
        control
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        let host = Command::new(env!("CARGO_BIN_EXE_deepchat-dim-host"))
            .arg("acp-session")
            .current_dir(&cwd)
            .env_clear()
            .env("INHERIT_ME", "fixture-only")
            .stdin(Stdio::from(OwnedFd::from(child)))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self {
            root,
            open,
            host,
            socket: BufReader::new(control),
        }
    }
    fn send(&mut self, value: Value) {
        serde_json::to_writer(self.socket.get_mut(), &value).unwrap();
        self.socket.get_mut().write_all(b"\n").unwrap();
    }
    fn receive(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            self.socket.read_line(&mut line).unwrap() > 0,
            "unexpected helper EOF"
        );
        serde_json::from_str(&line).unwrap()
    }
    fn start(&mut self) {
        self.send(self.open.clone());
        assert_eq!(self.receive(), json!({"status":"ready"}));
    }
    fn prompt(&mut self, text: &str, expected: &str) -> String {
        let id = Uuid::new_v4().to_string();
        self.send(json!({"type":"prompt","turnId":id,"text":text}));
        assert_eq!(
            self.receive(),
            json!({"status":"delta","turnId":id,"text":expected})
        );
        id
    }
    fn exited(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.host.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "helper stayed alive");
            std::thread::park_timeout(Duration::from_millis(10));
        }
        let pidfile = self.root.join("workspace/peer.pid");
        if pidfile.exists() {
            let pid = fs::read_to_string(pidfile).unwrap();
            assert!(
                !Command::new("/bin/kill")
                    .args(["-0", &pid])
                    .stderr(Stdio::null())
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.socket.get_ref().shutdown(Shutdown::Both);
        let _ = self.host.kill();
        let _ = self.host.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn keeps_one_peer_across_completed_and_cancelled_turns() {
    let mut app = Session::new();
    app.start();
    let first = app.prompt("hello", "reply 1");
    assert_eq!(
        app.receive(),
        json!({"status":"completed","turnId":first,"text":"reply 1","stopReason":"end_turn"})
    );
    let second = app.prompt("wait", "reply 2");
    app.send(json!({"type":"cancel","turnId":first}));
    app.send(json!({"type":"cancel","turnId":second}));
    assert_eq!(app.receive(), json!({"status":"cancelled","turnId":second}));
    let third = app.prompt("continue", "reply 3");
    assert_eq!(
        app.receive(),
        json!({"status":"completed","turnId":third,"text":"reply 3","stopReason":"end_turn"})
    );
    app.send(json!({"type":"prompt","turnId":first,"text":"repeat"}));
    assert_eq!(app.receive(), json!({"status":"failed","turnId":first}));
    app.exited();
}

#[test]
fn peer_loss_or_unconfirmed_stop_ends_session_without_replay() {
    let mut app = Session::new();
    app.start();
    let id = app.prompt("finish", "reply 1");
    assert_eq!(
        app.receive(),
        json!({"status":"completed","turnId":id,"text":"reply 1","stopReason":"end_turn"})
    );
    app.exited();
    for text in ["disconnect", "silent"] {
        let mut app = Session::new();
        app.start();
        let id = app.prompt(text, "reply 1");
        if text == "silent" {
            app.send(json!({"type":"cancel","turnId":id}));
        }
        assert_eq!(app.receive(), json!({"status":"unknown","turnId":id}));
        app.exited();
    }
}

#[test]
fn app_eof_during_turn_reaps_peer_and_replaced_selection_never_launches() {
    let mut app = Session::new();
    app.start();
    app.send(json!({"type":"close"}));
    app.exited();
    let mut app = Session::new();
    app.start();
    app.prompt("wait", "reply 1");
    app.socket.get_ref().shutdown(Shutdown::Both).unwrap();
    app.exited();
    let mut app = Session::new();
    fs::rename(app.root.join("agent"), app.root.join("original")).unwrap();
    fs::copy(app.root.join("original"), app.root.join("agent")).unwrap();
    app.send(app.open.clone());
    assert_eq!(app.receive(), json!({"status":"failed"}));
    app.exited();
    assert!(!app.root.join("workspace/peer.pid").exists());
}
