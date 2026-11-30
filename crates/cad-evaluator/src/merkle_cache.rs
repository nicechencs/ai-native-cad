//! Node-level Merkle geometry snapshot cache (`MerkleEvalCache`) with `(merkle_hash, KernelFingerprint)`
//! lookup, hit/miss telemetry, and optional persistent storage.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    mem::size_of,
    sync::{
        Arc, Condvar, Mutex, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
};

#[cfg(feature = "container")]
use cad_container::{ContainerError, SqliteContainer};
use cad_ir::{
    CanonicalGraph, IrError, KernelFingerprint, NodeErrorDetail, NodeId, compute_node_merkle_hashes,
};
use cad_kernel_occt::{
    BBox3, BRepEdge, BRepFace, ComponentMeta, CsgNode, GeometryKernel, KernelPayload, Mat4,
    MateRecord, PmiRecord, SketchPlane, SolidShape,
};
use cad_topo::{
    CandidateEntity, EvolutionRecord, GeometricFingerprint, RecoveryHint, TopoEntityId,
    TopoSnapshot,
};
use serde::{Deserialize, Serialize};

/// Storage for encoded node snapshots, keyed by Merkle hash and kernel fingerprint.
pub trait PersistentBrepCache {
    type Error;

    fn get_brep_cache_bytes(
        &self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
    ) -> Result<Option<Vec<u8>>, Self::Error>;

    /// When `require_output_pin` is true, an unpinned entry does not satisfy the query.
    fn is_brep_cache_entry_present(
        &self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
        require_output_pin: bool,
    ) -> Result<bool, Self::Error>;

    fn put_brep_cache_bytes(
        &mut self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
        bytes: &[u8],
        is_output_pinned: bool,
    ) -> Result<(), Self::Error>;
}

#[cfg(feature = "container")]
impl PersistentBrepCache for SqliteContainer {
    type Error = ContainerError;

    fn get_brep_cache_bytes(
        &self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
    ) -> Result<Option<Vec<u8>>, Self::Error> {
        self.get_node_brep_cache(merkle_hash, kernel)
    }

    fn is_brep_cache_entry_present(
        &self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
        require_output_pin: bool,
    ) -> Result<bool, Self::Error> {
        Ok(self
            .get_node_brep_cache_entry(merkle_hash, kernel)?
            .is_some_and(|entry| entry.is_output_pinned || !require_output_pin))
    }

    fn put_brep_cache_bytes(
        &mut self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
        bytes: &[u8],
        is_output_pinned: bool,
    ) -> Result<(), Self::Error> {
        self.put_node_brep_cache_pinned(merkle_hash, kernel, bytes, is_output_pinned)
    }
}

const CACHE_CODEC_VERSION: u32 = 1;
/// Default upper bound on resident in-memory `(merkle_hash, KernelFingerprint)` snapshots
/// so persistent `cad-cli daemon` processes remain memory-bounded across edits.
pub const DEFAULT_MAX_CACHE_ENTRIES: usize = 8192;

const MAX_FAILURE_ENTRIES: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct MerkleCacheKey {
    merkle_hash: String,
    kernel_id: String,
    kernel_version: String,
}

impl MerkleCacheKey {
    fn new(merkle_hash: &str, kernel: &KernelFingerprint) -> Self {
        Self {
            merkle_hash: merkle_hash.to_ascii_lowercase(),
            kernel_id: kernel.kernel_id.clone(),
            kernel_version: kernel.kernel_version.clone(),
        }
    }
}

pub(crate) struct CachedNodeEntry {
    origin_node_id: String,
    solid: Arc<SolidShape>,
    topo_snapshot: TopoSnapshot,
    estimated_bytes: usize,
}

impl CachedNodeEntry {
    pub(crate) fn geometry_for(
        &self,
        target: &NodeId,
        preserve_creator: bool,
    ) -> (Arc<SolidShape>, TopoSnapshot) {
        (
            Arc::clone(&self.solid),
            adapt_topo_snapshot(
                &self.topo_snapshot,
                &self.origin_node_id,
                &target.0,
                preserve_creator,
            ),
        )
    }
}

/// Rollback geometry and failed topology references are rebuilt from the caller's graph.
#[derive(Clone)]
pub(crate) struct CachedNodeFailure {
    pub(crate) reason: String,
    pub(crate) detail: Option<NodeErrorDetail>,
    pub(crate) recovery_hint: Option<RecoveryHint>,
}

#[derive(Clone)]
pub(crate) enum MerkleNodeOutcome {
    Success(Arc<CachedNodeEntry>),
    Failure(Arc<CachedNodeFailure>),
}

pub(crate) enum MerkleNodeLookup<'a> {
    Hit(MerkleNodeOutcome),
    Leader(InFlightLeader<'a>),
}

#[derive(Default)]
enum FlightState {
    #[default]
    Running,
    Complete(Option<MerkleNodeOutcome>),
}

#[derive(Default)]
struct InFlightSlot {
    state: Mutex<FlightState>,
    ready: Condvar,
}

pub(crate) struct InFlightLeader<'a> {
    cache: &'a MerkleEvalCache,
    key: MerkleCacheKey,
    slot: Arc<InFlightSlot>,
    outcome: Option<MerkleNodeOutcome>,
}

impl InFlightLeader<'_> {
    pub(crate) fn complete_success(
        mut self,
        origin: &NodeId,
        solid: Arc<SolidShape>,
        topo: TopoSnapshot,
    ) {
        let entry = self.cache.snapshot_entry(origin, solid, topo);
        self.cache
            .insert_entry(self.key.clone(), Arc::clone(&entry));
        self.outcome = Some(MerkleNodeOutcome::Success(entry));
    }

    pub(crate) fn complete_failure(mut self, failure: CachedNodeFailure) {
        let failure = Arc::new(failure);
        self.cache.insert_failure(&self.key, Arc::clone(&failure));
        self.outcome = Some(MerkleNodeOutcome::Failure(failure));
    }
}

