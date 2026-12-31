//! Passive ICE-TCP. RFC 4571 frames the same encrypted WebRTC datagrams as UDP.
//! Only the media thread touches sockets. No per-connection tasks or blocking writes.
use super::media::State;
use std::{
    collections::{BTreeMap, VecDeque},
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    sync::Weak,
    time::{Duration, Instant},
};

const MAX_CONNECTIONS: usize = 64;
const MAX_PENDING: usize = 256 * 1024;
const MAX_PACKET: usize = 4096;

pub(super) struct Listener {
    socket: TcpListener,
    clients: BTreeMap<SocketAddr, Client>,
}

struct Client {
    socket: TcpStream,
    packet: [u8; MAX_PACKET + 2],
    filled: usize,
    pending: VecDeque<u8>,
    deadline: Instant,
    peer: Option<Weak<State>>,
}

impl Client {
    fn receive(&mut self) -> io::Result<Option<&[u8]>> {
        // Never consume bytes belonging to the next packet. Keep partial headers
        // and payloads across WouldBlock, including a split length prefix.
        loop {
            let end = if self.filled < 2 {
                2
            } else {
                let n = u16::from_be_bytes([self.packet[0], self.packet[1]]) as usize;
                if n > MAX_PACKET {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if self.filled == n + 2 {
                    self.filled = 0;
                    return Ok(Some(&self.packet[2..n + 2]));
                }
                n + 2
            };
            match self.socket.read(&mut self.packet[self.filled..end]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.filled += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        while !self.pending.is_empty() {
            match self.socket.write(self.pending.as_slices().0) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.pending.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        if data.len() > MAX_PACKET || self.pending.len() + data.len() + 2 > MAX_PENDING {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.pending.extend((data.len() as u16).to_be_bytes());
        self.pending.extend(data);
        self.flush()
    }
}

impl Listener {
    // Windows can hand out consecutive TCP ports in a UDP exclusion
    // range (or vice versa). Spread loopback retries over dynamic ports
    // instead of repeatedly probing the same reserved block.
    pub(super) fn bind_media(addr: SocketAddr) -> io::Result<(UdpSocket, Option<Self>)> {
        if addr.port() == 0 {
            let mut candidate = addr;
            for _ in 0..16 {
                if let Ok(listener) = Self::bind(candidate)
                    && let Ok(udp) = UdpSocket::bind(listener.socket.local_addr()?)
                {
                    return Ok((udp, Some(listener)));
                }
                let mut bytes = [0; 2];
                if addr.ip().is_loopback() && getrandom::fill(&mut bytes).is_ok() {
                    candidate.set_port(49152 | u16::from_ne_bytes(bytes));
                }
            }
        }
        let udp = UdpSocket::bind(addr)?;
        let tcp = Self::bind(udp.local_addr()?).inspect_err(|e| {
            eprintln!("Casting TCP fallback unavailable ({e}). Using UDP only.");
        });
        Ok((udp, tcp.ok()))
    }

    fn bind(addr: SocketAddr) -> io::Result<Self> {
        let socket = TcpListener::bind(addr)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            clients: BTreeMap::new(),
        })
    }

    pub(super) fn send(&mut self, to: SocketAddr, data: &[u8]) {
        if let Some(c) = self.clients.get_mut(&to)
            && c.send(data).is_err()
        {
            self.clients.remove(&to);
        }
    }

    pub(super) fn poll(
        &mut self,
        next: &mut Instant,
        mut dispatch: impl FnMut(SocketAddr, &[u8], Option<&Weak<State>>) -> Option<Weak<State>>,
    ) -> bool {
        let mut received = false;
        let now = Instant::now();
        if let Ok((socket, source)) = self.socket.accept()
            && self.clients.len() < MAX_CONNECTIONS
            && socket.set_nonblocking(true).is_ok()
            && socket.set_nodelay(true).is_ok()
        {
            self.clients.insert(
                source,
                Client {
                    socket,
                    packet: [0; MAX_PACKET + 2],
                    filled: 0,
                    pending: VecDeque::new(),
                    peer: None,
                    deadline: now + Duration::from_secs(5),
                },
            );
        }
        self.clients.retain(|&addr, client| {
            if now >= client.deadline
                || client
                    .peer
                    .as_ref()
                    .is_some_and(|weak| weak.upgrade().is_none_or(|state| !state.valid()))
                || client.flush().is_err()
            {
                return false;
            }
            let owner = client.peer.clone();
            match client.receive() {
                Ok(Some([])) => true,
                Ok(Some(data)) => {
                    // Only the initial authenticated ICE check may bind this
                    // socket. Never route later packets to a different room.
                    if owner.is_none() && !data.starts_with(&[0, 1]) {
                        return false;
                    }
                    let Some(peer) = dispatch(addr, data, owner.as_ref()) else {
                        return false;
                    };
                    client.peer = Some(peer);
                    client.deadline = now + Duration::from_secs(30);
                    received = true;
                    true
                }
                Ok(None) => true,
                Err(_) => false,
            }
        });
        if !self.clients.is_empty() {
            *next = (*next).min(now + Duration::from_millis(2));
        }
        received
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pair() -> (Listener, TcpStream) {
        let mut relay = Listener::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let sender = TcpStream::connect(relay.socket.local_addr().unwrap()).unwrap();
        sender
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        pump_until(&mut relay, |r| r.clients.len() == 1);
        (relay, sender)
    }
    fn pump_until(listener: &mut Listener, done: impl Fn(&Listener) -> bool) {
        let limit = Instant::now() + Duration::from_secs(2);
        while !done(listener) {
            let mut next = limit;
            listener.poll(&mut next, |_, _, _| None);
            assert!(Instant::now() < limit);
            std::thread::yield_now();
        }
    }
    #[test]
    fn ephemeral_media_uses_a_shared_port_and_fixed_udp_survives_a_tcp_conflict() {
        let (udp, tcp) = Listener::bind_media("127.0.0.1:0".parse().unwrap()).unwrap();
        let tcp = tcp.unwrap();
        let addr = tcp.socket.local_addr().unwrap();
        assert_eq!(addr, udp.local_addr().unwrap());
        drop(udp);
        let (udp, fallback) = Listener::bind_media(addr).unwrap();
        assert_eq!(addr, udp.local_addr().unwrap());
        assert!(fallback.is_none());
    }

    #[test]
    fn fragmented_header_null_and_coalesced_frames_preserve_boundaries() {
        let (mut relay, mut socket) = pair();
        socket.write_all(&[0]).unwrap();
        pump_until(&mut relay, |r| {
            r.clients.values().next().unwrap().filled == 1
        });
        let addr = socket.local_addr().unwrap();
        relay.send(addr, &[1, 2, 3]);
        let mut echoed = [0; 5];
        socket.read_exact(&mut echoed).unwrap();
        assert_eq!(echoed, [0, 3, 1, 2, 3]);
        socket.write_all(&[0, 0, 3, 0, 1, 4, 0, 2, 0, 1]).unwrap();
        let c = relay.clients.get_mut(&addr).unwrap();
        c.socket.set_nonblocking(false).unwrap();
        c.socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert!(c.receive().unwrap().unwrap().is_empty());
        assert_eq!(c.receive().unwrap().unwrap(), &[0, 1, 4]);
        assert_eq!(c.receive().unwrap().unwrap(), &[0, 1]);
        c.pending.resize(MAX_PENDING, 0);
        assert!(c.send(&[1]).is_err());
    }

    #[test]
    fn oversized_unmatched_expired_and_closed_clients_are_removed() {
        for data in [&[255, 255][..], &[0, 2, 0, 1], &[0, 1, 88]] {
            let (mut relay, mut socket) = pair();
            socket.write_all(data).unwrap();
            pump_until(&mut relay, |r| r.clients.is_empty());
        }
        let (mut relay, _socket) = pair();
        relay.clients.values_mut().next().unwrap().deadline = Instant::now();
        pump_until(&mut relay, |r| r.clients.is_empty());
        let (mut relay, socket) = pair();
        drop(socket);
        pump_until(&mut relay, |r| r.clients.is_empty());
    }
}
