//! Shared STARTTLS and login for hosted guests and opt-in local desktop access.
//! The browser chooses a room and identity. It cannot choose the credential's destination.
use anyhow::{Context, ensure};
use sorotte_client_app::app_boundary::{
    persistence::load_sorotte_ini_stored_client_settings_from_path,
    state::{ClientConfig, ConnectionConfig, StoredClientSettings, TlsPolicy},
    storage::try_resolve_sorotte_client_storage_paths,
    transport::{
        DEFAULT_INITIAL_HELLO_TIMEOUT, DEFAULT_STARTTLS_RESPONSE_TIMEOUT,
        DEFAULT_TLS_HANDSHAKE_TIMEOUT, StartTlsNegotiationResult, framing::write_protocol_line,
        negotiate_start_tls_with_policy, set_server_password,
    },
};
use sorotte_protocol::{HelloPayload, ProtocolMessage, decode_message_lines, encode_message_line};
use std::net::SocketAddr;
use tokio::{net::TcpStream, time::timeout};

pub struct DesktopServer {
    pub endpoint: String,
    host: String,
    connection: ConnectionConfig,
}

pub fn check_listener(listen: SocketAddr, origin: &str) -> anyhow::Result<()> {
    ensure!(
        listen.ip().is_loopback() && origin == format!("http://{listen}"),
        "Desktop server access requires the exact local loopback address and origin"
    );
    Ok(())
}

impl DesktopServer {
    /// Hosted guests never inherit the operator's saved credentials or TLS policy.
    pub fn hosted(endpoint: String, tls_name: String) -> anyhow::Result<Self> {
        let (name, port) = endpoint
            .rsplit_once(':')
            .context("Expected a Sorotte host and port")?;
        ensure!(
            url::Host::parse(name).is_ok() && port.parse::<u16>().is_ok_and(|port| port > 0),
            "Invalid Sorotte endpoint"
        );
        ensure!(
            matches!(url::Host::parse(&tls_name), Ok(url::Host::Domain(name)) if name == tls_name),
            "Use the DNS name on the Sorotte server certificate"
        );
        Ok(Self {
            endpoint,
            host: tls_name,
            connection: ConnectionConfig {
                tls_policy: TlsPolicy::RequireTls,
                ..Default::default()
            },
        })
    }

    pub fn load() -> anyhow::Result<Self> {
        let paths = try_resolve_sorotte_client_storage_paths(None, None)?
            .context("Could not locate the desktop Sorotte settings")?;
        let settings = load_sorotte_ini_stored_client_settings_from_path(&paths.config_path)?
            .context("Save a server in Sorotte desktop before enabling desktop server access")?;
        Self::from_settings(settings)
    }

    fn from_settings(settings: StoredClientSettings) -> anyhow::Result<Self> {
        // Never fall back to the first public server or import the desktop user's
        // room, controller password, media folders, or Plex identity.
        let mut connection = ClientConfig::try_from_stored(&StoredClientSettings {
            host: settings.host,
            port: settings.port,
            server_password: settings.server_password,
            tls_policy: settings.tls_policy,
            ..Default::default()
        })
        .map_err(|_| anyhow::anyhow!("Invalid desktop Sorotte server settings"))?
        .connection;
        let host = connection
            .host
            .take()
            .context("Save a server in Sorotte desktop first")?;
        ensure!(
            host.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_:[]".contains(&c)),
            "Invalid Sorotte server name"
        );
        if connection.server_password.is_some() {
            // A web login must never send the saved token over plaintext,
            // even if the desktop user has opted into a less strict policy.
            connection.tls_policy = TlsPolicy::RequireTls;
        }
        Ok(Self {
            endpoint: format!("{host}:{}", connection.port.get()),
            host,
            connection,
        })
    }

    pub fn matches(&self, query: &str) -> bool {
        // Pin reconnects to the endpoint shown on the join screen.
        let mut fields = url::form_urlencoded::parse(query.as_bytes());
        matches!(fields.next(), Some((key, value)) if key == "desktop" && value == self.endpoint)
            && fields.next().is_none()
    }

