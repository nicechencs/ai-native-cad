#include "lazy_brep_hydrator.hpp"

#include <algorithm>
#include <atomic>
#include <condition_variable>
#include <list>
#include <mutex>
#include <unordered_map>
#include <utility>

namespace cad_geomd {
namespace {

uint64_t next_prototype_key() noexcept {
    static std::atomic<uint64_t> next{1};
    auto key = next.load(std::memory_order_relaxed);
    while (key != 0 && !next.compare_exchange_weak(key, key + 1, std::memory_order_relaxed)) {
    }
    return key;
}

Status oversized_payload() {
    return Status::Error(ErrorCode::InvalidArgument, "prototype exceeds the B-Rep cache hard limit");
}

Status pinned_capacity() {
    return Status::Error(ErrorCode::InternalError, "pinned prototypes leave insufficient B-Rep cache capacity");
}

Status exhausted_keys() {
    return Status::Error(ErrorCode::InternalError, "B-Rep prototype keys exhausted");
}

} // namespace

struct LazyBRepHydrator::State {
    struct Entry {
        std::vector<uint8_t> payload;
        ShapeHandle handle = kInvalidShapeHandle;
        std::size_t pins = 0;
        bool erased = false;
    };

    // Both lists own entries. Splicing between them preserves index iterators
    // and lets eviction and rehydration change residency without allocation.
    using Entries = std::list<Entry>;
    using Index = std::unordered_map<uint64_t, Entries::iterator>;

    State(IBRepKernel& backend, std::size_t soft_limit, std::size_t hard_limit)
        : kernel(backend), soft_bytes(std::min(soft_limit, hard_limit)), hard_bytes(hard_limit) {}

    // Except for unpin(), state operations are called with mutex held.
    Index::iterator insert(std::vector<uint8_t> payload) {
        const uint64_t key = next_prototype_key();
        if (key == 0) {
            return index.end();
        }
        cold.push_front(Entry{std::move(payload)});
        try {
            return index.emplace(key, cold.begin()).first;
        } catch (...) {
            cold.pop_front();
            throw;
        }
    }

    void release_handle(ShapeHandle handle) noexcept {
        try {
            // The kernel releases live handles owned by this cache. Teardown
            // and void erase have no channel for reporting kernel failures.
            (void)kernel.release_shape(handle);
        } catch (...) {
        }
    }

    void release_resident(Entry& entry) noexcept {
        release_handle(std::exchange(entry.handle, kInvalidShapeHandle));
        counters.resident_bytes -= entry.payload.size();
    }

    void trim_to(std::size_t limit) noexcept {
        limit = std::max(limit, pinned_bytes);
        auto it = resident.begin();
        while (counters.resident_bytes > limit && it != resident.end()) {
            auto entry = it++;
            if (entry->pins == 0) {
                release_resident(*entry);
                cold.splice(cold.end(), resident, entry);
                ++counters.evictions;
            }
        }
        if (counters.resident_bytes <= soft_bytes) {
            trim_pending = false;
        }
    }

    bool can_admit(std::size_t bytes) const noexcept {
        return bytes <= hard_bytes - pinned_bytes;
    }

    bool make_room(std::size_t bytes) noexcept {
        const bool pressure = trim_pending || bytes >= hard_bytes - counters.resident_bytes;
        if (pressure) {
            // Include the incoming prototype in the soft target. If it alone
            // exceeds the target, make as much room as the pins allow.
            trim_to(soft_bytes > bytes ? soft_bytes - bytes : 0);
        }
        return pressure;
    }

    void make_resident(Entries::iterator entry, ShapeHandle handle, bool pressure) noexcept {
        entry->handle = handle;
        resident.splice(resident.end(), cold, entry);
        counters.resident_bytes += entry->payload.size();
        trim_pending = pressure && counters.resident_bytes > soft_bytes;
    }

    void erase(Index::iterator it) noexcept {
        auto entry = it->second;
        if (entry->pins != 0) {
            entry->erased = true;
            return;
        }
        if (entry->handle == kInvalidShapeHandle) {
            cold.erase(entry);
        } else {
            release_resident(*entry);
            resident.erase(entry);
        }
        index.erase(it);
        if (counters.resident_bytes <= soft_bytes) {
            trim_pending = false;
        }
    }

    void unpin(uint64_t key) noexcept {
        std::scoped_lock lock(mutex);
        auto it = index.find(key);
        auto& entry = *it->second;
        if (--entry.pins == 0) {
            pinned_bytes -= entry.payload.size();
            if (entry.erased) {
                erase(it);
            }
            if (trim_pending) {
                trim_to(soft_bytes);
            }
            capacity_changed.notify_all();
        }
    }

