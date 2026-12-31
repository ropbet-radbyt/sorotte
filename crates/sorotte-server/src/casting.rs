//! The room actor owns approvals. Only the media thread processes SDP or UDP.
use super::*;
use sorotte_protocol::cast::{self, Request};
use std::{net::SocketAddr, time::Duration};
mod media;
#[cfg(test)]
mod tests;

const LEASE: Duration = Duration::from_secs(15);
const MAX_ROOMS: usize = 4;
const MAX_VIEWERS: usize = 6;
#[derive(Debug)]
pub(super) struct Service {
    worker: media::Worker,
    rooms: BTreeMap<String, Cast>,
    next: u64,
    last_offer: BTreeMap<String, Instant>,
}
#[derive(Debug)]
struct Cast {
    id: u64,
    owner: String,
    presenter: Participant,
    epoch: u64,
    viewers: BTreeMap<String, Participant>,
}
#[derive(Debug)]
struct Participant {
    ticket: u64,
    approved: bool,
    heartbeat: Instant,
    link: Option<media::Link>,
}
impl Participant {
    fn alive(&self) -> bool {
        self.heartbeat.elapsed() < LEASE && self.link.as_ref().is_none_or(media::Link::alive)
    }
}
impl ServerRuntime {
    /// Enable the optional WebRTC worker before spawning the room actor.
    pub fn enable_casting(
        &mut self,
        bind: SocketAddr,
        advertised: Option<SocketAddr>,
    ) -> std::io::Result<()> {
        self.casting = Some(Service {
            worker: media::Worker::bind(bind, advertised)?,
            rooms: BTreeMap::new(),
            next: 0,
            last_offer: BTreeMap::new(),
        });
        Ok(())
    }
    pub(super) fn drop_cast_member(&mut self, id: &str) {
        if let Some(service) = self.casting.as_mut() {
            service.last_offer.remove(id);
            service.rooms.retain(|_, cast| {
                cast.viewers.remove(id);
                cast.owner != id
            });
        }
    }
    pub(super) fn prune_casts(&mut self) {
        if self.casting.as_ref().is_none_or(|s| s.rooms.is_empty()) {
            return;
        }
        let mut service = self.casting.take().unwrap();
        service.rooms.retain(|room, cast| {
            let present = |id: &str| {
                self.sessions.get(id).is_some_and(|s| s.room == *room)
                    && !self.playback_barrier_fenced_clients.contains(id)
            };
            if !present(&cast.owner)
                || !cast.presenter.alive()
                || !self.user_can_control_playlist(&self.sessions[&cast.owner].username, room)
                || self
                    .room_playback_states
                    .get(room)
                    .is_some_and(|state| !state.paused)
                || self.room_playlists.get(room).map_or(0, |p| p.epoch) != cast.epoch
            {
                return false;
            }
            cast.viewers.retain(|id, p| present(id) && p.alive());
            true
        });
        self.casting = Some(service);
    }
    pub(super) fn cast_request(
        &mut self,
        id: &str,
        value: Value,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        if !self.cast_transport || self.casting.is_none() {
            return Ok(vec![]);
        }
        self.prune_casts();
        let Some(session) = self.sessions.get(id) else {
            return Ok(vec![]);
        };
        let room = &session.room;
        let can_present = self.user_can_control_playlist(&session.username, room);
        let paused = self.room_playback_states.get(room).is_none_or(|s| s.paused);
        let epoch = self.room_playlists.get(room).map_or(0, |p| p.epoch);
        let service = self.casting.as_mut().unwrap();
        let request = serde_json::from_value(value);
        if matches!(request, Ok(Request::Status)) {
            let mut status = json!({"status":true, "room":room});
            if let Some(active) = service.rooms.get(room) {
                status["presenter"] = json!(self.sessions[&active.owner].username);
            }
            let msg = cast::message(status);
            return Ok(
                if message_fits_line_limit(&msg, session.capabilities.frame_limit())? {
                    vec![DirectedProtocolMessage::new(id, msg)]
                } else {
                    vec![]
                },
            );
        }
        let result = match request {
            Ok(command) => service.apply(command, id, room, can_present, paused, epoch),
            Err(_) => Err("Invalid casting command."),
        };
        let mut reply = json!({"room":room,"canPresent":can_present,"paused":paused});
        if let Err(err) = result {
            reply["error"] = json!(err);
        }
        if let Some(c) = service.rooms.get_mut(room) {
            reply["id"] = json!(c.id);
            reply["presenter"] = json!(self.sessions[&c.owner].username);
            let participant = if id == c.owner {
                reply["role"] = json!("presenter");
                let mut viewers = Vec::with_capacity(c.viewers.len());
                for (client, viewer) in &c.viewers {
                    viewers.push(json!({
                        "ticket": viewer.ticket,
                        "name": self.sessions[client].username,
                        "approved": viewer.approved,
                    }));
                }
                reply["viewers"] = Value::Array(viewers);
                Some(&mut c.presenter)
            } else {
                c.viewers.get_mut(id)
            };
            if let Some(p) = participant {
                p.heartbeat = Instant::now();
                if id != c.owner {
                    reply["role"] = json!(if p.link.is_some() {
                        "viewer"
                    } else if p.approved {
                        "approved"
                    } else {
                        "waiting"
                    });
                }
                if let Some(link) = p.link.as_mut() {
                    link.renew();
                    if let Some(answer) = link.answer() {
                        reply["answer"] = Value::String(answer)
                    }
                }
            }
        }
        let msg = cast::message(reply);
        if !message_fits_line_limit(&msg, session.capabilities.frame_limit())? {
            self.drop_cast_member(id);
            return Ok(vec![DirectedProtocolMessage::new(
                id,
                cast::message(json!({"error":"Casting response too large."})),
            )]);
        }
        Ok(vec![DirectedProtocolMessage::new(id, msg)])
    }
}

