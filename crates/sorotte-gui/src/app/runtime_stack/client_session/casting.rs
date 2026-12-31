//! A local WebView2 helper owns capture and decoding. Only negotiated Set
//! messages cross the pipes. Neither pipe may block the session owner.
use super::*;
use crate::app::casting_defaults::CastDefaults;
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
    stream_id: Option<u64>,
    pending_leave: Option<u64>,
    pub(super) error: Option<String>,
    panel: Option<Panel>,
}

struct Panel {
    child: Child,
    incoming: Receiver<Result<Value, String>>,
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
        // crash. Clear the reserved IDs before another panel can start.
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
            b"{\"command\":[\"overlay-remove\",62]}\n{\"command\":[\"overlay-remove\",61]}\n{\"command\":[\"overlay-remove\",60]}\n",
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
        }
    }

    pub(in crate::app) fn stop_casting(&mut self) {
        self.casting.stop();
    }

    pub(in crate::app) fn open_casting(
        &mut self,
        ipc_path: &str,
        defaults: &CastDefaults,
    ) -> Result<(), String> {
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
        self.casting.panel = Some(Panel::launch(ipc_path, self.casting.stream_id, defaults).map_err(|e| {
            format!(
                "Could not open the WebView2 casting helper. Check the casting installation. {e}"
            )
        })?);
        Ok(())
    }
}

impl Panel {
    fn launch(
        ipc_path: &str,
        watch_id: Option<u64>,
        defaults: &CastDefaults,
    ) -> std::io::Result<Self> {
        let file = std::env::current_exe()?
            .with_file_name("casting")
            .join("SorotteCast.exe");
        let mut command = Command::new(file);
        command.env("SOROTTE_CAST_DEFAULTS", defaults.helper_options());
        command.env_remove("SOROTTE_CAST_WATCH");
        if let Some(id) = watch_id {
            command.env("SOROTTE_CAST_WATCH", id.to_string());
        }
        Self::spawn(command, ipc_path)
    }

