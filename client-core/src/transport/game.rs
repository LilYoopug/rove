//! One API over both post-handshake transport bindings.
//!
//! A live game session speaks the same channel protocol whether it rides the
//! HTTP/3 WebTransport session (the default/fallback) or the raw rbx-rtcio
//! `quic_mux` transport (the real 0.751 client's default). [`GameConnection`]
//! and its reliable sender/receiver dispatch to whichever binding was
//! established, so `live_session` is written once against this API.
//!
//! With the `rbx-rtcio` feature off, only the `Wt` arm exists and the behavior
//! is byte-for-byte the previous WebTransport-only path.

use super::delivery::{self, DatagramDelivery};
use super::session::{self, ReliableReceiver, ReliableSender, UnreliablePacket};
use super::TransportError;
use crate::channels::CONTROL_CHANNEL;
use std::time::Duration;

#[cfg(feature = "rbx-rtcio")]
use rbx_transport::{quic_mux::ReliableChannelReader, QuicMultiplexedConnection};

/// The app whose messages capability bit 22 compresses (the game's
/// ConnectionInternal traffic; app 0 control and app 6 time sync are not).
pub const COMPRESSED_APPLICATION: u8 = 4;

/// What goes on the wire for one outgoing message of `application`: with
/// connection compression on, an app-4 message the real client would compress
/// goes out as `A9 | LEB128(len) | LZ4 block`; everything else is unchanged.
/// Datagram senders (which only know a wire id) call this with the app their
/// wire was announced for.
pub fn outgoing_message(application: u8, payload: &[u8], compression: bool) -> std::borrow::Cow<'_, [u8]> {
    #[cfg(feature = "rbx-rtcio")]
    if compression && application == COMPRESSED_APPLICATION {
        return rbx_transport::compression::outgoing(payload, true);
    }
    let _ = (application, compression);
    std::borrow::Cow::Borrowed(payload)
}

/// Process-wide (decompressed received, compressed sent) message counts.
pub fn compression_counts() -> (u64, u64) {
    #[cfg(feature = "rbx-rtcio")]
    {
        rbx_transport::compression::counts()
    }
    #[cfg(not(feature = "rbx-rtcio"))]
    {
        (0, 0)
    }
}

/// The message to route for one received message of `application`: a
/// compressed app-4 message is decompressed when connection compression is
/// on (bounded by `max_len`), everything else passes through unchanged.
pub fn incoming_message(
    application: u8,
    payload: Vec<u8>,
    compression: bool,
    max_len: usize,
) -> Result<Vec<u8>, TransportError> {
    #[cfg(feature = "rbx-rtcio")]
    if compression && application == COMPRESSED_APPLICATION {
        return rbx_transport::compression::incoming(payload, true, max_len)
            .map_err(|_| TransportError::Decompression);
    }
    let _ = (application, compression, max_len);
    Ok(payload)
}

/// Negotiated capability masks, unified across both bindings' own types so
/// `live_session` reads them one way (mirrors each binding's accessor set).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NegotiatedCapabilities {
    client_offered: u64,
    server_advertised: u64,
    negotiated: u64,
}

impl NegotiatedCapabilities {
    fn new(client_offered: u64, server_advertised: u64, negotiated: u64) -> Self {
        Self { client_offered, server_advertised, negotiated }
    }
    pub const fn client_offered(self) -> u64 {
        self.client_offered
    }
    pub const fn server_advertised(self) -> u64 {
        self.server_advertised
    }
    pub const fn negotiated(self) -> u64 {
        self.negotiated
    }
}

/// An established game connection on either transport binding.
#[derive(Clone)]
pub enum GameConnection {
    /// HTTP/3 WebTransport session (ALPN `h3`).
    Wt(wtransport::Connection),
    /// Raw rbx-rtcio `quic_mux` transport (ALPN `rbx-rtcio`).
    #[cfg(feature = "rbx-rtcio")]
    Raw(QuicMultiplexedConnection),
}

impl GameConnection {
    /// The underlying QUIC connection (for stats / close-reason inspection).
    pub fn quic_connection(&self) -> &quinn::Connection {
        match self {
            Self::Wt(c) => c.quic_connection(),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c.quic_connection(),
        }
    }

    pub fn rtt(&self) -> Duration {
        match self {
            Self::Wt(c) => c.rtt(),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c.rtt(),
        }
    }