impl Drop for InFlightLeader<'_> {
    fn drop(&mut self) {
        let mut in_flight = self
            .cache
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *self.slot.state.lock().unwrap_or_else(|e| e.into_inner()) =
            FlightState::Complete(self.outcome.take());
        in_flight.remove(&self.key);
        self.slot.ready.notify_all();
    }
}

#[derive(Clone)]
struct IndexedEntry {
    last_used: u128,
    snapshot: Arc<CachedNodeEntry>,
}

#[derive(Clone, Default)]
struct CacheState {
    entries: BTreeMap<Arc<MerkleCacheKey>, IndexedEntry>,
    // Each resident key has exactly one slot, ordered from oldest to newest.
    recency: BTreeMap<u128, Arc<MerkleCacheKey>>,
    failures: BTreeMap<MerkleCacheKey, (u128, Arc<CachedNodeFailure>)>,
    access_seq: u128,
    estimated_bytes: usize,
}

impl CacheState {
    fn touch(&mut self, key: &MerkleCacheKey) -> Option<Arc<CachedNodeEntry>> {
        let entry = self.entries.get_mut(key)?;
        let stored_key = self
            .recency
            .remove(&entry.last_used)
            .expect("indexed entry");
        self.access_seq += 1;
        entry.last_used = self.access_seq;
        self.recency.insert(entry.last_used, stored_key);
        Some(Arc::clone(&entry.snapshot))
    }

    fn remove(&mut self, key: &MerkleCacheKey) {
        if let Some(entry) = self.entries.remove(key) {
            self.recency.remove(&entry.last_used);
            self.estimated_bytes -= entry.snapshot.estimated_bytes;
        }
    }

    fn evict_oldest(&mut self) {
        let (_, key) = self.recency.pop_first().expect("cache exceeds bounds");
        let entry = self.entries.remove(&key).expect("indexed entry");
        self.estimated_bytes -= entry.snapshot.estimated_bytes;
    }
}

/// Cross-evaluation and cross-branch node-level geometry cache keyed by `(merkle_hash, KernelFingerprint)`.
pub struct MerkleEvalCache {
    state: RwLock<CacheState>,
    in_flight: Mutex<HashMap<MerkleCacheKey, Arc<InFlightSlot>>>,
    max_entries: usize,
    max_bytes: Option<usize>,
    cache_hits: AtomicUsize,
    cache_misses: AtomicUsize,
}

impl Default for MerkleEvalCache {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_MAX_CACHE_ENTRIES)
    }
}

impl fmt::Debug for MerkleEvalCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (len, estimated_bytes) = {
            let state = self.state.read().unwrap_or_else(|e| e.into_inner());
            (state.entries.len(), state.estimated_bytes)
        };
        f.debug_struct("MerkleEvalCache")
            .field("entry_count", &len)
            .field("max_entries", &self.max_entries)
            .field("max_bytes", &self.max_bytes)
            .field("estimated_bytes", &self.max_bytes.map(|_| estimated_bytes))
            .field("cache_hits", &self.cache_hits())
            .field("cache_misses", &self.cache_misses())
            .finish()
    }
}

impl Clone for MerkleEvalCache {
    fn clone(&self) -> Self {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner()).clone();
        Self {
            state: RwLock::new(state),
            in_flight: Mutex::default(),
            max_entries: self.max_entries,
            max_bytes: self.max_bytes,
            cache_hits: AtomicUsize::new(self.cache_hits()),
            cache_misses: AtomicUsize::new(self.cache_misses()),
        }
    }
}

impl MerkleEvalCache {
    /// Create an empty node-level Merkle geometry cache bounded to [`DEFAULT_MAX_CACHE_ENTRIES`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty node-level Merkle geometry cache bounded to at most `max_entries` snapshots.
    pub fn with_capacity(max_entries: usize) -> Self {
        Self::with_limits(max_entries, None)
    }

    /// Create a cache bounded by entry count and, optionally, estimated snapshot bytes.
    /// The estimate counts Rust snapshot data per entry, including shared geometry,
    /// and excludes cache index overhead and opaque native B-Rep allocations.
    pub fn with_limits(max_entries: usize, max_bytes: Option<usize>) -> Self {
        Self {
            state: RwLock::new(CacheState::default()),
            in_flight: Mutex::default(),
            max_entries,
            max_bytes,
            cache_hits: AtomicUsize::new(0),
            cache_misses: AtomicUsize::new(0),
        }
    }

    /// Total number of `(merkle_hash, kernel)` lookups that hit a cached snapshot.
    pub fn cache_hits(&self) -> usize {
        self.cache_hits.load(Ordering::Relaxed)
    }

    /// Total number of `(merkle_hash, kernel)` lookups that missed.
    pub fn cache_misses(&self) -> usize {
        self.cache_misses.load(Ordering::Relaxed)
    }

    /// Reset hit and miss counters without evicting cached geometry.
    pub fn reset_stats(&mut self) {
        self.cache_hits.store(0, Ordering::Relaxed);
        self.cache_misses.store(0, Ordering::Relaxed);
    }

    /// Thread-safe external/in-memory cache hit counter update.
    pub(crate) fn record_hit_shared(&self) {
        self.cache_hits.fetch_add(1, Ordering::Relaxed);
    }

    /// Number of unique `(merkle_hash, kernel)` geometry snapshots currently resident.
    pub fn len(&self) -> usize {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .len()
    }

    /// Returns true if no cached geometry snapshots are stored.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Check whether `(merkle_hash, kernel)` is present without updating hit/miss counters.
    pub fn contains(&self, merkle_hash: &str, kernel: &KernelFingerprint) -> bool {
        let key = MerkleCacheKey::new(merkle_hash, kernel);
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .contains_key(&key)
    }

