//! Bounded, cancellation-safe line framing shared by the asynchronous clients.
use sorotte_protocol::SOROTTE_MAX_PROTOCOL_LINE_BYTES;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_INBOUND_PROTOCOL_LINE_BYTES: usize = SOROTTE_MAX_PROTOCOL_LINE_BYTES;

#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboundProtocolReadObservation {
    ConsumedPartial(usize),
    CancelledPartial(usize),
}

#[cfg(feature = "test-support")]
tokio::task_local! {
    static INBOUND_PROTOCOL_READ_OBSERVER:
        tokio::sync::mpsc::UnboundedSender<InboundProtocolReadObservation>;
}

#[cfg(feature = "test-support")]
pub async fn observe_inbound_protocol_reads<F>(
    observer: tokio::sync::mpsc::UnboundedSender<InboundProtocolReadObservation>,
    future: F,
) -> F::Output
where
    F: std::future::Future,
{
    INBOUND_PROTOCOL_READ_OBSERVER.scope(observer, future).await
}

#[cfg(feature = "test-support")]
struct InboundProtocolReadGuard {
    partial_bytes: usize,
    completed: bool,
}

#[cfg(feature = "test-support")]
impl InboundProtocolReadGuard {
    fn new(partial_bytes: usize) -> Self {
        Self {
            partial_bytes,
            completed: false,
        }
    }

    fn consumed_partial(&mut self, bytes: usize) {
        self.partial_bytes = bytes;
        let _ = INBOUND_PROTOCOL_READ_OBSERVER.try_with(|observer| {
            observer.send(InboundProtocolReadObservation::ConsumedPartial(bytes))
        });
    }

    fn complete(&mut self) {
        self.completed = true;
    }
}

#[cfg(feature = "test-support")]
impl Drop for InboundProtocolReadGuard {
    fn drop(&mut self) {
        if self.partial_bytes == 0 || self.completed {
            return;
        }
        let _ = INBOUND_PROTOCOL_READ_OBSERVER.try_with(|observer| {
            observer.send(InboundProtocolReadObservation::CancelledPartial(
                self.partial_bytes,
            ))
        });
    }
}

#[derive(Debug, Default)]
pub struct InboundProtocolLineReader {
    partial_line: Vec<u8>,
}

impl InboundProtocolLineReader {
    pub async fn read_line<R>(&mut self, reader: &mut R) -> anyhow::Result<Option<String>>
    where
        R: AsyncBufRead + Unpin,
    {
        #[cfg(feature = "test-support")]
        let mut read_guard = InboundProtocolReadGuard::new(self.partial_line.len());
        loop {
            let available = match reader.fill_buf().await {
                Ok(available) => available,
                Err(error) => {
                    self.partial_line.clear();
                    #[cfg(feature = "test-support")]
                    read_guard.complete();
                    return Err(error.into());
                }
            };
            if available.is_empty() {
                if self.partial_line.is_empty() {
                    #[cfg(feature = "test-support")]
                    read_guard.complete();
                    return Ok(None);
                }
                break;
            }

            if let Some(newline_index) = available.iter().position(|byte| *byte == b'\n') {
                let raw_line_len = self.partial_line.len() + newline_index;
                let line_len = if newline_index == 0 {
                    raw_line_len
                        .saturating_sub(usize::from(self.partial_line.last() == Some(&b'\r')))
                } else {
                    raw_line_len.saturating_sub(usize::from(available[newline_index - 1] == b'\r'))
                };
                if line_len > MAX_INBOUND_PROTOCOL_LINE_BYTES {
                    self.partial_line.clear();
                    #[cfg(feature = "test-support")]
                    read_guard.complete();
                    return Err(anyhow::anyhow!(
                        "Inbound protocol line too long: exceeded {} bytes",
                        MAX_INBOUND_PROTOCOL_LINE_BYTES
                    ));
                }

                let take = newline_index + 1;
                self.partial_line.extend_from_slice(&available[..take]);
                reader.consume(take);
                break;
            }

            let buffered_len = self.partial_line.len() + available.len();
            let ends_with_framing_cr = available
                .last()
                .or_else(|| self.partial_line.last())
                .is_some_and(|byte| *byte == b'\r');
            let payload_len = buffered_len.saturating_sub(usize::from(ends_with_framing_cr));
            if payload_len > MAX_INBOUND_PROTOCOL_LINE_BYTES {
                self.partial_line.clear();
                #[cfg(feature = "test-support")]
                read_guard.complete();
                return Err(anyhow::anyhow!(
                    "Inbound protocol line too long: exceeded {} bytes",
                    MAX_INBOUND_PROTOCOL_LINE_BYTES
                ));
            }

            let take = available.len();
            self.partial_line.extend_from_slice(available);
            reader.consume(take);
            #[cfg(feature = "test-support")]
            read_guard.consumed_partial(self.partial_line.len());
        }

        let mut line = std::mem::take(&mut self.partial_line);
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        #[cfg(feature = "test-support")]
        read_guard.complete();
        Ok(Some(String::from_utf8(line)?))
    }
}

pub async fn write_protocol_line<W>(writer: &mut W, line: &str) -> anyhow::Result<()>
where
    W: AsyncWrite + Unpin,
{
    writer.write_all(line.as_bytes()).await?;
    writer.write_all(b"\r\n").await?;
    writer.flush().await?;
    Ok(())
}
