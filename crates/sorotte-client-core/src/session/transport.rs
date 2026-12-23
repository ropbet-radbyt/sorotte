use super::*;

/// Wire identity of one local transport mutation. Each adapter also owns
/// its connection and media lifetime. Neither a periodic timestamp nor a
/// matching position alone can authorize a later command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TransportReceipt {
    pub base_revision: u64,
    pub target_position: f64,
    pub is_seek: bool,
    pub paused: bool,
    pub client_counter: u32,
}

impl TransportReceipt {
    pub fn capture(session: &ClientSession, state: &StatePayload) -> Option<Self> {
        let playstate = state.playstate.as_ref()?;
        let base_revision = session.current_room_transport_revision()?;
        let client_counter = state.ignoring_on_the_fly.as_ref()?.client?;
        if playstate.transport_revision().ok().flatten() != Some(base_revision)
            || base_revision == 0
            || base_revision == u64::MAX
            || client_counter == 0
            || client_counter == u32::MAX
        {
            return None;
        }
        Some(Self {
            base_revision,
            client_counter,
            target_position: playstate.position.filter(|p| p.is_finite() && *p >= 0.0)?,
            is_seek: playstate.do_seek == Some(true),
            paused: playstate.paused?,
        })
    }

    /// Counters reset on server acknowledgement. A reused counter on the
    /// same revision cannot distinguish two operations within one scope.
    pub fn repeats_counter(self, previous: Self) -> bool {
        self.base_revision == previous.base_revision
            && self.client_counter <= previous.client_counter
    }

    /// Capture before reconciliation resets the session's in-flight counters.
    pub fn matches_counter(self, inbound: &ClientStateUpdate) -> bool {
        inbound.ignoring_on_the_fly.as_ref().and_then(|i| i.client) == Some(self.client_counter)
    }

    /// Only the immediately following, actually admitted local revision
    /// can carry a newer pause intent across this command.
    pub fn admitted(self, session: &ClientSession) -> bool {
        session.current_room_transport_revision() == self.base_revision.checked_add(1)
            && session.username().is_some()
            && session.current_room_playstate().is_some_and(|p| {
                p.set_by.as_deref() == session.username()
                    && (p.do_seek == Some(true)) == self.is_seek
                    && p.paused == Some(self.paused)
                    && p.position.is_some_and(|position| {
                        position.is_finite()
                            && position >= 0.0
                            && (!self.is_seek || position == self.target_position)
                    })
            })
    }
}
