//! Transport boundary and bounded, codec-validated in-process loopback.

use bevy_app::{App, Plugin};
use oren_shared::{
    ClientMessage, ProtocolError, ServerMessage, Validate, decode_packet, encode_packet,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    marker::PhantomData,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
};

/// Default number of bounded packets in each independent direction.
pub const DEFAULT_LOOPBACK_CAPACITY: usize = 64;
/// Maximum queue capacity accepted from configuration.
pub const MAX_LOOPBACK_CAPACITY: usize = 1024;

/// Explicit backpressure, lifecycle, or codec failure; none is silently ignored.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TransportError {
    /// The peer has not consumed enough packets; the caller retains its message.
    #[error("Очередь транспорта заполнена")]
    QueueFull,
    /// This endpoint or its peer has disconnected.
    #[error("Транспорт закрыт")]
    Closed,
    /// A packet failed the common protocol boundary checks.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    /// A caller tried to claim an already-owned endpoint.
    #[error("Точка транспорта уже передана владельцу")]
    EndpointTaken,
    /// Configuration would create an unbounded or invalid queue.
    #[error("Размер очереди должен быть от 1 до {maximum}, получен {requested}")]
    InvalidCapacity {
        /// Requested number of packets.
        requested: usize,
        /// Largest supported number of packets.
        maximum: usize,
    },
}

/// Directional transport interface. Game code cannot borrow the other endpoint's world.
pub trait Transport: Send {
    /// Payloads this endpoint can send.
    type Outbound: Serialize + Validate;
    /// Payloads this endpoint can receive.
    type Inbound: DeserializeOwned + Validate;

    /// Send without blocking. On backpressure the borrowed message remains with the caller.
    fn try_send(&mut self, message: &Self::Outbound) -> Result<(), TransportError>;
    /// Receive one validated packet, or None when no packet is ready.
    fn try_recv(&mut self) -> Result<Option<Self::Inbound>, TransportError>;
    /// Close both directions and release the queues immediately.
    fn close(&mut self);
}

/// A single-owner endpoint that sends bytes through bounded in-process channels.
///
/// Even loopback uses the real versioned codec: it cannot accidentally pass shared mutable state.
pub struct LoopbackEndpoint<Outgoing, Incoming> {
    tx: Option<SyncSender<Vec<u8>>>,
    rx: Option<Receiver<Vec<u8>>>,
    marker: PhantomData<(Outgoing, Incoming)>,
}

impl<Outgoing, Incoming> LoopbackEndpoint<Outgoing, Incoming> {
    fn new(tx: SyncSender<Vec<u8>>, rx: Receiver<Vec<u8>>) -> Self {
        Self {
            tx: Some(tx),
            rx: Some(rx),
            marker: PhantomData,
        }
    }
}

impl<Outgoing, Incoming> Transport for LoopbackEndpoint<Outgoing, Incoming>
where
    Outgoing: Serialize + Validate + Send,
    Incoming: DeserializeOwned + Validate + Send,
{
    type Outbound = Outgoing;
    type Inbound = Incoming;

    fn try_send(&mut self, message: &Outgoing) -> Result<(), TransportError> {
        let tx = self.tx.as_ref().ok_or(TransportError::Closed)?;
        let bytes = encode_packet(message)?;
        match tx.try_send(bytes) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(TransportError::QueueFull),
            Err(TrySendError::Disconnected(_)) => Err(TransportError::Closed),
        }
    }

    fn try_recv(&mut self) -> Result<Option<Incoming>, TransportError> {
        let rx = self.rx.as_ref().ok_or(TransportError::Closed)?;
        match rx.try_recv() {
            Ok(bytes) => Ok(Some(decode_packet(&bytes)?)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(TransportError::Closed),
        }
    }

    fn close(&mut self) {
        self.tx = None;
        self.rx = None;
    }
}

/// Client-to-simulation requests and simulation-to-client responses.
pub type ClientEndpoint = LoopbackEndpoint<ClientMessage, ServerMessage>;
/// Simulation endpoint with the opposite, statically checked direction.
pub type ServerEndpoint = LoopbackEndpoint<ServerMessage, ClientMessage>;

/// Endpoints may be claimed only once; neither endpoint exposes simulation state.
pub struct LoopbackPair {
    client: Option<ClientEndpoint>,
    server: Option<ServerEndpoint>,
}

impl LoopbackPair {
    /// Transfer the client endpoint to its bridge or client thread.
    pub fn take_client(&mut self) -> Result<ClientEndpoint, TransportError> {
        self.client.take().ok_or(TransportError::EndpointTaken)
    }
    /// Transfer the server endpoint to its authoritative simulation worker.
    pub fn take_server(&mut self) -> Result<ServerEndpoint, TransportError> {
        self.server.take().ok_or(TransportError::EndpointTaken)
    }
}

fn validate_capacity(capacity: usize) -> Result<(), TransportError> {
    if !(1..=MAX_LOOPBACK_CAPACITY).contains(&capacity) {
        return Err(TransportError::InvalidCapacity {
            requested: capacity,
            maximum: MAX_LOOPBACK_CAPACITY,
        });
    }
    Ok(())
}

fn construct_pair(capacity: usize) -> LoopbackPair {
    let (client_tx, server_rx) = mpsc::sync_channel(capacity);
    let (server_tx, client_rx) = mpsc::sync_channel(capacity);
    LoopbackPair {
        client: Some(ClientEndpoint::new(client_tx, client_rx)),
        server: Some(ServerEndpoint::new(server_tx, server_rx)),
    }
}

/// Construct both directions without requiring an App, window, GPU, or render runtime.
pub fn create_loopback(capacity: usize) -> Result<LoopbackPair, TransportError> {
    validate_capacity(capacity)?;
    Ok(construct_pair(capacity))
}

/// Bevy integration that installs an owned LoopbackPair as a non-send resource.
///
/// Receivers have a single consumer and are deliberately not exposed as Sync resources.
/// Claimed endpoints can still be moved into a simulation worker thread.
pub struct LoopbackPlugin {
    capacity: usize,
}

impl Default for LoopbackPlugin {
    fn default() -> Self {
        Self {
            capacity: DEFAULT_LOOPBACK_CAPACITY,
        }
    }
}

impl LoopbackPlugin {
    /// Validate queue capacity before installing the plugin.
    pub fn new(capacity: usize) -> Result<Self, TransportError> {
        validate_capacity(capacity)?;
        Ok(Self { capacity })
    }
}

impl Plugin for LoopbackPlugin {
    fn build(&self, app: &mut App) {
        app.insert_non_send(construct_pair(self.capacity));
    }
}