    /// Close the connection with an application error code. The two bindings use
    /// distinct `VarInt` types, so take a plain `u32` (all call sites use small
    /// codes) and build each binding's own.
    pub fn close(&self, code: u32, reason: &[u8]) {
        match self {
            Self::Wt(c) => c.close(wtransport::VarInt::from_u32(code), reason),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c.close(quinn::VarInt::from_u32(code), reason),
        }
    }

    /// Await the connection close and return bounded, non-secret close metadata
    /// (`kind`, optional numeric application code) for the session report.
    pub async fn closed(&self) -> (&'static str, Option<u64>) {
        match self {
            Self::Wt(c) => super::close_metadata(&c.closed().await),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => super::quinn_close_metadata(&c.closed().await),
        }
    }

    /// The negotiated capabilities (client offer, server advertisement, and
    /// their intersection), or `None` if the peer advertised none.
    pub fn capability_negotiation(&self) -> Option<NegotiatedCapabilities> {
        match self {
            Self::Wt(c) => c.capability_negotiation().map(|n| {
                NegotiatedCapabilities::new(n.client_offered(), n.server_advertised(), n.negotiated())
            }),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c.capability_negotiation().map(|n| {
                NegotiatedCapabilities::new(n.client_offered(), n.server_advertised(), n.negotiated())
            }),
        }
    }

    /// Whether this connection compresses app-4 messages: capability bit 22 is
    /// in both Rove's ff00 offer and the server's mask (rbx-rtcio TLS only).
    /// Reliable senders and receivers apply it themselves; datagram callers
    /// pass it to [`outgoing_message`] / [`incoming_message`].
    pub fn compression(&self) -> bool {
        #[cfg(feature = "rbx-rtcio")]
        {
            rbx_transport::tls::connection_capabilities(self.quic_connection())
                .is_some_and(|caps| caps.compression())
        }
        #[cfg(not(feature = "rbx-rtcio"))]
        {
            false
        }
    }

    /// Send one bounded, unfragmented application datagram.
    pub fn send_unreliable(
        &self,
        wire_id: u32,
        sequence: u64,
        payload: &[u8],
    ) -> Result<(), TransportError> {
        match self {
            Self::Wt(c) => session::send_unreliable(c, wire_id, sequence, payload),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => c
                .send_unreliable(wire_id, sequence, payload)
                .map_err(|_| TransportError::DatagramFailure),
        }
    }

    /// Receive and parse the next application datagram.
    pub async fn receive_unreliable(&self) -> Result<UnreliablePacket, TransportError> {
        match self {
            Self::Wt(c) => session::receive_unreliable(c).await,
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => {
                let p = c
                    .receive_unreliable()
                    .await
                    .map_err(|_| TransportError::DatagramFailure)?;
                Ok(UnreliablePacket {
                    wire_id: p.wire_id,
                    sequence: p.sequence,
                    total: p.total,
                    offset: p.offset,
                    complete: p.complete,
                    payload: p.payload,
                })
            }
        }
    }

    /// Bounded, non-secret close metadata already observed on the QUIC
    /// connection (before requesting a local shutdown), or `None` if still open.
    pub fn current_close_metadata(&self) -> Option<(&'static str, Option<u64>)> {
        super::quinn_current_close_metadata(self.quic_connection())
    }

    /// Send a delivery-tracked datagram (for physics step reconciliation). On
    /// the WebTransport binding this uses the H3 datagram framing the server
    /// acks against. The raw `quic_mux` binding has no H3 layer, so it falls
    /// back to a plain untracked datagram (ack-based reconciliation is a
    /// WebTransport-only optimization; replication itself does not depend on it).
    pub fn send_tracked(
        &self,
        delivery: &DatagramDelivery,
        wire: u32,
        sequence: u64,
        payload: &[u8],
        step: u32,
    ) -> Result<(), &'static str> {
        match self {
            Self::Wt(c) => delivery::send_tracked(c, delivery, wire, sequence, payload, step),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => {
                // Raw QUIC datagram: the on-wire bytes are the Roblox packet
                // itself, so register that exact packet (the outgoing observer's
                // `sent` callback sees the same bytes) and send it on the quinn
                // connection. Mirrors the WebTransport arm, which must additionally
                // H3-wrap the on-wire form.
                let packet = crate::channels::encode_datagram(wire, sequence, payload)
                    .map_err(|_| "delivery-framing-invalid")?;
                delivery.register(packet.clone(), step)?;
                c.quic_connection()
                    .send_datagram(bytes::Bytes::from(packet))
                    .map_err(|_| "delivery-submission-failed")
            }
        }
    }

    /// A sender for this connection's outgoing reliable channels.
    pub fn reliable_sender(&self) -> GameReliableSender {
        let binding = match self {
            Self::Wt(c) => SenderBinding::Wt(ReliableSender::new(c)),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => SenderBinding::Raw(c.clone()),
        };
        GameReliableSender { binding, compression: self.compression() }
    }

    /// Accept the next peer-initiated reliable channel.
    pub async fn accept_reliable(&self) -> Result<GameReliableReceiver, TransportError> {
        let binding = match self {
            Self::Wt(c) => ReceiverBinding::Wt(ReliableReceiver::accept(c).await?),
            #[cfg(feature = "rbx-rtcio")]
            Self::Raw(c) => ReceiverBinding::Raw(
                c.accept_reliable()
                    .await
                    .map_err(|_| TransportError::StreamFailure)?,
            ),
        };
        Ok(GameReliableReceiver { binding, compression: self.compression() })
    }
}