    /// Peek a cached `(SolidShape, TopoSnapshot)` adapted for `target_node_id` without mutating stats.
    pub fn peek(
        &self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
        target_node_id: &NodeId,
        preserve_creator: bool,
    ) -> Option<(SolidShape, TopoSnapshot)> {
        self.peek_arc(merkle_hash, kernel, target_node_id, preserve_creator)
            .map(|(solid, topo)| ((*solid).clone(), topo))
    }

    fn peek_arc(
        &self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
        target_node_id: &NodeId,
        preserve_creator: bool,
    ) -> Option<(Arc<SolidShape>, TopoSnapshot)> {
        let entry = self.peek_entry(merkle_hash, kernel)?;
        Some(entry.geometry_for(target_node_id, preserve_creator))
    }

    /// Look up resident geometry without joining a flight or updating statistics.
    pub(crate) fn peek_entry(
        &self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
    ) -> Option<Arc<CachedNodeEntry>> {
        let key = MerkleCacheKey::new(merkle_hash, kernel);
        self.state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .touch(&key)
    }

    pub(crate) fn lookup_or_reserve(
        &self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
    ) -> MerkleNodeLookup<'_> {
        let key = MerkleCacheKey::new(merkle_hash, kernel);
        loop {
            let slot = {
                let mut in_flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                // Recheck under the same lock used to retire a flight.
                if let Some(outcome) = self.resident_outcome(&key) {
                    self.record_hit_shared();
                    return MerkleNodeLookup::Hit(outcome);
                }
                if let Some(slot) = in_flight.get(&key) {
                    Arc::clone(slot)
                } else {
                    let slot = Arc::new(InFlightSlot::default());
                    in_flight.insert(key.clone(), Arc::clone(&slot));
                    self.cache_misses.fetch_add(1, Ordering::Relaxed);
                    return MerkleNodeLookup::Leader(InFlightLeader {
                        cache: self,
                        key,
                        slot,
                        outcome: None,
                    });
                }
            };
            let state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            let state = slot
                .ready
                .wait_while(state, |state| matches!(state, FlightState::Running))
                .unwrap_or_else(|e| e.into_inner());
            if let FlightState::Complete(Some(result)) = &*state {
                self.record_hit_shared();
                return MerkleNodeLookup::Hit(result.clone());
            }
            // A panic or retryable failure leaves the key available for another leader.
        }
    }

    fn resident_outcome(&self, key: &MerkleCacheKey) -> Option<MerkleNodeOutcome> {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = state.touch(key) {
            return Some(MerkleNodeOutcome::Success(entry));
        }
        let CacheState {
            failures,
            access_seq,
            ..
        } = &mut *state;
        let entry = failures.get_mut(key)?;
        *access_seq += 1;
        entry.0 = *access_seq;
        Some(MerkleNodeOutcome::Failure(Arc::clone(&entry.1)))
    }

    fn insert_failure(&self, key: &MerkleCacheKey, failure: Arc<CachedNodeFailure>) {
        if self.max_entries == 0 || self.max_bytes == Some(0) {
            return;
        }
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if state.entries.contains_key(key) {
            return;
        }
        if state.failures.len() == MAX_FAILURE_ENTRIES && !state.failures.contains_key(key) {
            let oldest = state
                .failures
                .iter()
                .min_by_key(|(_, (last_used, _))| *last_used)
                .map(|(key, _)| key.clone())
                .expect("failure cache is full");
            state.failures.remove(&oldest);
        }
        state.access_seq += 1;
        let last_used = state.access_seq;
        state.failures.insert(key.clone(), (last_used, failure));
    }

    /// Look up `(merkle_hash, kernel)` concurrently, updating `cache_hits` or `cache_misses`.
    pub fn get_shared(
        &self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
        target_node_id: &NodeId,
        preserve_creator: bool,
    ) -> Option<(SolidShape, TopoSnapshot)> {
        self.get_arc(merkle_hash, kernel, target_node_id, preserve_creator)
            .map(|(solid, topo)| ((*solid).clone(), topo))
    }

    /// Look up shared geometry with topology adapted for `target_node_id`, updating hit/miss stats.
    pub fn get_arc(
        &self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
        target_node_id: &NodeId,
        preserve_creator: bool,
    ) -> Option<(Arc<SolidShape>, TopoSnapshot)> {
        if let Some(found) = self.peek_arc(merkle_hash, kernel, target_node_id, preserve_creator) {
            self.cache_hits.fetch_add(1, Ordering::Relaxed);
            Some(found)
        } else {
            self.cache_misses.fetch_add(1, Ordering::Relaxed);
            None
        }
    }

    /// Look up `(merkle_hash, kernel)`, updating `cache_hits` or `cache_misses`.
    pub fn get(
        &mut self,
        merkle_hash: &str,
        kernel: &KernelFingerprint,
        target_node_id: &NodeId,
        preserve_creator: bool,
    ) -> Option<(SolidShape, TopoSnapshot)> {
        self.get_shared(merkle_hash, kernel, target_node_id, preserve_creator)
    }

    /// Insert or update a node snapshot under `(merkle_hash, kernel)` concurrently.
    pub fn insert_shared(
        &self,
        merkle_hash: String,
        kernel: &KernelFingerprint,
        origin_node_id: &NodeId,
        solid: SolidShape,
        topo_snapshot: TopoSnapshot,
    ) {
        self.insert_arc(
            merkle_hash,
            kernel,
            origin_node_id,
            Arc::new(solid),
            topo_snapshot,
        );
    }

    /// Insert or update a node snapshot while sharing its geometry with the caller.
    /// A snapshot larger than the byte budget removes any previous value for its key.
    pub fn insert_arc(
        &self,
        merkle_hash: String,
        kernel: &KernelFingerprint,
        origin_node_id: &NodeId,
        solid: Arc<SolidShape>,
        topo_snapshot: TopoSnapshot,
    ) {
        if self.max_entries == 0 {
            return;
        }
        let key = MerkleCacheKey::new(&merkle_hash, kernel);
        self.insert_entry(
            key,
            self.snapshot_entry(origin_node_id, solid, topo_snapshot),
        );
    }

    fn snapshot_entry(
        &self,
        origin: &NodeId,
        solid: Arc<SolidShape>,
        topo_snapshot: TopoSnapshot,
    ) -> Arc<CachedNodeEntry> {
        let estimated_bytes = self.max_bytes.map_or(0, |_| {
            estimate_snapshot_bytes(origin, &solid, &topo_snapshot)
        });
        Arc::new(CachedNodeEntry {
            origin_node_id: origin.0.clone(),
            solid,
            topo_snapshot,
            estimated_bytes,
        })
    }

    fn insert_entry(&self, key: MerkleCacheKey, snapshot: Arc<CachedNodeEntry>) {
        if self.max_entries == 0 {
            return;
        }
        let estimated_bytes = snapshot.estimated_bytes;
        let max_bytes = self.max_bytes.unwrap_or(usize::MAX);
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        state.failures.remove(&key);
        state.remove(&key);
        if estimated_bytes > max_bytes {
            return;
        }
        while state.entries.len() >= self.max_entries
            || state.estimated_bytes > max_bytes - estimated_bytes
        {
            state.evict_oldest();
        }

        let key = Arc::new(key);
        state.access_seq += 1;
        let last_used = state.access_seq;
        state.estimated_bytes += estimated_bytes;
        state.recency.insert(last_used, Arc::clone(&key));
        state.entries.insert(
            key,
            IndexedEntry {
                last_used,
                snapshot,
            },
        );
    }

    /// Insert or update a node snapshot under `(merkle_hash, kernel)`.
    pub fn insert(
        &mut self,
        merkle_hash: String,
        kernel: &KernelFingerprint,
        origin_node_id: &NodeId,
        solid: SolidShape,
        topo_snapshot: TopoSnapshot,
    ) {
        self.insert_shared(merkle_hash, kernel, origin_node_id, solid, topo_snapshot);
    }

    /// Encode a cached node snapshot into deterministic portable bytes suitable for `SqliteContainer::node_brep_cache`.
    /// Returns `Ok(None)` if `solid` carries an in-process native FFI guard that cannot be serialized portably.
    pub fn encode_snapshot_bytes(
        origin_node_id: &str,
        solid: &SolidShape,
        topo_snapshot: &TopoSnapshot,
    ) -> Result<Option<Vec<u8>>, String> {
        Self::encode_snapshot_bytes_with_kernel(origin_node_id, solid, topo_snapshot, None)
    }

    /// Encode a snapshot, using `kernel` for an optional native B-Rep payload.
    pub fn encode_snapshot_bytes_with_kernel(
        origin_node_id: &str,
        solid: &SolidShape,
        topo_snapshot: &TopoSnapshot,
        kernel: Option<&dyn GeometryKernel>,
    ) -> Result<Option<Vec<u8>>, String> {
        let wire_solid = match kernel {
            Some(kernel) => WireSolidShape::from_solid_with_kernel(solid, kernel)?,
            None => WireSolidShape::from_solid(solid),
        };
        let Some(wire_solid) = wire_solid else {
            return Ok(None);
        };
        let payload = WireCachedNodeSnapshot {
            codec_version: CACHE_CODEC_VERSION,
            origin_node_id: origin_node_id.to_owned(),
            solid: wire_solid,
            topo_snapshot: WireTopoSnapshot::from_topo(topo_snapshot),
        };
        serde_json::to_vec(&payload)
            .map(Some)
            .map_err(|err| err.to_string())
    }

    /// Decode portable bytes from `SqliteContainer::node_brep_cache` back into `(origin_node_id, SolidShape, TopoSnapshot)`.
    pub fn decode_snapshot_bytes(
        bytes: &[u8],
    ) -> Result<(String, SolidShape, TopoSnapshot), String> {
        Self::decode_snapshot_bytes_with_kernel(bytes, None)
    }

    /// Decode a snapshot, using `kernel` to hydrate native B-Rep payloads.
    pub fn decode_snapshot_bytes_with_kernel(
        bytes: &[u8],
        kernel: Option<&dyn GeometryKernel>,
    ) -> Result<(String, SolidShape, TopoSnapshot), String> {
        let decoded: WireCachedNodeSnapshot =
            serde_json::from_slice(bytes).map_err(|err| err.to_string())?;
        if decoded.codec_version != CACHE_CODEC_VERSION {
            return Err(format!(
                "unsupported cached node snapshot version {} (expected {})",
                decoded.codec_version, CACHE_CODEC_VERSION
            ));
        }
        let solid = match kernel {
            Some(kernel) => decoded.solid.into_solid_with_kernel(kernel)?,
            None => decoded.solid.into_solid()?,
        };
        Ok((
            decoded.origin_node_id,
            solid,
            decoded.topo_snapshot.into_topo(),
        ))
    }

    /// Hydrate matching `(merkle_hash, kernel)` entries for `graph` from `SqliteContainer::node_brep_cache`.
    /// Returns the number of newly loaded node snapshots.
    #[cfg(feature = "container")]
    pub fn load_from_sqlite(
        &mut self,
        container: &SqliteContainer,
        graph: &CanonicalGraph,
        kernel: &KernelFingerprint,
    ) -> Result<usize, ContainerError> {
        self.load_from_persistent_cache(container, graph, kernel)
    }

    /// Persist resident `(merkle_hash, kernel)` entries referenced by `graph` into `SqliteContainer::node_brep_cache`.
    /// Declared `graph.outputs` are marked `is_output_pinned = true`. Returns the number of written entries.
    #[cfg(feature = "container")]
    pub fn flush_to_sqlite(
        &self,
        container: &mut SqliteContainer,
        graph: &CanonicalGraph,
        kernel: &KernelFingerprint,
    ) -> Result<usize, ContainerError> {
        self.flush_to_persistent_cache(container, graph, kernel)
    }

    /// Load SQLite snapshots using an explicit codec kernel, including native B-Reps.
    #[cfg(feature = "container")]
    pub fn load_from_sqlite_with_kernel(
        &mut self,
        container: &SqliteContainer,
        graph: &CanonicalGraph,
        fingerprint: &KernelFingerprint,
        kernel: &dyn GeometryKernel,
    ) -> Result<usize, ContainerError> {
        let hashes = compute_node_merkle_hashes(graph)?;
        self.load_hashes_from_persistent_cache_with_kernel(
            container,
            &hashes,
            fingerprint,
            Some(kernel),
        )
    }

    /// Persist SQLite snapshots using an explicit codec kernel, including native B-Reps.
    #[cfg(feature = "container")]
    pub fn flush_to_sqlite_with_kernel(
        &self,
        container: &mut SqliteContainer,
        graph: &CanonicalGraph,
        fingerprint: &KernelFingerprint,
        kernel: &dyn GeometryKernel,
    ) -> Result<usize, ContainerError> {
        let hashes = compute_node_merkle_hashes(graph)?;
        let pinned_outputs = graph.outputs.iter().collect();
        self.flush_hashes_to_persistent_cache_with_kernel(
            container,
            &hashes,
            &pinned_outputs,
            fingerprint,
            Some(kernel),
        )
    }

    /// Hydrate matching `(merkle_hash, kernel)` entries for `graph` from persistent storage.
    /// Returns the number of newly loaded node snapshots.
    pub fn load_from_persistent_cache<S: PersistentBrepCache + ?Sized>(
        &mut self,
        storage: &S,
        graph: &CanonicalGraph,
        kernel: &KernelFingerprint,
    ) -> Result<usize, S::Error>
    where
        S::Error: From<IrError>,
    {
        let hashes = compute_node_merkle_hashes(graph)?;
        self.load_hashes_from_persistent_cache(storage, &hashes, kernel)
    }

    pub fn load_hashes_from_persistent_cache<S: PersistentBrepCache + ?Sized>(
        &mut self,
        storage: &S,
        hashes: &BTreeMap<NodeId, String>,
        kernel: &KernelFingerprint,
    ) -> Result<usize, S::Error> {
        self.load_hashes_from_persistent_cache_shared(storage, hashes, kernel)
    }

    pub(crate) fn load_hashes_from_persistent_cache_shared<S: PersistentBrepCache + ?Sized>(
        &self,
        storage: &S,
        hashes: &BTreeMap<NodeId, String>,
        kernel: &KernelFingerprint,
    ) -> Result<usize, S::Error> {
        self.load_hashes_from_persistent_cache_with_kernel(
            storage,
            hashes,
            kernel,
            builtin_cache_codec(kernel),
        )
    }

    fn load_hashes_from_persistent_cache_with_kernel<S: PersistentBrepCache + ?Sized>(
        &self,
        storage: &S,
        hashes: &BTreeMap<NodeId, String>,
        kernel: &KernelFingerprint,
        codec: Option<&dyn GeometryKernel>,
    ) -> Result<usize, S::Error> {
        let mut loaded = 0_usize;
        let mut seen_hashes = BTreeSet::new();
        for merkle_hash in hashes.values() {
            if !seen_hashes.insert(merkle_hash.as_str()) || self.contains(merkle_hash, kernel) {
                continue;
            }
            if let Some(bytes) = storage.get_brep_cache_bytes(merkle_hash, kernel)?
                && let Ok((origin_node_id, solid, topo_snapshot)) =
                    Self::decode_snapshot_bytes_with_kernel(&bytes, codec)
            {
                self.insert_shared(
                    merkle_hash.clone(),
                    kernel,
                    &NodeId(origin_node_id),
                    solid,
                    topo_snapshot,
                );
                loaded += 1;
            }
        }
        Ok(loaded)
    }

    /// Persist resident `(merkle_hash, kernel)` entries referenced by `graph` into persistent storage.
    /// Declared `graph.outputs` are marked `is_output_pinned = true`. Returns the number of written entries.
    pub fn flush_to_persistent_cache<S: PersistentBrepCache + ?Sized>(
        &self,
        storage: &mut S,
        graph: &CanonicalGraph,
        kernel: &KernelFingerprint,
    ) -> Result<usize, S::Error>
    where
        S::Error: From<IrError>,
    {
        let hashes = compute_node_merkle_hashes(graph)?;
        let pinned_outputs: BTreeSet<&NodeId> = graph.outputs.iter().collect();
        self.flush_hashes_to_persistent_cache(storage, &hashes, &pinned_outputs, kernel)
    }

    pub fn flush_hashes_to_persistent_cache<S: PersistentBrepCache + ?Sized>(
        &self,
        storage: &mut S,
        hashes: &BTreeMap<NodeId, String>,
        pinned_outputs: &BTreeSet<&NodeId>,
        kernel: &KernelFingerprint,
    ) -> Result<usize, S::Error> {
        self.flush_hashes_to_persistent_cache_with_kernel(
            storage,
            hashes,
            pinned_outputs,
            kernel,
            builtin_cache_codec(kernel),
        )
    }

    fn flush_hashes_to_persistent_cache_with_kernel<S: PersistentBrepCache + ?Sized>(
        &self,
        storage: &mut S,
        hashes: &BTreeMap<NodeId, String>,
        pinned_outputs: &BTreeSet<&NodeId>,
        kernel: &KernelFingerprint,
        codec: Option<&dyn GeometryKernel>,
    ) -> Result<usize, S::Error> {
        let snapshots = {
            let state = self.state.read().unwrap_or_else(|e| e.into_inner());
            hashes
                .iter()
                .filter_map(|(node_id, merkle_hash)| {
                    let key = MerkleCacheKey::new(merkle_hash, kernel);
                    let entry = state.entries.get(&key)?;
                    Some((node_id, merkle_hash, Arc::clone(&entry.snapshot)))
                })
                .collect::<Vec<_>>()
        };
        let mut written = 0_usize;
        for (node_id, merkle_hash, entry) in snapshots {
            let is_pinned = pinned_outputs.contains(node_id);
            if storage.is_brep_cache_entry_present(merkle_hash, kernel, is_pinned)? {
                continue;
            }
            if let Ok(Some(bytes)) = Self::encode_snapshot_bytes_with_kernel(
                &entry.origin_node_id,
                &entry.solid,
                &entry.topo_snapshot,
                codec,
            ) {
                storage.put_brep_cache_bytes(merkle_hash, kernel, &bytes, is_pinned)?;
                written += 1;
            }
        }
        Ok(written)
    }
}