impl Service {
    fn offer(
        &mut self,
        id: &str,
        cast: u64,
        publish: bool,
        sdp: String,
    ) -> Result<media::Link, &'static str> {
        if sdp.len() > cast::MAX_OFFER || sdp.is_empty() {
            return Err("Invalid media offer.");
        }
        if self
            .last_offer
            .get(id)
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            return Err("Please wait before connecting again.");
        }
        self.last_offer.insert(id.into(), Instant::now());
        self.worker.connect(cast, publish, sdp)
    }
    fn apply(
        &mut self,
        request: Request,
        client: &str,
        room: &str,
        can_present: bool,
        paused: bool,
        epoch: u64,
    ) -> Result<(), &'static str> {
        let now = Instant::now();
        let id = match request {
            Request::Status | Request::Poll => return Ok(()),
            // Closing a peer may reach the media thread before its Leave arrives.
            Request::Leave { id } => {
                if self.rooms.get(room).is_none_or(|c| c.id != id) {
                    return Ok(());
                }
                id
            }
            Request::Start { room: name, offer } => {
                if room != name {
                    return Err("Room changed.");
                }
                if !can_present {
                    return Err("Only a controller can present here.");
                }
                if !paused {
                    return Err("Pause room playback before sharing.");
                }
                if self.rooms.contains_key(room) {
                    return Err("Someone is already sharing.");
                }
                if self.rooms.len() >= MAX_ROOMS {
                    return Err("The casting relay is full.");
                }
                self.next += 1;
                let id = self.next;
                let link = self.offer(client, id, true, offer)?;
                self.rooms.insert(
                    room.into(),
                    Cast {
                        id,
                        owner: client.into(),
                        epoch,
                        presenter: Participant {
                            ticket: 0,
                            approved: true,
                            heartbeat: now,
                            link: Some(link),
                        },
                        viewers: BTreeMap::new(),
                    },
                );
                return Ok(());
            }
            Request::Watch { id } | Request::Decide { id, .. } | Request::Join { id, .. } => id,
        };
        let c = self
            .rooms
            .get_mut(room)
            .filter(|c| c.id == id)
            .ok_or("This share has ended.")?;
        match request {
            Request::Watch { .. } => {
                if c.owner == client || c.viewers.contains_key(client) {
                    return Err("Already participating.");
                }
                if c.viewers.len() >= MAX_VIEWERS {
                    return Err("The viewer list is full.");
                }
                self.next += 1;
                c.viewers.insert(
                    client.into(),
                    Participant {
                        ticket: self.next,
                        approved: false,
                        heartbeat: now,
                        link: None,
                    },
                );
            }
            Request::Decide { ticket, allow, .. } => {
                if c.owner != client {
                    return Err("Only the presenter can approve viewers.");
                }
                let key = c
                    .viewers
                    .iter()
                    .find(|(_, p)| p.ticket == ticket)
                    .map(|(k, _)| k.clone())
                    .ok_or("Viewer left.")?;
                if allow {
                    c.viewers.get_mut(&key).unwrap().approved = true;
                } else {
                    c.viewers.remove(&key);
                }
            }
            Request::Join { offer, .. } => {
                if !c
                    .viewers
                    .get(client)
                    .is_some_and(|v| v.approved && v.link.is_none())
                {
                    return Err("Presenter approval required.");
                }
                let link = self.offer(client, id, false, offer)?;
                self.rooms
                    .get_mut(room)
                    .unwrap()
                    .viewers
                    .get_mut(client)
                    .unwrap()
                    .link = Some(link);
            }
            Request::Leave { .. } => {
                if c.owner == client {
                    self.rooms.remove(room);
                } else {
                    c.viewers.remove(client);
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}
