//! A local WebView2 helper owns capture and decoding. Only negotiated Set
//! messages cross the pipes. Neither pipe may block the session owner.
use super::*;
use crate::app::shell_state::RoomCastStatus;
use serde_json::{Value, json};
use sorotte_protocol::cast;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};

#[derive(Default)]
pub(super) struct Casting {
    supported: bool,
    disabled: bool,
    last_status: Option<Instant>,
    presenter: Option<String>,
    role: Option<String>,
    watch_requests: usize,
    pending_leave: Option<u64>,
    panel: Option<Panel>,
}

struct Panel {
    child: Child,
    incoming: Receiver<Value>,
    outgoing: SyncSender<String>,
    membership: Option<u64>,
    mpv_pipe: String,
    was_active: bool,
}

impl Drop for Panel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // mpv retains overlays after an IPC client exits, including a helper
        // crash. Clear the two reserved IDs before another panel can start.
        if self.was_active {
            clear_mpv_overlays(&self.mpv_pipe);
        }
    }
}

fn clear_mpv_overlays(endpoint: &str) {
    if endpoint.starts_with(r"\\.\pipe\")
        && let Ok(mut pipe) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(endpoint)
    {
        let _ = pipe.write_all(
            b"{\"command\":[\"overlay-remove\",61]}\n{\"command\":[\"overlay-remove\",60]}\n",
        );
    }
}

impl GuiClientSession {
    pub(in crate::app) fn set_casting_enabled(&mut self, enabled: bool) {
        self.casting.disabled = !enabled;
        if !enabled {
            self.casting.stop();
        }
    }

    pub(in crate::app) fn cast_status(&self) -> RoomCastStatus {
        RoomCastStatus {
            supported: self.casting.supported && !self.casting.disabled,
            presenter: self.casting.presenter.clone(),
            role: self.casting.role.clone(),
            panel_open: self.casting.panel.is_some(),
            watch_requests: self.casting.watch_requests,
        }
    }

    pub(in crate::app) fn stop_casting(&mut self) {
        self.casting.stop();
    }

    pub(in crate::app) fn open_casting(&mut self, ipc_path: &str) -> Result<(), String> {
        if self.casting.disabled {
            return Err("Enable Casting in Plugins first.".into());
        }
        if !self.casting.supported
            || !self.runtime.session().is_active()
            || self.runtime.session().room_switch_pending()
        {
            return Err("Join a room on a casting-enabled server over TLS or loopback.".into());
        }
        if let Some(panel) = &self.casting.panel {
            return panel
                .outgoing
                .try_send("show".into())
                .map_err(|_| "Casting controls are unavailable.".to_owned());
        }
        self.casting.panel = Some(Panel::launch(ipc_path).map_err(|e| {
            format!(
                "Could not open the WebView2 casting helper. Check the casting installation. {e}"
            )
        })?);
        Ok(())
    }
}

impl Panel {
    fn launch(ipc_path: &str) -> std::io::Result<Self> {
        #[cfg(not(test))]
        let file = std::env::current_exe()?
            .with_file_name("casting")
            .join("SorotteCast.exe");
        #[cfg(test)]
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug/casting/SorotteCast.exe");
        let mut child = Command::new(file)
            .env("SOROTTE_CAST_MPV_PIPE", ipc_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (commands, incoming) = mpsc::sync_channel(8);
        let (outgoing, replies) = mpsc::sync_channel::<String>(8);
        let panel = Self {
            child,
            incoming,
            outgoing,
            membership: None,
            mpv_pipe: ipc_path.to_owned(),
            was_active: false,
        };
        thread::Builder::new()
            .name("cast-command".into())
            .spawn(move || {
                for line in BufReader::new(output).lines().map_while(Result::ok) {
                    if line.len() > 16384 || serde_json::from_str::<cast::Request>(&line).is_err() {
                        break;
                    }
                    if commands.send(serde_json::from_str(&line).unwrap()).is_err() {
                        break;
                    }
                }
            })?;
        thread::Builder::new()
            .name("cast-reply".into())
            .spawn(move || {
                for line in replies {
                    if writeln!(input, "{line}").is_err() {
                        break;
                    }
                }
            })?;
        Ok(panel)
    }
}

impl Casting {
    pub(super) fn active_room(&self, room: Option<&str>) -> Option<String> {
        if self.supported {
            room.map(str::to_owned)
        } else {
            None
        }
    }
    fn stop(&mut self) {
        if let Some(id) = self.panel.as_ref().and_then(|p| p.membership) {
            self.pending_leave = Some(id);
        }
        self.close();
    }
    pub(super) fn close(&mut self) {
        self.last_status = None;
        self.presenter = None;
        self.role = None;
        self.watch_requests = 0;
        self.panel = None;
    }
    pub(super) fn disconnect(&mut self) {
        *self = Self {
            disabled: self.disabled,
            ..Default::default()
        };
    }
    pub(super) fn receive(&mut self, message: &ProtocolMessage, room: Option<&str>) -> bool {
        if let ProtocolMessage::Hello(hello) = message {
            self.disconnect();
            self.supported = hello
                .hello
                .features
                .as_ref()
                .is_some_and(|f| f[cast::KEY] == true);
        }
        let ProtocolMessage::Set(set) = message else {
            return false;
        };
        let Some(reply) = set.set.extra.get(cast::KEY) else {
            return false;
        };
        if reply.get("room").is_some() && reply["room"].as_str() != room {
            return true;
        }
        let discovery = reply["status"] == true;
        if discovery && self.panel.is_some() {
            return true;
        }
        if !self.disabled {
            self.presenter = reply["presenter"].as_str().map(str::to_owned);
        }
        if discovery {
            return true;
        }
        if self.panel.is_none() && reply["role"].is_string() {
            self.pending_leave = reply["id"].as_u64();
        }
        if let Some(panel) = self.panel.as_mut() {
            self.role = reply["role"].as_str().map(str::to_owned);
            self.watch_requests = reply["viewers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|v| v["approved"] == false)
                .count();
            panel.was_active |= matches!(self.role.as_deref(), Some("presenter" | "viewer"));
            panel.membership = reply["role"].as_str().and_then(|_| reply["id"].as_u64());
            if panel.outgoing.try_send(reply.to_string()).is_err() {
                self.stop();
            }
        }
        true
    }
    pub(super) fn next_line(&mut self, switching: bool) -> Option<String> {
        if let Some(id) = self.pending_leave.take() {
            return encode_message_line(&cast::message(json!({"op":"leave","id":id}))).ok();
        }
        if !self.supported || self.disabled || switching {
            return None;
        }
        let Some(panel) = self.panel.as_mut() else {
            if self
                .last_status
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
            {
                return None;
            }
            self.last_status = Some(Instant::now());
            return encode_message_line(&cast::message(json!({"op":"status"}))).ok();
        };
        let value = match panel.incoming.try_recv() {
            Ok(request) => request,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                let id = panel.membership;
                self.close();
                json!({"op":"leave", "id":id?})
            }
        };
        encode_message_line(&cast::message(value)).ok()
    }
}

#[tokio::test]
async fn casting_cleanup_only_removes_the_reserved_mpv_overlays() {
    use tokio::io::AsyncReadExt;
    use tokio::net::windows::named_pipe::ServerOptions;
    let path = format!(r"\\.\pipe\sorotte-cleanup-test-{}", std::process::id());
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&path)
        .unwrap();
    let client = thread::spawn(move || clear_mpv_overlays(&path));
    let mut bytes = [0; 128];
    let n = tokio::time::timeout(Duration::from_secs(3), async {
        server.connect().await.unwrap();
        server.read(&mut bytes).await.unwrap()
    })
    .await
    .unwrap();
    client.join().unwrap();
    let commands: Vec<Value> = std::str::from_utf8(&bytes[..n])
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(
        commands,
        [
            json!({"command":["overlay-remove",61]}),
            json!({"command":["overlay-remove",60]})
        ]
    );
}

#[test]
fn casting_discovery_uses_the_room_session_without_joining_and_stops_when_disabled() {
    let mut session = GuiClientSession::new("alice", "one");
    session.deliver_outbound_protocol_lines().unwrap();
    session.apply_message_json(r#"{"Hello":{"username":"alice","room":{"name":"one"},"version":"1.7.5","features":{"sorotteCastV1":true}}}"#).unwrap();
    assert!(
        session
            .deliver_outbound_protocol_lines()
            .unwrap()
            .iter()
            .any(|s| s.contains("\"op\":\"status\""))
    );
    assert!(
        session
            .deliver_outbound_protocol_lines()
            .unwrap()
            .is_empty()
    );
    session
        .apply_message_json(
            r#"{"Set":{"sorotteCastV1":{"room":"other","status":true,"presenter":"other"}}}"#,
        )
        .unwrap();
    assert_eq!(session.cast_status().presenter, None);
    session
        .apply_message_json(
            r#"{"Set":{"sorotteCastV1":{"room":"one","status":true,"presenter":"bob"}}}"#,
        )
        .unwrap();
    assert_eq!(session.cast_status().presenter.as_deref(), Some("bob"));
    assert!(!session.cast_status().panel_open);
    session.set_casting_enabled(false);
    assert!(!session.cast_status().supported);
    assert!(
        session
            .deliver_outbound_protocol_lines()
            .unwrap()
            .is_empty()
    );
    assert!(session.open_casting("").is_err());
    session.set_casting_enabled(true);
    assert!(session.cast_status().supported);
    assert_eq!(session.cast_status().presenter, None);
}

#[test]
#[ignore = "requires scripts/build-cast-panel.ps1 and an interactive Windows desktop"]
fn casting_panel_uses_the_existing_session_and_stops_on_room_switch() {
    let mut session = GuiClientSession::new("alice", "one");
    assert!(session.open_casting("").is_err());
    session.deliver_outbound_protocol_lines().unwrap();
    session.apply_message_json(r#"{"Hello":{"username":"alice","room":{"name":"one"},"version":"1.7.5","features":{"sorotteCastV1":true}}}"#).unwrap();
    session.open_casting("").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    for _ in 0..2 {
        loop {
            assert!(std::time::Instant::now() < deadline, "no panel heartbeat");
            if session
                .deliver_outbound_protocol_lines()
                .unwrap()
                .iter()
                .any(|line| {
                    serde_json::from_str::<Value>(line).unwrap()["Set"][cast::KEY]["op"] == "poll"
                })
            {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        session.apply_message_json(r#"{"Set":{"sorotteCastV1":{"room":"one","paused":true,"canPresent":true,"role":"waiting","id":7,"presenter":"bob"}}}"#).unwrap();
        assert_eq!(session.casting.panel.as_ref().unwrap().membership, Some(7));
    }
    session.set_room("two".into()).unwrap();
    assert!(session.casting.panel.is_none());
}