// The existing evaluator persistence path only passes a fingerprint. Built-in
// OCCT evaluations can resolve their codec here without changing that API.
fn builtin_cache_codec(_fingerprint: &KernelFingerprint) -> Option<&'static dyn GeometryKernel> {
    #[cfg(feature = "occt-ffi")]
    {
        static OCCT: cad_kernel_occt::OcctKernel = cad_kernel_occt::OcctKernel;
        if _fingerprint.kernel_id == OCCT.backend_name() {
            return Some(&OCCT);
        }
    }
    None
}

fn estimate_snapshot_bytes(origin: &NodeId, solid: &SolidShape, topo: &TopoSnapshot) -> usize {
    let mut bytes = size_of::<CachedNodeEntry>() + size_of::<SolidShape>();
    bytes += origin.0.len() + solid.part_name.capacity() + csg_heap_bytes(&solid.csg);

    bytes += vec_bytes(&solid.faces);
    for face in &solid.faces {
        bytes += face.face_id.capacity()
            + face.component_id.as_ref().map_or(0, String::capacity)
            + vec_bytes(&face.vertices)
            + vec_bytes(&face.normals)
            + vec_bytes(&face.indices)
            + vec_bytes(&face.outer_loop)
            + face.top_loop.as_ref().map_or(0, vec_bytes)
            + vec_bytes(&face.inner_loops)
            + face.inner_loops.iter().map(vec_bytes).sum::<usize>()
            + strings_bytes(&face.provenance_tags);
    }

    bytes += vec_bytes(&solid.edges);
    for edge in &solid.edges {
        bytes += edge.edge_id.capacity()
            + edge.component_id.as_ref().map_or(0, String::capacity)
            + vec_bytes(&edge.polyline)
            + strings_bytes(&edge.provenance_tags);
    }

    bytes += vec_bytes(&solid.pmi);
    for pmi in &solid.pmi {
        bytes += pmi.kind.capacity()
            + pmi.label.capacity()
            + pmi.datum.as_ref().map_or(0, String::capacity)
            + strings_bytes(&pmi.target_tags);
    }

    bytes += vec_bytes(&solid.components);
    for component in &solid.components {
        bytes += component.component_id.capacity() + component.part_name.capacity();
    }

    bytes += vec_bytes(&solid.mates);
    for mate in &solid.mates {
        bytes += mate.kind.capacity()
            + mate.component_a.capacity()
            + mate.component_b.capacity()
            + mate.message.capacity();
    }

    bytes += vec_bytes(&topo.candidates);
    for candidate in &topo.candidates {
        bytes += candidate.entity_id.0.capacity()
            + candidate.creator_node_id.capacity()
            + candidate.local_output_slot.capacity()
            + vec_bytes(&candidate.fingerprint.adjacent_signature)
            + strings_bytes(&candidate.provenance_tags)
            + vec_bytes(&candidate.evolution_chain);
        for record in &candidate.evolution_chain {
            bytes +=
                record.step_node_id.capacity() + record.note.as_ref().map_or(0, String::capacity);
        }
    }
    bytes
}

