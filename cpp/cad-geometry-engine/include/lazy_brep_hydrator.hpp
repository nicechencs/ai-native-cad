#pragma once

#include "ibrep_kernel.hpp"

#include <cstddef>
#include <cstdint>
#include <memory>
#include <vector>

namespace cad_geomd {

// Owns assembly prototypes and hydrates their native B-Rep on demand. The
// kernel must outlive the cache and all leases. A lease borrows its handle for
// use with the kernel and keeps it valid even across erase or cache destruction.
// Use the key for persistent identity because rehydration can change the handle.
class LazyBRepHydrator {
    struct State;

public:
    struct Stats {
        uint64_t hits = 0;      // Acquires that initially find a resident prototype.
        uint64_t misses = 0;    // Acquires that initially find a cold or unknown key.
        uint64_t evictions = 0; // Releases caused by cache pressure.
        std::size_t resident_bytes = 0;
    };

    class Lease {
    public:
        Lease() noexcept = default;
        ~Lease();
        Lease(Lease&& other) noexcept;
        Lease& operator=(Lease&& other) noexcept;
        Lease(const Lease&) = delete;
        Lease& operator=(const Lease&) = delete;

        [[nodiscard]] ShapeHandle handle() const noexcept { return handle_; }

    private:
        friend class LazyBRepHydrator;

        void reset() noexcept;

        std::shared_ptr<State> state_;
        uint64_t key_ = 0;
        ShapeHandle handle_ = kInvalidShapeHandle;
    };

    // Only hydrated handles count toward these watermarks, using serialized
    // size as the estimate. Backing bytes stay in memory until entry removal.
    // At the hard watermark, evict unpinned handles in LRU order toward the
    // soft watermark. Soft is clamped to hard and can be exceeded by pinned
    // shapes or by the incoming shape. Capacity blocked by pins returns
    // InternalError.
    explicit LazyBRepHydrator(
        IBRepKernel& kernel,
        std::size_t soft_bytes = 64u * 1024u * 1024u,
        std::size_t hard_bytes = 128u * 1024u * 1024u);
    ~LazyBRepHydrator();
    LazyBRepHydrator(const LazyBRepHydrator&) = delete;
    LazyBRepHydrator& operator=(const LazyBRepHydrator&) = delete;

    // Keys are process-wide, nonzero, and cleared on failure. Empty payloads
    // and payloads larger than the hard watermark return InvalidArgument.
    // Native payload validation is deferred until acquisition.
    Status store(std::vector<uint8_t> payload, uint64_t& out_key);

    // The caller must own handle exclusively. Ownership transfers only on
    // success. A serialized shape larger than the hard watermark is rejected.
    Status adopt(ShapeHandle handle, uint64_t& out_key);

    // Releases any previous output lease before attempting the acquisition.
    // An erased or unknown key returns NotFound and leaves the lease empty.
    // Opt in to wait when pins block admission. A waiting caller must hold
    // no other leases on this cache.
    Status acquire(uint64_t key, Lease& out_lease, bool wait_for_capacity = false);
    void erase(uint64_t key);
    [[nodiscard]] Stats stats() const;

private:
    std::shared_ptr<State> state_;
};

} // namespace cad_geomd
