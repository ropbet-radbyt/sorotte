//! The room actor owns membership and playback. Only the media thread processes SDP or media.
use super::*;
use sorotte_protocol::cast::{self, Request};
use std::{net::SocketAddr, time::Duration};
mod media;
mod tcp;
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
    codec: cast::VideoCodec,
    presenter: Participant,
    epoch: u64,
    // While the media worker validates SDP, never interrupt playback or
    // advertise a share. A concurrent transport change supersedes the offer.
    starting: Option<u64>,
    viewers: BTreeMap<String, Participant>,
}
#[derive(Debug)]
struct Participant {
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
    fn cast_revision(&self, room: &str) -> u64 {
        self.room_participant_status_scopes
            .get(room)
            .map_or(0, |scope| scope.transport_revision)
    }

    fn pause_for_cast(
        &mut self,
        id: &str,
        room: &str,
        actor: &str,
    ) -> Result<Vec<DirectedProtocolMessage>, ServerRuntimeError> {
        let now = self.current_time_seconds();
        let before = self.room_playback_state_at(room, now);
        let mut out = self.retire_awaiting_playback_barrier_decision(id, room);
        out.extend(self.claim_user_pause_ownership(room, actor));
        if !before.paused {
            let state = self.room_playback_state_mut(room);
            state.position = before.position;
            state.paused = true;
            state.updated_at_seconds = now;
            state.set_by = Some(actor.to_owned());
            self.advance_transport_authority_revision(room);
            self.seed_room_client_playback_states(room, before.position, now);
            self.persist_room_if_needed(room)?;
            for peer in self.clients_in_room(room) {
                out.push(DirectedProtocolMessage::new(
                    peer.clone(),
                    self.forced_state_sync_message_for_client(
                        &peer,
                        before.position,
                        true,
                        false,
                        Some(actor),
                    ),
                ));
            }
        }
        Ok(out)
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
                || match cast.starting {
                    Some(revision) => revision != self.cast_revision(room),
                    None => self
                        .room_playback_states
                        .get(room)
                        .is_some_and(|state| !state.paused),
                }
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
        let revision = self.cast_revision(room);
        let service = self.casting.as_mut().unwrap();
        let request = serde_json::from_value(value);
        if matches!(request, Ok(Request::Status)) {
            let mut status = json!({"status":true, "room":room});
            if let Some(active) = service.rooms.get(room).filter(|c| c.starting.is_none()) {
                status["id"] = json!(active.id);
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
            Ok(command) => service.apply(command, id, room, can_present, revision, epoch),
            Err(_) => Err("Invalid casting command."),
        };
        let mut reply = json!({"room":room,"fullHd":true,"canPresent":can_present,"paused":paused});
        reply["videoCodecs"] = json!([
            cast::VideoCodec::H264,
            cast::VideoCodec::H265,
            cast::VideoCodec::Av1
        ]);
        if let Err(err) = result {
            reply["error"] = json!(err);
        }
        if let Some(c) = service
            .rooms
            .get_mut(room)
            .filter(|c| c.starting.is_none() || c.owner == id)
        {
            reply["id"] = json!(c.id);
            reply["codec"] = json!(c.codec);
            reply["presenter"] = json!(self.sessions[&c.owner].username);
            let participant = if id == c.owner {
                reply["role"] = json!("presenter");
                reply["viewerCount"] = json!(c.viewers.len());
                Some(&mut c.presenter)
            } else {
                c.viewers.get_mut(id)
            };
            if let Some(p) = participant {
                p.heartbeat = Instant::now();
                if id != c.owner {
                    reply["role"] = json!("viewer");
                }
                if let Some(link) = p.link.as_mut() {
                    link.renew();
                    if let Some(answer) = link.answer() {
                        if id == c.owner && c.starting.take().is_some() {
                            reply["paused"] = json!(true);
                        }
                        reply["answer"] = Value::String(answer)
                    }
                }
            }
        }
        let start = reply["role"] == "presenter" && reply["answer"].is_string();
        let msg = cast::message(reply);
        if !message_fits_line_limit(&msg, session.capabilities.frame_limit())? {
            self.drop_cast_member(id);
            return Ok(vec![DirectedProtocolMessage::new(
                id,
                cast::message(json!({"error":"Casting response too large."})),
            )]);
        }
        let mut out = if start {
            self.pause_for_cast(id, &room.clone(), &session.username.clone())?
        } else {
            Vec::new()
        };
        out.push(DirectedProtocolMessage::new(id, msg));
        Ok(out)
    }
}

impl Service {
    fn offer(
        &mut self,
        id: &str,
        cast: u64,
        publish: bool,
        full_hd: bool,
        codec: cast::VideoCodec,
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
        self.worker.connect(cast, publish, full_hd, codec, sdp)
    }
    fn apply(
        &mut self,
        request: Request,
        client: &str,
        current_room: &str,
        can_present: bool,
        revision: u64,
        epoch: u64,
    ) -> Result<(), &'static str> {
        let now = Instant::now();
        let id = match request {
            Request::Status | Request::Poll => return Ok(()),
            // Closing a peer may reach the media thread before its Leave arrives.
            Request::Leave { id } => {
                if self.rooms.get(current_room).is_none_or(|c| c.id != id) {
                    return Ok(());
                }
                id
            }
            Request::Start {
                room,
                offer,
                codec,
                full_hd,
            } => {
                if room != current_room {
                    return Err("Room changed.");
                }
                if !can_present {
                    return Err("Only a controller can present here.");
                }
                if self.rooms.contains_key(current_room) {
                    return Err("Someone is already sharing.");
                }
                if self.rooms.len() >= MAX_ROOMS {
                    return Err("The casting relay is full.");
                }
                self.next += 1;
                let id = self.next;
                let link = self.offer(client, id, true, full_hd, codec, offer)?;
                self.rooms.insert(
                    room,
                    Cast {
                        id,
                        owner: client.into(),
                        codec,
                        epoch,
                        starting: Some(revision),
                        presenter: Participant {
                            heartbeat: now,
                            link: Some(link),
                        },
                        viewers: BTreeMap::new(),
                    },
                );
                return Ok(());
            }
            Request::Join { id, .. } => id,
        };
        let c = self
            .rooms
            .get_mut(current_room)
            .filter(|c| c.id == id)
            .ok_or("This share has ended.")?;
        match request {
            Request::Join {
                offer,
                full_hd,
                codec,
                ..
            } => {
                if c.starting.is_some() {
                    return Err("This share has not started yet.");
                }
                if c.codec != codec {
                    return Err(
                        "This cast uses a different video codec. Update your client or ask the presenter to use H.264.",
                    );
                }
                if c.owner == client || c.viewers.contains_key(client) {
                    return Err("Already participating.");
                }
                if c.viewers.len() >= MAX_VIEWERS {
                    return Err("The viewer list is full.");
                }
                let link = self.offer(client, id, false, full_hd, codec, offer)?;
                self.rooms.get_mut(current_room).unwrap().viewers.insert(
                    client.into(),
                    Participant {
                        heartbeat: now,
                        link: Some(link),
                    },
                );
            }
            Request::Leave { .. } => {
                if c.owner == client {
                    self.rooms.remove(current_room);
                } else {
                    c.viewers.remove(client);
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}