fn vec_bytes<T>(vec: &Vec<T>) -> usize {
    vec.capacity() * size_of::<T>()
}

fn strings_bytes(strings: &Vec<String>) -> usize {
    vec_bytes(strings) + strings.iter().map(String::capacity).sum::<usize>()
}

fn csg_heap_bytes(node: &CsgNode) -> usize {
    match node {
        CsgNode::Prism { polygon_2d, .. } | CsgNode::Revolve { polygon_2d, .. } => {
            vec_bytes(polygon_2d)
        }
        CsgNode::Union(children) => {
            vec_bytes(children) + children.iter().map(csg_heap_bytes).sum::<usize>()
        }
        CsgNode::Subtract { base, tools } => {
            size_of::<CsgNode>()
                + csg_heap_bytes(base)
                + vec_bytes(tools)
                + tools.iter().map(csg_heap_bytes).sum::<usize>()
        }
        CsgNode::Transform { child, .. } | CsgNode::Reflect { child, .. } => {
            size_of::<CsgNode>() + csg_heap_bytes(child)
        }
        CsgNode::Mesh { triangles, .. } => vec_bytes(triangles),
        CsgNode::Occt { triangles, .. } => std::mem::size_of_val(triangles.as_ref()),
        CsgNode::Empty
        | CsgNode::Box { .. }
        | CsgNode::ChamferedBox { .. }
        | CsgNode::Cylinder { .. }
        | CsgNode::Counterbore { .. } => 0,
    }
}