/// Outgoing reliable channels, over whichever binding is live. App-4 messages
/// go through the connection's compression (capability bit 22) on the way out.
pub struct GameReliableSender {
    binding: SenderBinding,
    compression: bool,
}

enum SenderBinding {
    Wt(ReliableSender),
    #[cfg(feature = "rbx-rtcio")]
    Raw(QuicMultiplexedConnection),
}

impl GameReliableSender {
    /// Whether app-4 messages are compressed on this connection.
    pub fn compression(&self) -> bool {
        self.compression
    }

    /// Announce a channel without sending an application message.
    pub async fn open(&self, application: u8, channel: u32) -> Result<(), TransportError> {
        match &self.binding {
            SenderBinding::Wt(s) => s.open(application, channel).await,
            #[cfg(feature = "rbx-rtcio")]
            SenderBinding::Raw(c) => c
                .open_reliable(application, channel)
                .await
                .map_err(|_| TransportError::StreamFailure),
        }
    }

    /// Send one length-framed message, opening the channel on first use.
    pub async fn send(
        &self,
        application: u8,
        channel: u32,
        payload: &[u8],
    ) -> Result<(), TransportError> {
        let payload = outgoing_message(application, payload, self.compression && channel != CONTROL_CHANNEL);
        match &self.binding {
            SenderBinding::Wt(s) => s.send(application, channel, &payload).await,
            #[cfg(feature = "rbx-rtcio")]
            SenderBinding::Raw(c) => c
                .send_reliable(application, channel, &payload)
                .await
                .map_err(|_| TransportError::StreamFailure),
        }
    }

    /// Construct a time-sensitive message after the stream-open/writer waits.
    /// `None` suppresses the write; `Ok(true)` means it was written.
    pub async fn send_generated<P: AsRef<[u8]>>(
        &self,
        application: u8,
        channel: u32,
        make_payload: impl FnOnce() -> Option<P>,
    ) -> Result<bool, TransportError> {
        let compression = self.compression && channel != CONTROL_CHANNEL;
        match &self.binding {
            SenderBinding::Wt(s) => {
                s.send_generated(application, channel, || {
                    make_payload().map(|payload| {
                        outgoing_message(application, payload.as_ref(), compression).into_owned()
                    })
                })
                .await
            }
            #[cfg(feature = "rbx-rtcio")]
            SenderBinding::Raw(c) => match make_payload() {
                Some(payload) => {
                    let payload = outgoing_message(application, payload.as_ref(), compression);
                    c.send_reliable(application, channel, &payload)
                        .await
                        .map_err(|_| TransportError::StreamFailure)?;
                    Ok(true)
                }
                None => Ok(false),
            },
        }
    }

    /// Finish a channel stream after its final message.
    pub async fn finish(&self, application: u8, channel: u32) -> Result<(), TransportError> {
        match &self.binding {
            SenderBinding::Wt(s) => s.finish(application, channel).await,
            #[cfg(feature = "rbx-rtcio")]
            SenderBinding::Raw(c) => c
                .finish_reliable(application, channel)
                .await
                .map_err(|_| TransportError::StreamFailure),
        }
    }
}

/// An accepted incoming reliable channel, over whichever binding is live.
/// Compressed app-4 messages come out decompressed (capability bit 22).
pub struct GameReliableReceiver {
    binding: ReceiverBinding,
    compression: bool,
}

