//! Rendering-independent identities, constants, and validated wire messages.

pub mod arena;
mod ids;
mod protocol;
mod route_traversal;
pub mod skins;
pub mod surfaces;
pub mod text;

pub use ids::{CharacterId, IdAllocator, NetId, PlayerId};
pub use protocol::*;
pub use route_traversal::{EdgeFace, RouteKind, RouteTraversal, TraversalEdge};
pub use surfaces::{
    CargoBedHull, MAX_SURFACES, SurfaceBox, SurfaceContact, SurfaceKey, SurfacePose,
    SurfaceSampleStamp, SurfaceShape, SurfaceSnapshot,
};

/// The single default game-title definition shared by the client and server.
pub const GAME_TITLE: &str = "Оренбург Онлайн";
/// Fixed authoritative simulation frequency.
pub const SIMULATION_HZ: u32 = 60;
/// Duration of one authoritative simulation step, in seconds.
pub const FIXED_SECONDS: f32 = 1.0 / SIMULATION_HZ as f32;

/// Errors rejected at the protocol boundary, before simulation mutation.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtocolError {
    /// A peer uses an unsupported schema version.
    #[error("Версия протокола {found} не поддерживается, нужна {expected}")]
    VersionMismatch {
        /// Version implemented by this process.
        expected: u16,
        /// Version declared by the peer.
        found: u16,
    },
    /// A bounded packet exceeded the supported wire size.
    #[error("Пакет слишком большой: {actual} байт, предел {maximum}")]
    PacketTooLarge {
        /// Observed byte count.
        actual: usize,
        /// Maximum permitted byte count.
        maximum: usize,
    },
    /// A structurally valid message contains invalid values.
    #[error("Некорректный ввод: {0}")]
    InvalidInput(&'static str),
    /// The wire representation is invalid or incomplete.
    #[error("Ошибка формата сообщения: {0}")]
    Codec(String),
    /// The monotonic entity identity space has been exhausted.
    #[error("Диапазон сетевых идентификаторов исчерпан")]
    IdExhausted,
}