    fn spawn(mut command: Command, ipc_path: &str) -> std::io::Result<Self> {
        let mut child = command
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
                    if let Some(message) = line.strip_prefix("viewer-error:") {
                        let _ = commands.send(Err(message.chars().take(512).collect()));
                        break;
                    }
                    if line.len() > 16384 || serde_json::from_str::<cast::Request>(&line).is_err() {
                        break;
                    }
                    if commands
                        .send(Ok(serde_json::from_str(&line).unwrap()))
                        .is_err()
                    {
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
        self.stream_id = None;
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
            self.stream_id = reply["id"].as_u64();
        }
        if discovery {
            return true;
        }
        if self.panel.is_none() && reply["role"].is_string() {
            self.pending_leave = reply["id"].as_u64();
        }
        if let Some(panel) = self.panel.as_mut() {
            self.role = reply["role"].as_str().map(str::to_owned);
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
            Ok(Ok(request)) => request,
            Ok(Err(message)) => {
                let id = panel.membership;
                self.error = Some(message);
                self.close();
                json!({"op":"leave", "id":id?})
            }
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

#[cfg(test)]
mod process_fault_tests {
    use super::*;
    use std::os::windows::process::CommandExt;

    fn header(session: &mut GuiClientSession) -> crate::app::SorotteGuiShellAppState {
        use crate::app::{SorotteGuiShellAppState, testing::support::runtime_state_for_shell};
        let mut shell = SorotteGuiShellAppState::from_stored_settings(&Default::default());
        let snapshot = session
            .main_window_runtime_snapshot(&runtime_state_for_shell(&shell))
            .unwrap();
        assert!(shell.apply_main_window_runtime_snapshot(snapshot));
        shell
    }

    fn connected() -> GuiClientSession {
        let mut session = GuiClientSession::new("alice", "one");
        assert!(
            session
                .open_casting("", &CastDefaults::from_settings(&Default::default()))
                .is_err()
        );
        session.deliver_outbound_protocol_lines().unwrap();
        session.apply_message_json(r#"{"Hello":{"username":"alice","room":{"name":"one"},"version":"1.7.5","features":{"sorotteCastV2":true}}}"#).unwrap();
        session
    }

    fn with_panel() -> GuiClientSession {
        // One poll, wait for a reply, then send a malformed frame and exit.
        // Use anonymous pipes just like the WebView2 process, with no desktop.
        let mut command = Command::new("cmd.exe");
        command
            .creation_flags(0x08000000)
            .raw_arg(r#"/d /q /c echo {"op":"poll"}&set /p reply=&echo invalid"#);
        let mut session = connected();
        session.casting.panel = Some(Panel::spawn(command, "").unwrap());
        assert_eq!(wait_for_op(&mut session, "poll"), json!({"op":"poll"}));
        session
    }

    fn wait_for_op(session: &mut GuiClientSession, op: &str) -> Value {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            for line in session.deliver_outbound_protocol_lines().unwrap() {
                let mut frame: Value = serde_json::from_str(&line).unwrap();
                let message = &mut frame["Set"][cast::KEY];
                if message["op"] == op {
                    return message.take();
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("missing panel command {op}");
    }

    #[test]
    fn viewer_errors_stay_local_and_release_membership() {
        let mut command = Command::new("cmd.exe");
        command
            .creation_flags(0x08000000)
            .raw_arg(r#"/d /q /c set /p reply=&echo viewer-error:Cannot play H.265"#);
        let mut session = connected();
        session.casting.panel = Some(Panel::spawn(command, "").unwrap());
        session
            .apply_message_json(
                r#"{"Set":{"sorotteCastV2":{"room":"one","role":"viewer","id":9}}}"#,
            )
            .unwrap();
        assert_eq!(
            wait_for_op(&mut session, "leave"),
            json!({"op":"leave","id":9})
        );
        assert_eq!(session.casting.error.as_deref(), Some("Cannot play H.265"));
        assert!(!session.cast_status().panel_open);
    }

    #[test]
    fn panel_exit_leaves_once_without_forwarding_malformed_input() {
        let mut session = with_panel();
        session.apply_message_json(r#"{"Set":{"sorotteCastV2":{"room":"one","role":"presenter","id":9,"viewerCount":2}}}"#).unwrap();
        let status = session.cast_status();
        assert_eq!(status.role.as_deref(), Some("presenter"));
        let tree = header(&mut session).main_window_widget_tree();
        assert!(tree.find("main-window:cast").is_none());
        assert_eq!(
            tree.find("main-window:cast-stop").unwrap().label,
            "Stop sharing"
        );
        assert_eq!(
            wait_for_op(&mut session, "leave"),
            json!({"op":"leave","id":9})
        );
        assert!(!session.cast_status().panel_open);
        let tree = header(&mut session).main_window_widget_tree();
        assert!(tree.find("main-window:cast-stop").is_none());
        assert_eq!(tree.find("main-window:cast").unwrap().label, "Cast");
        assert!(
            session
                .deliver_outbound_protocol_lines()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn stopping_a_panel_reaps_it_and_declines_late_membership() {
        let mut session = with_panel();
        session
            .open_casting("", &CastDefaults::from_settings(&Default::default()))
            .unwrap();
        session.stop_casting();
        assert!(!session.cast_status().panel_open);
        session
            .apply_message_json(
                r#"{"Set":{"sorotteCastV2":{"room":"one","role":"viewer","id":7}}}"#,
            )
            .unwrap();
        assert_eq!(
            wait_for_op(&mut session, "leave"),
            json!({"op":"leave","id":7})
        );
        let mut session = with_panel();
        session
            .apply_message_json(
                r#"{"Set":{"sorotteCastV2":{"room":"one","role":"viewer","id":8}}}"#,
            )
            .unwrap();
        let tree = header(&mut session).main_window_widget_tree();
        assert_eq!(
            tree.find("main-window:cast-stop").unwrap().label,
            "Leave cast"
        );
        session.set_casting_enabled(false);
        assert_eq!(
            wait_for_op(&mut session, "leave"),
            json!({"op":"leave","id":8})
        );
        assert!(!session.cast_status().panel_open);
        session.set_casting_enabled(true);
        session.set_room("two".into()).unwrap();
        assert!(session.casting.next_line(true).is_none());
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
                json!({"command":["overlay-remove",62]}),
                json!({"command":["overlay-remove",61]}),
                json!({"command":["overlay-remove",60]})
            ]
        );
    }

    #[test]
    fn casting_discovery_uses_the_room_session_without_joining_and_stops_when_disabled() {
        let mut session = GuiClientSession::new("alice", "one");
        session.deliver_outbound_protocol_lines().unwrap();
        session.apply_message_json(r#"{"Hello":{"username":"alice","room":{"name":"one"},"version":"1.7.5","features":{"sorotteCastV2":true}}}"#).unwrap();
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
                r#"{"Set":{"sorotteCastV2":{"room":"other","status":true,"presenter":"other"}}}"#,
            )
            .unwrap();
        assert_eq!(session.cast_status().presenter, None);
        session
            .apply_message_json(
                r#"{"Set":{"sorotteCastV2":{"room":"one","status":true,"presenter":"bob"}}}"#,
            )
            .unwrap();
        assert_eq!(session.cast_status().presenter.as_deref(), Some("bob"));
        let tree = header(&mut session).main_window_widget_tree();
        assert_eq!(tree.find("main-window:cast").unwrap().label, "Watch bob");
        assert!(!session.cast_status().panel_open);
        session.set_casting_enabled(false);
        assert!(!session.cast_status().supported);
        assert!(
            session
                .deliver_outbound_protocol_lines()
                .unwrap()
                .is_empty()
        );
        assert!(
            session
                .open_casting("", &CastDefaults::from_settings(&Default::default()))
                .is_err()
        );
        session.set_casting_enabled(true);
        assert!(session.cast_status().supported);
        assert_eq!(session.cast_status().presenter, None);
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires scripts/build-cast-panel.ps1 and an interactive Windows desktop"]
fn casting_panel_uses_the_existing_session_and_stops_on_room_switch() {
    let mut session = GuiClientSession::new("alice", "one");
    assert!(
        session
            .open_casting("", &CastDefaults::from_settings(&Default::default()))
            .is_err()
    );
    session.deliver_outbound_protocol_lines().unwrap();
    session.apply_message_json(r#"{"Hello":{"username":"alice","room":{"name":"one"},"version":"1.7.5","features":{"sorotteCastV2":true}}}"#).unwrap();
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug/casting/SorotteCast.exe");
    session.casting.panel = Some(Panel::spawn(Command::new(file), "").unwrap());
    session
        .open_casting("", &CastDefaults::from_settings(&Default::default()))
        .unwrap();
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
        session.apply_message_json(r#"{"Set":{"sorotteCastV2":{"room":"one","paused":true,"canPresent":true,"id":7,"presenter":"bob"}}}"#).unwrap();
        assert_eq!(session.casting.panel.as_ref().unwrap().membership, None);
    }
    session.set_room("two".into()).unwrap();
    assert!(session.casting.panel.is_none());
}