enum ReceiverBinding {
    Wt(ReliableReceiver),
    #[cfg(feature = "rbx-rtcio")]
    Raw(ReliableChannelReader),
}

impl GameReliableReceiver {
    pub fn application(&self) -> u8 {
        match &self.binding {
            ReceiverBinding::Wt(r) => r.application(),
            #[cfg(feature = "rbx-rtcio")]
            ReceiverBinding::Raw(r) => r.application(),
        }
    }

    pub fn channel(&self) -> u32 {
        match &self.binding {
            ReceiverBinding::Wt(r) => r.channel(),
            #[cfg(feature = "rbx-rtcio")]
            ReceiverBinding::Raw(r) => r.channel(),
        }
    }

    /// The next complete message (decompressed if it arrived compressed).
    /// `None` means the channel ended cleanly.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        let message = match &mut self.binding {
            ReceiverBinding::Wt(r) => r.next().await?,
            #[cfg(feature = "rbx-rtcio")]
            ReceiverBinding::Raw(r) => r.next().await.map_err(raw_read_error)?.map(|m| m.payload),
        };
        // Channel-control frames (opens, closes) are the transport's own,
        // not app messages; they are never compressed.
        let application = self.application();
        let compression = self.compression && self.channel() != CONTROL_CHANNEL;
        message
            .map(|payload| incoming_message(application, payload, compression, crate::channels::MAX_FRAME))
            .transpose()
    }
}

/// The raw binding's read failure in the same terms the WebTransport binding
/// reports: the peer's reset code, the connection ending, or a framing error.
#[cfg(feature = "rbx-rtcio")]
fn raw_read_error(error: rbx_transport::quic_mux::MultiplexError) -> TransportError {
    use rbx_transport::quic_mux::MultiplexError;
    match error {
        MultiplexError::StreamReset(code) => TransportError::StreamReset { code },
        MultiplexError::Connection(_) => TransportError::StreamNotConnected,
        MultiplexError::Channel(error) => TransportError::Routing(crate::channels::ChannelError(error.0)),
        _ => TransportError::StreamFailure,
    }
}

#[cfg(all(test, feature = "rbx-rtcio"))]
mod raw_read_error_tests {
    use super::*;
    use rbx_transport::quic_mux::MultiplexError;

    #[test]
    fn raw_reads_report_the_peer_reset_code_like_webtransport() {
        // What the receive failure shows when a server resets a channel
        // (Jailbreak, an unreadable owned-part record: (256 << 32) | 260).
        let code = (256u64 << 32) | 260;
        assert_eq!(raw_read_error(MultiplexError::StreamReset(code)), TransportError::StreamReset { code });
        assert_eq!(raw_read_error(MultiplexError::Connection("connection lost")), TransportError::StreamNotConnected);
        assert_eq!(
            raw_read_error(MultiplexError::Channel(rbx_transport::channels::ChannelError("frame too large"))),
            TransportError::Routing(crate::channels::ChannelError("frame too large"))
        );
        assert_eq!(raw_read_error(MultiplexError::Stream("reliable stream read failed")), TransportError::StreamFailure);
    }
}

#[cfg(all(test, feature = "rbx-rtcio"))]
mod compression_tests {
    use super::*;

    #[test]
    fn only_app4_messages_are_compressed_and_only_when_negotiated() {
        let mut message = vec![0xd0];
        message.extend(std::iter::repeat_n(5u8, 400));
        let wire = outgoing_message(4, &message, true).into_owned();
        assert_eq!(wire[0], 0xA9);
        assert!(wire.len() < message.len());
        assert_eq!(&*outgoing_message(4, &message, false), &message[..]);
        assert_eq!(&*outgoing_message(6, &message, true), &message[..]);
        assert_eq!(&*outgoing_message(0, &message, true), &message[..]);

        assert_eq!(incoming_message(4, wire.clone(), true, crate::channels::MAX_FRAME).unwrap(), message);
        // Not negotiated, or another app: passed through for the router to count.
        assert_eq!(incoming_message(4, wire.clone(), false, crate::channels::MAX_FRAME).unwrap(), wire);
        assert_eq!(incoming_message(6, wire.clone(), true, crate::channels::MAX_FRAME).unwrap(), wire);
        let mut corrupt = wire.clone();
        corrupt.truncate(wire.len() - 2);
        assert_eq!(
            incoming_message(4, corrupt, true, crate::channels::MAX_FRAME),
            Err(TransportError::Decompression)
        );
    }
}