fn adapt_topo_snapshot(
    source: &TopoSnapshot,
    origin_node_id: &str,
    target_node_id: &str,
    preserve_creator: bool,
) -> TopoSnapshot {
    if origin_node_id == target_node_id {
        return source.clone();
    }
    let candidates = source
        .candidates
        .iter()
        .map(|cand| {
            let mut updated = cand.clone();
            if !preserve_creator && updated.creator_node_id == origin_node_id {
                updated.creator_node_id = target_node_id.to_owned();
                updated.entity_id =
                    TopoEntityId(format!("{target_node_id}:{}", updated.local_output_slot));
                for record in &mut updated.evolution_chain {
                    if record.step_node_id == origin_node_id {
                        record.step_node_id = target_node_id.to_owned();
                    }
                }
            }
            updated
        })
        .collect();
    TopoSnapshot::new(candidates)
}

#[derive(Serialize, Deserialize)]
struct WireCachedNodeSnapshot {
    codec_version: u32,
    origin_node_id: String,
    solid: WireSolidShape,
    topo_snapshot: WireTopoSnapshot,
}

#[derive(Serialize, Deserialize)]
enum WirePayloadKind {
    Analytic,
    TriMesh,
    OcctBin { brep_bin: Vec<u8> },
}

#[derive(Serialize, Deserialize)]
struct WireSolidShape {
    payload: WirePayloadKind,
    part_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    csg: Option<WireCsgNode>,
    faces: Vec<BRepFace>,
    edges: Vec<BRepEdge>,
    pmi: Vec<PmiRecord>,
    exact_brep: bool,
    components: Vec<ComponentMeta>,
    mates: Vec<MateRecord>,
}

