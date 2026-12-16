//! Native client connection setup. The GUI uses synchronous sockets with the
//! same trust roots, host normalization and server authentication as Tokio.
pub mod framing;

use crate::runtime_config::TlsPolicy;
use anyhow::anyhow;
use framing::{InboundProtocolLineReader, write_protocol_line};
use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use sorotte_protocol::{HelloPayload, ProtocolMessage, decode_message_lines, encode_message_line};
use sorotte_secret::SecretValue;
use std::{
    collections::VecDeque,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, BufReader},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;

pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
pub const DEFAULT_STARTTLS_RESPONSE_TIMEOUT: Duration = Duration::from_secs(8);
pub const DEFAULT_TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);
pub const DEFAULT_INITIAL_HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// Only the native client supplies the server credential. A forwarded Hello
/// must never override the configured credential, even on a passwordless server.
pub fn set_server_password(hello: &mut HelloPayload, password: Option<&SecretValue>) {
    hello.extra.remove("password");
    if let Some(password) = password.filter(|value| !value.is_empty()) {
        hello.extra.insert(
            "password".to_owned(),
            sorotte_client_core::syncplay_server_password_token(password.expose_secret()).into(),
        );
    }
}

pub async fn connect_tcp(endpoint: &str, timeout: Duration) -> anyhow::Result<TcpStream> {
    Ok(tokio::time::timeout(timeout, TcpStream::connect(endpoint))
        .await
        .map_err(|_| {
            anyhow!(
                "TCP connection to {endpoint} timed out after {:.1} seconds",
                timeout.as_secs_f64()
            )
        })??)
}

pub fn normalized_tls_server_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

pub fn default_tls_client_config() -> Arc<ClientConfig> {
    static TLS_CLIENT_CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    TLS_CLIENT_CONFIG
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            Arc::new(
                ClientConfig::builder_with_provider(
                    rustls::crypto::aws_lc_rs::default_provider().into(),
                )
                .with_safe_default_protocol_versions()
                .expect("AWS-LC supports the default TLS protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth(),
            )
        })
        .clone()
}

pub trait ConnectedSessionAsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T> ConnectedSessionAsyncStream for T where T: AsyncRead + AsyncWrite + Unpin + Send {}

pub enum StartTlsResponse {
    Upgrade,
    Plaintext {
        warning: &'static str,
        prefetched: VecDeque<String>,
    },
}

/// Only a standalone TLS acceptance can switch the stream to encrypted mode.
/// When policy allows fallback, replay application messages in their original order.
pub fn start_tls_response(line: &str, policy: TlsPolicy) -> anyhow::Result<StartTlsResponse> {
    let messages = decode_message_lines(line).unwrap_or_default();
    let required = policy == TlsPolicy::RequireTls;
    let warning = match messages.as_slice() {
        [ProtocolMessage::Tls(message)] if message.tls.start_tls == "true" => {
            return Ok(StartTlsResponse::Upgrade);
        }
        [ProtocolMessage::Tls(_)] => {
            if required {
                return Err(anyhow!("server refused required TLS negotiation"));
            }
            "The server declined STARTTLS."
        }
        [] => {
            if required {
                return Err(anyhow!(
                    "server returned a malformed response instead of accepting required TLS"
                ));
            }
            "The server returned a malformed STARTTLS response."
        }
        [message] => {
            if required {
                return Err(anyhow!(
                    "server returned unexpected {} message instead of accepting required TLS",
                    message.kind()
                ));
            }
            "The server returned an unexpected message instead of a STARTTLS response."
        }
        _ => {
            if required {
                return Err(anyhow!(
                    "server bundled additional protocol messages with its STARTTLS response instead of providing a standalone required TLS acceptance"
                ));
            }
            "The server bundled additional messages with its STARTTLS response."
        }
    };
    let mut prefetched = VecDeque::new();
    for message in messages {
        if !matches!(message, ProtocolMessage::Tls(_)) {
            prefetched.push_back(encode_message_line(&message)?);
        }
    }
    Ok(StartTlsResponse::Plaintext {
        warning,
        prefetched,
    })
}

pub async fn negotiate_start_tls_with_policy(
    mut stream: TcpStream,
    host: &str,
    policy: TlsPolicy,
    response_timeout: Duration,
    handshake_timeout: Duration,
) -> anyhow::Result<StartTlsNegotiationResult> {
    if policy == TlsPolicy::Plaintext {
        return Ok(StartTlsNegotiationResult {
            stream: Box::new(stream),
            prefetched_plaintext_lines: VecDeque::new(),
        });
    }
    let tls_response_line = tokio::time::timeout(response_timeout, async {
        let tls_request_line = encode_message_line(&ProtocolMessage::start_tls("send"))?;
        write_protocol_line(&mut stream, &tls_request_line).await?;
        let mut reader = BufReader::new(stream);
        // This reader is terminal to the STARTTLS response attempt: timeout
        // cancellation drops the connection, while successful fallback keeps
        // the BufReader and its prefetched bytes as the transport.
        let mut line_reader = InboundProtocolLineReader::default();
        let response = line_reader.read_line(&mut reader).await?;
        // Keep the reader as the transport. PreferTls fallback must preserve
        // any later plaintext protocol bytes that arrived in the same socket
        // read as the STARTTLS response.
        Ok::<_, anyhow::Error>((reader, response))
    })
    .await
    .map_err(|_| {
        anyhow!(
            "server STARTTLS response timed out after {:.1} seconds",
            response_timeout.as_secs_f64()
        )
    })??;
    let (stream, tls_response_line) = tls_response_line;
    let Some(tls_response_line) = tls_response_line else {
        return Err(anyhow!(
            "server closed connection before TLS negotiation completed"
        ));
    };

    if let StartTlsResponse::Plaintext {
        warning,
        prefetched,
    } = start_tls_response(tls_response_line.trim(), policy)?
    {
        eprintln!("warning: {warning} Continuing over plaintext because TLS policy is PreferTls.");
        return Ok(StartTlsNegotiationResult {
            stream: Box::new(stream),
            prefetched_plaintext_lines: prefetched,
        });
    }

    let server_name = ServerName::try_from(normalized_tls_server_host(host).trim().to_owned())
        .map_err(|error| {
            anyhow!("client TLS negotiation failed because the server name is invalid: {error}")
        })?;
    let tls_stream = tokio::time::timeout(
        handshake_timeout,
        TlsConnector::from(default_tls_client_config()).connect(server_name, stream),
    )
    .await
    .map_err(|_| {
        anyhow!(
            "client TLS handshake timed out after {:.1} seconds",
            handshake_timeout.as_secs_f64()
        )
    })??;
    Ok(StartTlsNegotiationResult {
        stream: Box::new(tls_stream),
        prefetched_plaintext_lines: VecDeque::new(),
    })
}

pub struct StartTlsNegotiationResult {
    pub stream: Box<dyn ConnectedSessionAsyncStream>,
    pub prefetched_plaintext_lines: VecDeque<String>,
}

pub async fn read_inbound_or_prefetched_protocol_line<R>(
    reader: &mut R,
    prefetched_lines: &mut VecDeque<String>,
    line_reader: &mut InboundProtocolLineReader,
) -> anyhow::Result<Option<String>>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    if let Some(line) = prefetched_lines.pop_front() {
        return Ok(Some(line));
    }
    line_reader.read_line(reader).await
}