    pub async fn authenticate(
        &self,
        stream: TcpStream,
        mut hello: HelloPayload,
    ) -> Result<StartTlsNegotiationResult, &'static str> {
        let mut transport = negotiate_start_tls_with_policy(
            stream,
            &self.host,
            self.connection.tls_policy,
            DEFAULT_STARTTLS_RESPONSE_TIMEOUT,
            DEFAULT_TLS_HANDSHAKE_TIMEOUT,
        )
        .await
        .map_err(|_| "Could not establish TLS with the Sorotte server. Check its certificate and TLS settings.")?;
        set_server_password(&mut hello, self.connection.server_password.as_ref());
        let login = encode_message_line(&ProtocolMessage::hello(hello))
            .map_err(|_| "Could not prepare the Sorotte login.")?;
        if !super::client_line(&login) {
            return Err("The Sorotte login is too long.");
        }
        timeout(
            DEFAULT_INITIAL_HELLO_TIMEOUT,
            write_protocol_line(&mut transport.stream, &login),
        )
        .await
        .map_err(|_| "The Sorotte login timed out.")?
        .map_err(|_| "Could not send the Sorotte login.")?;
        Ok(transport)
    }
}

pub fn browser_hello(line: &str) -> Option<HelloPayload> {
    if !super::client_line(line) {
        return None;
    }
    let mut messages = decode_message_lines(line).ok()?;
    let ProtocolMessage::Hello(message) = messages.pop()? else {
        return None;
    };
    // Only the gateway may supply a server password. The browser may
    // return its own server-issued readiness token on a replacement socket.
    if !messages.is_empty()
        || message.hello.extra.iter().any(|(key, value)| {
            key != sorotte_protocol::SOROTTE_READINESS_RECONNECT_TOKEN
                || !value.as_str().is_some_and(|token| !token.is_empty())
        })
    {
        return None;
    }
    Some(message.hello)
}