impl WireSolidShape {
    fn from_solid(solid: &SolidShape) -> Option<Self> {
        let payload = match &solid.payload {
            KernelPayload::Analytic => WirePayloadKind::Analytic,
            KernelPayload::TriMesh => WirePayloadKind::TriMesh,
            KernelPayload::Occt(_) => return None,
        };
        let csg = WireCsgNode::from_csg(&solid.csg)?;
        Some(Self::with_payload(solid, payload, Some(csg)))
    }

    fn from_solid_with_kernel(
        solid: &SolidShape,
        kernel: &dyn GeometryKernel,
    ) -> Result<Option<Self>, String> {
        if !matches!(solid.payload, KernelPayload::Occt(_)) {
            return Ok(Self::from_solid(solid));
        }
        let bytes = kernel
            .serialize_solid_brep_bin(solid)
            .map_err(|err| err.to_string())?;
        Ok(bytes
            .map(|brep_bin| Self::with_payload(solid, WirePayloadKind::OcctBin { brep_bin }, None)))
    }

    fn with_payload(
        solid: &SolidShape,
        payload: WirePayloadKind,
        csg: Option<WireCsgNode>,
    ) -> Self {
        Self {
            payload,
            part_name: solid.part_name.clone(),
            csg,
            faces: solid.faces.clone(),
            edges: solid.edges.clone(),
            pmi: solid.pmi.clone(),
            exact_brep: solid.exact_brep,
            components: solid.components.clone(),
            mates: solid.mates.clone(),
        }
    }

    fn into_solid(self) -> Result<SolidShape, String> {
        self.decode(None)
    }

    fn into_solid_with_kernel(self, kernel: &dyn GeometryKernel) -> Result<SolidShape, String> {
        self.decode(Some(kernel))
    }

    fn decode(self, kernel: Option<&dyn GeometryKernel>) -> Result<SolidShape, String> {
        let (payload, csg) = match self.payload {
            WirePayloadKind::OcctBin { brep_bin } => {
                let kernel = kernel.ok_or("native B-Rep cache entry requires a kernel")?;
                let solid = kernel
                    .deserialize_solid_brep_bin(&brep_bin, &self.part_name)
                    .map_err(|err| err.to_string())?
                    .ok_or("kernel does not support native B-Rep cache entries")?;
                (solid.payload, solid.csg)
            }
            kind => {
                let payload = match kind {
                    WirePayloadKind::Analytic => KernelPayload::Analytic,
                    WirePayloadKind::TriMesh => KernelPayload::TriMesh,
                    WirePayloadKind::OcctBin { .. } => unreachable!(),
                };
                (
                    payload,
                    self.csg.ok_or("missing cached CSG geometry")?.into_csg(),
                )
            }
        };
        Ok(SolidShape {
            payload,
            part_name: self.part_name,
            csg,
            faces: self.faces,
            edges: self.edges,
            pmi: self.pmi,
            exact_brep: self.exact_brep,
            components: self.components,
            mates: self.mates,
        })
    }
}

#[derive(Serialize, Deserialize)]
enum WireCsgNode {
    Empty,
    Box {
        min: [f64; 3],
        max: [f64; 3],
    },
    ChamferedBox {
        min: [f64; 3],
        max: [f64; 3],
        chamfer_d: f64,
    },
    Cylinder {
        origin: [f64; 3],
        axis: [f64; 3],
        radius: f64,
        height: f64,
    },
    Counterbore {
        origin: [f64; 3],
        r_through: f64,
        r_cbore: f64,
        depth_through: f64,
        depth_cbore: f64,
    },
    Prism {
        plane: SketchPlane,
        polygon_2d: Vec<[f64; 2]>,
        offset_min: f64,
        offset_max: f64,
    },
    Revolve {
        plane: SketchPlane,
        polygon_2d: Vec<[f64; 2]>,
        axis: [f64; 3],
        angle_deg: f64,
    },
    Union(Vec<WireCsgNode>),
    Subtract {
        base: Box<WireCsgNode>,
        tools: Vec<WireCsgNode>,
    },
    Transform {
        child: Box<WireCsgNode>,
        fwd: [[f64; 4]; 4],
        inv: [[f64; 4]; 4],
    },
    Reflect {
        child: Box<WireCsgNode>,
        plane: SketchPlane,
    },
    Mesh {
        bbox: BBox3,
        triangles: Vec<[[f64; 3]; 3]>,
        closed: bool,
    },
}