    IBRepKernel& kernel;
    const std::size_t soft_bytes;
    const std::size_t hard_bytes;
    std::mutex mutex;
    std::condition_variable capacity_changed;
    Entries cold;
    Entries resident; // Least recently used at the front.
    Index index;
    Stats counters;
    std::size_t pinned_bytes = 0;
    bool trim_pending = false;
};

LazyBRepHydrator::Lease::~Lease() {
    reset();
}

LazyBRepHydrator::Lease::Lease(Lease&& other) noexcept
    : state_(std::move(other.state_)),
      key_(std::exchange(other.key_, 0)),
      handle_(std::exchange(other.handle_, kInvalidShapeHandle)) {}

LazyBRepHydrator::Lease& LazyBRepHydrator::Lease::operator=(Lease&& other) noexcept {
    if (this != &other) {
        reset();
        state_ = std::move(other.state_);
        key_ = std::exchange(other.key_, 0);
        handle_ = std::exchange(other.handle_, kInvalidShapeHandle);
    }
    return *this;
}

void LazyBRepHydrator::Lease::reset() noexcept {
    if (state_) {
        state_->unpin(key_);
        state_.reset();
    }
    key_ = 0;
    handle_ = kInvalidShapeHandle;
}

LazyBRepHydrator::LazyBRepHydrator(
    IBRepKernel& kernel,
    std::size_t soft_bytes,
    std::size_t hard_bytes)
    : state_(std::make_shared<State>(kernel, soft_bytes, hard_bytes)) {}

LazyBRepHydrator::~LazyBRepHydrator() {
    std::scoped_lock lock(state_->mutex);
    for (auto it = state_->index.begin(); it != state_->index.end();) {
        state_->erase(it++);
    }
}

Status LazyBRepHydrator::store(std::vector<uint8_t> payload, uint64_t& out_key) {
    out_key = 0;
    if (payload.empty()) {
        return Status::Error(ErrorCode::InvalidArgument, "empty native B-Rep payload");
    }
    if (payload.size() > state_->hard_bytes) {
        return oversized_payload();
    }
    std::scoped_lock lock(state_->mutex);
    const auto it = state_->insert(std::move(payload));
    if (it == state_->index.end()) {
        return exhausted_keys();
    }
    out_key = it->first;
    return Status::Ok();
}

Status LazyBRepHydrator::adopt(ShapeHandle handle, uint64_t& out_key) {
    out_key = 0;
    if (handle == kInvalidShapeHandle) {
        return Status::Error(ErrorCode::InvalidHandle, "invalid B-Rep handle");
    }
    std::scoped_lock lock(state_->mutex);
    std::vector<uint8_t> payload;
    if (!state_->kernel.serialize_native_brep(handle, payload) || payload.empty()) {
        return Status::Error(ErrorCode::GeometryFailure, "failed to serialize B-Rep prototype");
    }
    const auto bytes = payload.size();
    if (bytes > state_->hard_bytes) {
        return oversized_payload();
    }
    if (!state_->can_admit(bytes)) {
        return pinned_capacity();
    }
    const auto it = state_->insert(std::move(payload));
    if (it == state_->index.end()) {
        return exhausted_keys();
    }
    const bool pressure = state_->make_room(bytes);
    state_->make_resident(it->second, handle, pressure);
    out_key = it->first;
    return Status::Ok();
}

Status LazyBRepHydrator::acquire(uint64_t key, Lease& out_lease, bool wait_for_capacity) {
    out_lease.reset();
    std::unique_lock lock(state_->mutex);
    auto it = state_->index.find(key);
    const auto missing = [&] { return it == state_->index.end() || it->second->erased; };
    if (missing() || it->second->handle == kInvalidShapeHandle) {
        ++state_->counters.misses;
    } else {
        ++state_->counters.hits;
    }

    while (wait_for_capacity && !missing() && it->second->handle == kInvalidShapeHandle &&
           !state_->can_admit(it->second->payload.size())) {
        state_->capacity_changed.wait(lock);
        it = state_->index.find(key);
    }
    if (missing()) {
        return Status::Error(ErrorCode::NotFound, "B-Rep prototype key not found");
    }

    const auto entry = it->second;
    if (entry->handle == kInvalidShapeHandle) {
        const auto bytes = entry->payload.size();
        if (!state_->can_admit(bytes)) {
            return pinned_capacity();
        }
        const bool pressure = state_->make_room(bytes);
        ShapeHandle handle = kInvalidShapeHandle;
        Status status;
        try {
            status = state_->kernel.deserialize_native_brep(entry->payload, handle);
        } catch (...) {
            if (handle != kInvalidShapeHandle) {
                state_->release_handle(handle);
            }
            throw;
        }
        if (!status) {
            if (handle != kInvalidShapeHandle) {
                state_->release_handle(handle);
            }
            return status;
        }
        if (handle == kInvalidShapeHandle) {
            return Status::Error(ErrorCode::InternalError, "B-Rep hydration returned an invalid handle");
        }
        state_->make_resident(entry, handle, pressure);
        // Waiters for this key can now share its resident handle.
        state_->capacity_changed.notify_all();
    } else {
        state_->resident.splice(state_->resident.end(), state_->resident, entry);
    }
    if (entry->pins++ == 0) {
        state_->pinned_bytes += entry->payload.size();
    }
    out_lease.state_ = state_;
    out_lease.key_ = key;
    out_lease.handle_ = entry->handle;
    return Status::Ok();
}

void LazyBRepHydrator::erase(uint64_t key) {
    std::scoped_lock lock(state_->mutex);
    const auto it = state_->index.find(key);
    if (it != state_->index.end()) {
        state_->erase(it);
        state_->capacity_changed.notify_all();
    }
}

LazyBRepHydrator::Stats LazyBRepHydrator::stats() const {
    std::scoped_lock lock(state_->mutex);
    return state_->counters;
}

} // namespace cad_geomd