/// Some servers send playlist state before Hello. Allow those lines through
/// in order, but never reflect a login token or raw authentication failure.
pub fn login_response(line: &str) -> Result<bool, &'static str> {
    let mut accepted = false;
    let messages =
        decode_message_lines(line).map_err(|_| "Invalid response from the Sorotte server.")?;
    for message in messages {
        match message {
            ProtocolMessage::Hello(message) => {
                if message.hello.extra.contains_key("password") {
                    return Err("The server returned an unexpected login response.");
                }
                accepted = true;
            }
            ProtocolMessage::Error(error)
                if matches!(
                    error.error.message.as_str(),
                    "Password required" | "Wrong password supplied"
                ) =>
            {
                return Err("The server requires a valid password. Contact the Sorotte host.");
            }
            ProtocolMessage::Error(_) => {
                return Err("The server declined the login. Check the display name and room.");
            }
            _ => {}
        }
    }
    Ok(accepted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sorotte_client_app::app_boundary::persistence::parse_sorotte_ini_stored_client_settings;
    use tokio::{
        io::{AsyncBufReadExt, BufReader},
        net::TcpListener,
    };

    const HELLO: &str = r#"{"Hello":{"username":"Web","room":{"name":"Existing"},"version":"1.7.5","features":{"sharedPlaylists":true}}}"#;

    #[test]
    fn only_the_pinned_desktop_endpoint_is_selectable() {
        for invalid in [
            "media.example:65536",
            "media.example:",
            "[::1]:oops",
            "[::1]9000",
        ] {
            let saved = parse_sorotte_ini_stored_client_settings(&format!(
                "[server_data]\nhost={invalid}\n"
            ));
            assert!(DesktopServer::from_settings(saved).is_err(), "{invalid}");
        }
        let settings = parse_sorotte_ini_stored_client_settings(
            "[server_data]\nhost=media.example:8999\npassword=test\ntlsPolicy=PreferTls\n[client_settings]\nname=Private\nroom=Private\n",
        );
        let server = DesktopServer::from_settings(settings).unwrap();
        assert_eq!(server.endpoint, "media.example:8999");
        assert!(server.matches("desktop=media.example%3A8999"));
        assert!(!server.matches("desktop=other.example:8999"));
        assert!(!server.matches("desktop=media.example:8999&host=other"));
        assert!(!server.matches("desktop=media.example:8999&desktop=media.example:8999"));
        assert!(server.connection.room.is_none());
        assert!(server.connection.username.is_none());
        assert!(server.connection.server_password.is_some());
        assert_eq!(server.connection.tls_policy, TlsPolicy::RequireTls);
        assert!(
            DesktopServer::from_settings(StoredClientSettings {
                public_servers: Some(vec![("Other".into(), "other.example:8999".into())]),
                server_password: Some("private".into()),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn desktop_mode_cannot_be_exposed_on_a_remote_origin_or_listener() {
        let local = "127.0.0.1:8090".parse().unwrap();
        assert!(check_listener(local, "http://127.0.0.1:8090").is_ok());
        assert!(check_listener(local, "http://127.0.0.1:8091").is_err());
        assert!(check_listener(local, "https://web.example").is_err());
        assert!(check_listener("0.0.0.0:8090".parse().unwrap(), "http://0.0.0.0:8090").is_err());
    }

    #[test]
    fn login_is_a_single_browser_identity_and_never_echoes_authentication() {
        let hello = browser_hello(HELLO).unwrap();
        assert_eq!(hello.username, "Web");
        assert_eq!(hello.room.name, "Existing");
        assert_eq!(hello.features.unwrap()["sharedPlaylists"], true);
        assert!(browser_hello(r#"{"List":null}"#).is_none());
        assert!(browser_hello(&format!("{HELLO}\r\n")).is_none());
        assert!(browser_hello(&HELLO.replacen('{', r#"{"List":null,"#, 1)).is_none());
        let with_password = HELLO.replace(
            r#""username":"Web""#,
            r#""username":"Web","password":"token""#,
        );
        let reconnect = with_password.replace(
            "password",
            sorotte_protocol::SOROTTE_READINESS_RECONNECT_TOKEN,
        );
        assert!(browser_hello(&reconnect).is_some());
        assert!(browser_hello(&reconnect.replace(r#""token""#, "true")).is_none());
        assert!(browser_hello(&with_password).is_none());
        assert!(login_response(&with_password).is_err());
        assert!(
            !login_response(r#"{"Error":{"message":"token"}}"#)
                .unwrap_err()
                .contains("token")
        );
        assert!(
            !login_response(r#"{"Set":{"playlistChange":{"files":["episode.mkv"]}}}"#).unwrap()
        );
        assert!(login_response(HELLO).unwrap());
    }

    #[test]
    fn hosted_guests_require_tls_without_saved_credentials() {
        let server = DesktopServer::hosted("backend:8999".into(), "rooms.example".into()).unwrap();
        assert_eq!(server.host, "rooms.example");
        assert_eq!(server.connection.tls_policy, TlsPolicy::RequireTls);
        assert!(server.connection.server_password.is_none());
        assert!(server.connection.controlled_room_password.is_none());
    }

    #[tokio::test]
    async fn saved_password_prevents_even_an_explicit_plaintext_downgrade() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let desktop = DesktopServer::from_settings(StoredClientSettings {
            host: Some(listener.local_addr().unwrap().to_string()),
            server_password: Some("private".into()),
            tls_policy: Some("Plaintext".into()),
            ..Default::default()
        })
        .unwrap();
        let refusing_server = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            reader.read_line(&mut request).await.unwrap();
            assert_eq!(
                request.trim(),
                encode_message_line(&ProtocolMessage::start_tls("send")).unwrap()
            );
            write_protocol_line(reader.get_mut(), r#"{"TLS":{"startTLS":"false"}}"#)
                .await
                .unwrap();
            request.clear();
            assert_eq!(reader.read_line(&mut request).await.unwrap(), 0);
        };
        let stream = TcpStream::connect(&desktop.endpoint).await.unwrap();
        let (result, ()) = tokio::join!(
            desktop.authenticate(stream, browser_hello(HELLO).unwrap()),
            refusing_server
        );
        assert!(matches!(result, Err(error) if error.contains("TLS")));
    }
}