impl WireCsgNode {
    fn from_csg(csg: &CsgNode) -> Option<Self> {
        Some(match csg {
            CsgNode::Empty => Self::Empty,
            CsgNode::Box { min, max } => Self::Box {
                min: *min,
                max: *max,
            },
            CsgNode::ChamferedBox {
                min,
                max,
                chamfer_d,
            } => Self::ChamferedBox {
                min: *min,
                max: *max,
                chamfer_d: *chamfer_d,
            },
            CsgNode::Cylinder {
                origin,
                axis,
                radius,
                height,
            } => Self::Cylinder {
                origin: *origin,
                axis: *axis,
                radius: *radius,
                height: *height,
            },
            CsgNode::Counterbore {
                origin,
                r_through,
                r_cbore,
                depth_through,
                depth_cbore,
            } => Self::Counterbore {
                origin: *origin,
                r_through: *r_through,
                r_cbore: *r_cbore,
                depth_through: *depth_through,
                depth_cbore: *depth_cbore,
            },
            CsgNode::Prism {
                plane,
                polygon_2d,
                offset_min,
                offset_max,
            } => Self::Prism {
                plane: *plane,
                polygon_2d: polygon_2d.clone(),
                offset_min: *offset_min,
                offset_max: *offset_max,
            },
            CsgNode::Revolve {
                plane,
                polygon_2d,
                axis,
                angle_deg,
            } => Self::Revolve {
                plane: *plane,
                polygon_2d: polygon_2d.clone(),
                axis: *axis,
                angle_deg: *angle_deg,
            },
            CsgNode::Union(items) => Self::Union(
                items
                    .iter()
                    .map(Self::from_csg)
                    .collect::<Option<Vec<_>>>()?,
            ),
            CsgNode::Subtract { base, tools } => Self::Subtract {
                base: Box::new(Self::from_csg(base)?),
                tools: tools
                    .iter()
                    .map(Self::from_csg)
                    .collect::<Option<Vec<_>>>()?,
            },
            CsgNode::Transform { child, fwd, inv } => Self::Transform {
                child: Box::new(Self::from_csg(child)?),
                fwd: fwd.m,
                inv: inv.m,
            },
            CsgNode::Reflect { child, plane } => Self::Reflect {
                child: Box::new(Self::from_csg(child)?),
                plane: *plane,
            },
            CsgNode::Mesh {
                bbox,
                triangles,
                closed,
            } => Self::Mesh {
                bbox: *bbox,
                triangles: triangles.clone(),
                closed: *closed,
            },
            CsgNode::Occt { .. } => return None,
        })
    }

    fn into_csg(self) -> CsgNode {
        match self {
            Self::Empty => CsgNode::Empty,
            Self::Box { min, max } => CsgNode::Box { min, max },
            Self::ChamferedBox {
                min,
                max,
                chamfer_d,
            } => CsgNode::ChamferedBox {
                min,
                max,
                chamfer_d,
            },
            Self::Cylinder {
                origin,
                axis,
                radius,
                height,
            } => CsgNode::Cylinder {
                origin,
                axis,
                radius,
                height,
            },
            Self::Counterbore {
                origin,
                r_through,
                r_cbore,
                depth_through,
                depth_cbore,
            } => CsgNode::Counterbore {
                origin,
                r_through,
                r_cbore,
                depth_through,
                depth_cbore,
            },
            Self::Prism {
                plane,
                polygon_2d,
                offset_min,
                offset_max,
            } => CsgNode::Prism {
                plane,
                polygon_2d,
                offset_min,
                offset_max,
            },
            Self::Revolve {
                plane,
                polygon_2d,
                axis,
                angle_deg,
            } => CsgNode::Revolve {
                plane,
                polygon_2d,
                axis,
                angle_deg,
            },
            Self::Union(items) => CsgNode::Union(items.into_iter().map(Self::into_csg).collect()),
            Self::Subtract { base, tools } => CsgNode::Subtract {
                base: Box::new(base.into_csg()),
                tools: tools.into_iter().map(Self::into_csg).collect(),
            },
            Self::Transform { child, fwd, inv } => CsgNode::Transform {
                child: Box::new(child.into_csg()),
                fwd: Mat4 { m: fwd },
                inv: Mat4 { m: inv },
            },
            Self::Reflect { child, plane } => CsgNode::Reflect {
                child: Box::new(child.into_csg()),
                plane,
            },
            Self::Mesh {
                bbox,
                triangles,
                closed,
            } => CsgNode::Mesh {
                bbox,
                triangles,
                closed,
            },
        }
    }
}

#[derive(Serialize, Deserialize)]
struct WireTopoSnapshot {
    candidates: Vec<WireCandidateEntity>,
}

impl WireTopoSnapshot {
    fn from_topo(topo: &TopoSnapshot) -> Self {
        Self {
            candidates: topo
                .candidates
                .iter()
                .map(WireCandidateEntity::from_candidate)
                .collect(),
        }
    }

    fn into_topo(self) -> TopoSnapshot {
        TopoSnapshot::new(
            self.candidates
                .into_iter()
                .map(WireCandidateEntity::into_candidate)
                .collect(),
        )
    }
}

#[derive(Serialize, Deserialize)]
struct WireCandidateEntity {
    entity_id: TopoEntityId,
    creator_node_id: String,
    local_output_slot: String,
    evolution_chain: Vec<EvolutionRecord>,
    fingerprint: GeometricFingerprint,
    provenance_tags: Vec<String>,
}

impl WireCandidateEntity {
    fn from_candidate(cand: &CandidateEntity) -> Self {
        Self {
            entity_id: cand.entity_id.clone(),
            creator_node_id: cand.creator_node_id.clone(),
            local_output_slot: cand.local_output_slot.clone(),
            evolution_chain: cand.evolution_chain.clone(),
            fingerprint: cand.fingerprint.clone(),
            provenance_tags: cand.provenance_tags.clone(),
        }
    }

    fn into_candidate(self) -> CandidateEntity {
        CandidateEntity {
            entity_id: self.entity_id,
            creator_node_id: self.creator_node_id,
            local_output_slot: self.local_output_slot,
            evolution_chain: self.evolution_chain,
            fingerprint: self.fingerprint,
            provenance_tags: self.provenance_tags,
        }
    }
}
