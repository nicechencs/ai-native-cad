//! Multi-HLOD `.cadpack` streaming container and paginated virtual assembly tree index.

#![forbid(unsafe_code)]

pub mod digest;
pub mod format;
pub mod hlod;
pub mod search_index;
pub mod tree;

pub use digest::{
    MatingHint, RoiInterfaceDigest, build_roi_interface_digest, build_roi_interface_digest_sorted,
};
pub use format::{CadpackReader, CadpackStreamWriter, CadpackWriter, ChunkId, ChunkKind};
pub use hlod::{ExactPickRecord, ExactPickTable, HlodLevel, PrototypeHlodChunk};
pub use search_index::TrigramIndex;
pub use tree::{
    AssemblyTreeNode, BINARY_INSTANCE_RECORD_BYTES, TreePageSlice, VirtualAssemblyIndex,
    decode_binary_instance_records, encode_binary_instance_records,
};
