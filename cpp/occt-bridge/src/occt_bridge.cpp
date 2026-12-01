#include "occt_bridge.h"

#ifdef _WIN32
#  ifndef WIN32_LEAN_AND_MEAN
#    define WIN32_LEAN_AND_MEAN
#  endif
#  ifdef NONLS
#    undef NONLS
#  endif
#  include <windows.h>
#  include <winnls.h>
#endif

#if !defined(AI_NATIVE_CAD_HAS_OCCT) && !defined(AI_NATIVE_CAD_NO_OCCT)
#  if defined(__has_include)
#    if __has_include(<TopoDS_Shape.hxx>)
#      define AI_NATIVE_CAD_HAS_OCCT 1
#    endif
#  endif
#endif

#if defined(AI_NATIVE_CAD_HAS_OCCT)

#include "occt_canonical.h"
#include "occt_hlr.h"
#include "occt_repair.h"
#include "occt_topology.h"

#include <BinTools.hxx>
#include <BOPAlgo_CheckerSI.hxx>
#include <BOPDS_DS.hxx>
#include <BRepAdaptor_Curve.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <BRepAlgoAPI_Common.hxx>
#include <BRepAlgoAPI_Cut.hxx>
#include <BRepAlgoAPI_Fuse.hxx>
#include <BRepAlgoAPI_Section.hxx>
#include <BRepAlgoAPI_Splitter.hxx>
#include <BRepBndLib.hxx>
#include <BRep_Builder.hxx>
#include <BRep_Tool.hxx>
#include <BRepBuilderAPI_Copy.hxx>
#include <BRepBuilderAPI_MakeFace.hxx>
#include <BRepBuilderAPI_MakePolygon.hxx>
#include <BRepBuilderAPI_MakeSolid.hxx>
#include <BRepBuilderAPI_Sewing.hxx>
#include <BRepBuilderAPI_Transform.hxx>
#include <BRepCheck_Analyzer.hxx>
#include <BRepCheck_Shell.hxx>
#include <BRepClass3d_SolidClassifier.hxx>
#include <BRepExtrema_DistShapeShape.hxx>
#include <BRepFilletAPI_MakeChamfer.hxx>
#include <BRepFilletAPI_MakeFillet.hxx>
#include <BRepGProp.hxx>
#include <BRepGProp_Face.hxx>
#include <BRepLib.hxx>
#include <BRepLib_CheckCurveOnSurface.hxx>
#include <BRepMesh_IncrementalMesh.hxx>
#include <BRepOffsetAPI_MakeThickSolid.hxx>
#include <BRepOffset_MakeOffset.hxx>
#include <BRepPrimAPI_MakeBox.hxx>
#include <BRepPrimAPI_MakeCone.hxx>
#include <BRepPrimAPI_MakeCylinder.hxx>
#include <BRepPrimAPI_MakeHalfSpace.hxx>
#include <BRepPrimAPI_MakePrism.hxx>
#include <BRepPrimAPI_MakeRevol.hxx>
#include <BRepPrimAPI_MakeSphere.hxx>
#include <BRepPrimAPI_MakeTorus.hxx>
#include <BRepTools.hxx>
#include <BRepTools_History.hxx>
#include <Bnd_Box.hxx>
#include <GeomAbs_Shape.hxx>
#include <GProp_GProps.hxx>
#include <IFSelect_ReturnStatus.hxx>
#include <IGESCAFControl_Reader.hxx>
#include <IGESControl_Controller.hxx>
#include <IGESControl_Writer.hxx>
#include <IGESData_GlobalSection.hxx>
#include <IGESData_IGESModel.hxx>
#include <IGESData_IGESEntity.hxx>
#include <Interface_Static.hxx>
#include <Message.hxx>
#include <Message_Messenger.hxx>
#include <Message_Printer.hxx>
#include <Message_ProgressIndicator.hxx>
#include <Message_ProgressRange.hxx>
#include <NCollection_IndexedDataMap.hxx>
#include <NCollection_List.hxx>
#include <Poly_Triangulation.hxx>
#include <Quantity_ColorRGBA.hxx>
#include <STEPCAFControl_Reader.hxx>
#include <STEPCAFControl_Writer.hxx>
#include <STEPConstruct_ExternRefs.hxx>
#include <ShapeFix_Shape.hxx>
#include <ShapeFix_Solid.hxx>
#include <ShapeUpgrade_UnifySameDomain.hxx>
#include <Standard.hxx>
#include <Standard_Failure.hxx>
#include <TCollection_ExtendedString.hxx>
#include <TCollection_HAsciiString.hxx>
#include <TColStd_SequenceOfAsciiString.hxx>
#include <TDataStd_Name.hxx>
#include <TDF_LabelSequence.hxx>
#include <TDocStd_Document.hxx>
#include <TopExp.hxx>
#include <TopExp_Explorer.hxx>
#include <TopLoc_Location.hxx>
#include <TopoDS_Compound.hxx>
#include <TopoDS_Iterator.hxx>
#include <TopTools_IndexedMapOfShape.hxx>
#include <TopTools_ListOfShape.hxx>
#include <TopTools_ShapeMapHasher.hxx>
#include <TopoDS.hxx>
#include <TopoDS_Edge.hxx>
#include <TopoDS_Face.hxx>
#include <TopoDS_Shape.hxx>
#include <TopoDS_Solid.hxx>
#include <TopoDS_Wire.hxx>
#include <XCAFDoc_ColorTool.hxx>
#include <XCAFDoc_DocumentTool.hxx>
#include <XCAFDoc_ShapeTool.hxx>
#include <gp_Ax1.hxx>
#include <gp_Ax2.hxx>
#include <gp_Cone.hxx>
#include <gp_Cylinder.hxx>
#include <gp_Dir.hxx>
#include <gp_Pln.hxx>
#include <gp_Pnt.hxx>
#include <gp_Sphere.hxx>
#include <gp_Torus.hxx>
#include <gp_Trsf.hxx>
#include <gp_Vec.hxx>
#include <gp_XYZ.hxx>

#endif

#include <algorithm>
#include <array>
#include <atomic>
#include <cctype>
#include <chrono>
#include <cmath>
#include <cstring>
#include <exception>
#include <filesystem>
#include <fstream>
#include <limits>
#include <locale>
#include <map>
#include <memory>
#include <mutex>
#include <numbers>
#include <optional>
#include <set>
#include <shared_mutex>
#include <sstream>
#include <stdexcept>
#include <streambuf>
#include <string>
#include <string_view>
#include <thread>
#include <type_traits>
#include <unordered_map>
#include <utility>
#include <vector>

namespace {

std::mutex g_step_io_mutex;
std::atomic<int32_t> g_active_occt_ops{0};
std::atomic<uint64_t> g_next_handle{1};

// Only the map is protected by a shard lock; modelling and I/O use copies of
// the records after releasing it. Helpers below are also used by the unity group.
template <typename Record>
class ShardedHandleRegistry {
public:
    uint64_t insert(Record record) {
        const uint64_t handle = g_next_handle.fetch_add(1, std::memory_order_relaxed);
        auto& shard = shard_for(handle);
        std::unique_lock lock(shard.mutex);
        shard.records.emplace(handle, std::move(record));
        return handle;
    }

    std::optional<Record> get(uint64_t handle) const {
        const auto& shard = shard_for(handle);
        std::shared_lock lock(shard.mutex);
        const auto it = shard.records.find(handle);
        if (it == shard.records.end()) return std::nullopt;
        return it->second;
    }

    void erase(uint64_t handle) {
        auto& shard = shard_for(handle);
        std::unique_lock lock(shard.mutex);
        auto removed = shard.records.extract(handle);
        lock.unlock(); // Drop the record (and possibly its B-Rep) outside the lock.
    }

    uint64_t count() const {
        uint64_t count = 0;
        for (const auto& shard : shards_) {
            std::shared_lock lock(shard.mutex);
            count += shard.records.size();
        }
        return count;
    }

private:
    static constexpr size_t kShardCount = 64;
    struct Shard {
        mutable std::shared_mutex mutex;
        std::unordered_map<uint64_t, Record> records;
    };

    static size_t shard_index(uint64_t handle) { return handle & (kShardCount - 1); }
    Shard& shard_for(uint64_t handle) { return shards_[shard_index(handle)]; }
    const Shard& shard_for(uint64_t handle) const { return shards_[shard_index(handle)]; }

    std::array<Shard, kShardCount> shards_;
};

thread_local OcctBridgeLastError g_last_error{};
thread_local OcctProgressCallback g_progress_cb = nullptr;
thread_local void* g_progress_user = nullptr;
thread_local OcctCancelCallback g_cancel_cb = nullptr;
thread_local void* g_cancel_user = nullptr;

void emit_progress_with(
    OcctProgressCallback cb,
    void* user_data,
    const char* stage,
    const char* detail,
    double fraction,
    int64_t current = 0,
    int64_t total = 0) noexcept {
    if (!cb) return;
    try {
        cb(stage ? stage : "", detail ? detail : "", fraction, current, total, user_data);
    } catch (...) {
        // Callbacks must never unwind across the C ABI boundary.
    }
}

void emit_bridge_progress(
    const char* stage,
    const char* detail,
    double fraction,
    int64_t current = 0,
    int64_t total = 0) noexcept {
    emit_progress_with(g_progress_cb, g_progress_user, stage, detail, fraction, current, total);
}

class ActiveOcctOpGuard {
public:
    ActiveOcctOpGuard() noexcept { g_active_occt_ops.fetch_add(1, std::memory_order_relaxed); }
    ~ActiveOcctOpGuard() noexcept { g_active_occt_ops.fetch_sub(1, std::memory_order_relaxed); }
    ActiveOcctOpGuard(const ActiveOcctOpGuard&) = delete;
    ActiveOcctOpGuard& operator=(const ActiveOcctOpGuard&) = delete;
};

bool should_run_occt_parallel() noexcept {
    const auto hw = static_cast<int32_t>(std::thread::hardware_concurrency());
    const int32_t max_threads = hw > 0 ? hw : 1;
    const int32_t active = g_active_occt_ops.load(std::memory_order_relaxed);
    return max_threads > 1 && active <= std::max<int32_t>(1, max_threads / 2);
}

void copy_utf8(char* out, size_t capacity, std::string_view text) noexcept {
    if (!out || capacity == 0) {
        return;
    }
    size_t count = std::min(text.size(), capacity - 1);
    if (count < text.size()) {
        while (count > 0 && (static_cast<unsigned char>(text[count]) & 0xc0) == 0x80) {
            --count;
        }
    }
    if (count != 0) {
        std::memcpy(out, text.data(), count);
    }
    out[count] = '\0';
}

class BridgeError {
public:
    explicit BridgeError(const char* operation) noexcept : operation_(operation) {
        g_last_error = {};
    }

    int32_t fail(int32_t status, std::string_view message) const noexcept {
        g_last_error.status_code = status;
        copy_utf8(g_last_error.operation, sizeof g_last_error.operation, operation_);
        copy_utf8(g_last_error.message, sizeof g_last_error.message, message);
        return status;
    }

    uint64_t no_handle(int32_t status, std::string_view message) const noexcept {
        fail(status, message);
        return 0;
    }

    uint64_t handle_result(uint64_t handle, std::string_view message) const noexcept {
        return handle != 0 ? handle : no_handle(-3, message);
    }

    // Call only from a catch handler. Some legacy functions distinguish OCCT
    // exceptions from other exceptions in their return codes.
    int32_t exception(int32_t status, [[maybe_unused]] int32_t occt_status) const noexcept {
        try {
            throw;
#if defined(AI_NATIVE_CAD_HAS_OCCT)
        } catch (const Standard_Failure& failure) {
            const char* message = failure.GetMessageString();
            return fail(occt_status, message && *message ? message : "OCCT raised an exception");
#endif
        } catch (const std::exception& failure) {
            return fail(status, failure.what());
        } catch (...) {
            return fail(status, "Unknown C++ exception");
        }
    }

    int32_t exception(int32_t status) const noexcept { return exception(status, status); }

    uint64_t handle_exception() const noexcept {
        exception(-3);
        return 0;
    }

private:
    const char* operation_;
};

bool valid_interference_args(double clearance, const OcctAssemblyInterference* out_pairs, int32_t max_pairs) {
    return std::isfinite(clearance) && clearance >= 0.0 && max_pairs >= 0 && (max_pairs == 0 || out_pairs);
}

bool is_valid_polygon_params(
    int plane_code,
    const double* xy_pairs,
    int point_count,
    double height,
    double* out_signed_area = nullptr) {
    if (plane_code < 0 || plane_code > 2) {
        return false;
    }
    if (!xy_pairs || point_count < 3) {
        return false;
    }
    if (!std::isfinite(height) || std::abs(height) <= 1.0e-9) {
        return false;
    }
    double double_area = 0.0;
    for (size_t i = 0, count = static_cast<size_t>(point_count); i < count; ++i) {
        const double x0 = xy_pairs[2 * i];
        const double y0 = xy_pairs[2 * i + 1];
        const size_t next = (i + 1) % count;
        const double x1 = xy_pairs[2 * next];
        const double y1 = xy_pairs[2 * next + 1];
        if (!std::isfinite(x0) || !std::isfinite(y0)) {
            return false;
        }
        double_area += (x0 * y1 - x1 * y0);
    }
    if (!std::isfinite(double_area) || std::abs(double_area) <= 1.0e-9) {
        return false;
    }
    if (out_signed_area) {
        *out_signed_area = 0.5 * double_area;
    }
    return true;
}

#if defined(AI_NATIVE_CAD_HAS_OCCT)

using BRepOffsetAPI_MakeThickSolidByJoin = BRepOffsetAPI_MakeThickSolid;

using BridgeClock = std::chrono::steady_clock;
using BridgeDeadline = BridgeClock::time_point;

void check_bridge_cancelled() {
    if (g_cancel_cb && g_cancel_cb(g_cancel_user) != 0) {
        throw std::runtime_error("operation cancelled");
    }
}

class BridgeProgressIndicator final : public Message_ProgressIndicator {
public:
    BridgeProgressIndicator(
        std::string stage,
        std::string detail,
        BridgeDeadline deadline = BridgeDeadline::max())
        : stage_(std::move(stage)),
          detail_(std::move(detail)),
          deadline_(deadline),
          cb_(g_progress_cb),
          user_data_(g_progress_user),
          cancel_cb_(g_cancel_cb),
          cancel_user_(g_cancel_user),
          last_emit_(BridgeClock::now() - std::chrono::milliseconds(200)) {}

    bool UserBreak() override {
        if (deadline_ != BridgeDeadline::max() && BridgeClock::now() >= deadline_) return true;
        if (cancelled_.load(std::memory_order_relaxed)) return true;
        if (!cancel_cb_ || cancel_cb_(cancel_user_) == 0) return false;
        cancelled_.store(true, std::memory_order_relaxed);
        return true;
    }

    void Show(const Message_ProgressScope&, const bool is_force) override {
        if (!cb_) return;
        const double pos = std::clamp(GetPosition(), 0.0, 1.0);
        const auto now = BridgeClock::now();
        std::lock_guard<std::mutex> lock(emit_mutex_);
        const bool delta_ok = (pos - last_pos_) >= 0.02;
        const bool time_ok = (now - last_emit_) >= std::chrono::milliseconds(120);
        if (!is_force && !delta_ok && !time_ok && pos < 1.0) {
            return;
        }
        last_pos_ = pos;
        last_emit_ = now;
        emit_progress_with(cb_, user_data_, stage_.c_str(), detail_.c_str(), pos);
    }

private:
    std::string stage_;
    std::string detail_;
    BridgeDeadline deadline_;
    OcctProgressCallback cb_;
    void* user_data_;
    OcctCancelCallback cancel_cb_;
    void* cancel_user_;
    std::atomic<bool> cancelled_{false};
    std::mutex emit_mutex_;
    double last_pos_ = -1.0;
    BridgeClock::time_point last_emit_;
};

// Keep the indicator handle alive for the entire synchronous OCCT operation
// because Message_ProgressRange holds non-owning pointers back to the indicator.
struct BridgeProgressGuard {
    Handle(BridgeProgressIndicator) indicator;

    BridgeProgressGuard(
        std::string stage,
        std::string detail,
        BridgeDeadline deadline = BridgeDeadline::max()) {
        if (g_progress_cb || g_cancel_cb || deadline != BridgeDeadline::max()) {
            indicator = new BridgeProgressIndicator(std::move(stage), std::move(detail), deadline);
        }
    }

    explicit BridgeProgressGuard(BridgeDeadline deadline)
        : BridgeProgressGuard("repair_solids", "", deadline) {}

    Message_ProgressRange start() const {
        return Message_ProgressIndicator::Start(indicator);
    }

    void check_cancelled() const {
        if (!indicator.IsNull() && indicator->UserBreak()) {
            throw std::runtime_error("operation cancelled");
        }
    }

    template <typename Operation>
    auto run(Operation operation) const {
        check_cancelled();
        try {
            if constexpr (std::is_void_v<std::invoke_result_t<Operation, Message_ProgressRange>>) {
                operation(start());
                check_cancelled();
            } else {
                auto result = operation(start());
                check_cancelled();
                return result;
            }
        } catch (...) {
            check_cancelled();
            throw;
        }
    }
};

// Shared by the modelling entry points in the CMake unity group.
template <typename Builder>
void build_with_bridge_progress(Builder& builder, const char* stage) {
    BridgeProgressGuard(stage, "").run([&](const Message_ProgressRange& range) {
        builder.Build(range);
    });
}

class ProgressIStreamBuf final : public std::streambuf {
public:
    ProgressIStreamBuf(std::filebuf& underlying, std::string stage, std::string detail, int64_t total_bytes)
        : underlying_(underlying),
          stage_(std::move(stage)),
          detail_(std::move(detail)),
          total_bytes_(std::max<int64_t>(total_bytes, 0)),
          buffer_(64 * 1024),
          last_emit_(BridgeClock::now() - std::chrono::milliseconds(200)) {}

protected:
    int_type underflow() override {
        if (gptr() < egptr()) {
            return traits_type::to_int_type(*gptr());
        }
        const std::streamsize n =
            underlying_.sgetn(buffer_.data(), static_cast<std::streamsize>(buffer_.size()));
        if (n <= 0) {
            setg(nullptr, nullptr, nullptr);
            return traits_type::eof();
        }
        setg(buffer_.data(), buffer_.data(), buffer_.data() + n);
        bytes_read_ += static_cast<int64_t>(n);
        maybe_emit(false);
        return traits_type::to_int_type(*gptr());
    }

    pos_type seekoff(off_type off, std::ios_base::seekdir way, std::ios_base::openmode which) override {
        if ((which & std::ios_base::in) == 0) {
            return pos_type(off_type(-1));
        }
        if (way == std::ios_base::cur && off == 0) {
            const auto buffered = static_cast<int64_t>(egptr() - gptr());
            return pos_type(static_cast<off_type>(bytes_read_ - buffered));
        }
        if (way == std::ios_base::cur) {
            off -= static_cast<off_type>(egptr() - gptr());
        }
        const pos_type pos = underlying_.pubseekoff(off, way, std::ios_base::in);
        if (pos == pos_type(off_type(-1))) {
            return pos;
        }
        setg(nullptr, nullptr, nullptr);
        bytes_read_ = static_cast<int64_t>(pos);
        return pos;
    }

    pos_type seekpos(pos_type sp, std::ios_base::openmode which) override {
        if ((which & std::ios_base::in) == 0) {
            return pos_type(off_type(-1));
        }
        const pos_type pos = underlying_.pubseekpos(sp, std::ios_base::in);
        if (pos == pos_type(off_type(-1))) {
            return pos;
        }
        setg(nullptr, nullptr, nullptr);
        bytes_read_ = static_cast<int64_t>(pos);
        return pos;
    }

private:
    void maybe_emit(bool force) {
        if (!g_progress_cb || total_bytes_ <= 0) return;
        const auto now = BridgeClock::now();
        const int64_t clamped = std::min(bytes_read_, total_bytes_);
        const double frac = static_cast<double>(clamped) / static_cast<double>(total_bytes_);
        if (!force && (now - last_emit_) < std::chrono::milliseconds(150) && (frac - last_frac_) < 0.02) {
            return;
        }
        last_emit_ = now;
        last_frac_ = frac;
        emit_bridge_progress(stage_.c_str(), detail_.c_str(), frac, clamped, total_bytes_);
    }

    std::filebuf& underlying_;
    std::string stage_;
    std::string detail_;
    int64_t total_bytes_ = 0;
    int64_t bytes_read_ = 0;
    double last_frac_ = -1.0;
    std::vector<char> buffer_;
    BridgeClock::time_point last_emit_;
};

std::string path_filename_utf8(const std::filesystem::path& path) {
    const auto u8 = path.filename().u8string();
    return std::string(reinterpret_cast<const char*>(u8.data()), u8.size());
}

constexpr double kDefaultLinearDeflection = 0.05;
constexpr double kDefaultAngularDeflection = 0.2;
constexpr double kDefaultSewingTolerance = 1.0e-3;

struct MeshOptions {
    double linear = kDefaultLinearDeflection;
    double angular = kDefaultAngularDeflection;
};

struct Component {
    OcctComponentDescriptor descriptor{};
    TopoDS_Shape local_shape;
    TopLoc_Location world;
    int32_t local_watertight = -1;
};

struct SolidInspectCache {
    std::mutex mutex;
    bool ready = false;
    std::vector<std::pair<OcctSolidDescriptor, TopoDS_Shape>> entries;
};

struct ShapeRecord {
    TopoDS_Shape shape;
    MeshOptions mesh_defaults;
    std::vector<Component> components;
    int32_t imported_watertight;
    std::shared_ptr<SolidInspectCache> solid_cache;
    std::shared_ptr<const std::string> face_history;
};

struct MeshSnapshot {
    uint64_t handle = 0;
    MeshOptions options;
    OcctTessellationCounts counts{};
    std::vector<OcctFaceDescriptor> faces;
    std::vector<double> positions;
    std::vector<double> normals;
    std::vector<uint32_t> indices;
};

ShardedHandleRegistry<ShapeRecord> g_shapes;
// The C ABI has no snapshot token. Pin one query per caller thread so another
// thread can request a different deflection without invalidating its buffers.
thread_local MeshSnapshot g_mesh_query;

uint64_t store_shape(TopoDS_Shape shape, MeshOptions mesh_defaults = {},
                     std::vector<Component> components = {}, int32_t imported_watertight = -1,
                     std::shared_ptr<const std::string> face_history = {}) {
    if (shape.IsNull()) {
        return 0;
    }
    ShapeRecord record{
        std::move(shape),
        mesh_defaults,
        std::move(components),
        imported_watertight,
        std::make_shared<SolidInspectCache>(),
        std::move(face_history),
    };
    return g_shapes.insert(std::move(record));
}

std::optional<ShapeRecord> get_record(uint64_t handle) {
    return g_shapes.get(handle);
}

bool get_shape(uint64_t handle, TopoDS_Shape& out) {
    const auto record = get_record(handle);
    if (!record) {
        return false;
    }
    out = record->shape;
    return true;
}

void free_shape_locked(uint64_t handle) {
    if (g_mesh_query.handle == handle) {
        g_mesh_query = {};
    }
    g_shapes.erase(handle);
}

int32_t count_subshapes(const TopoDS_Shape& shape, TopAbs_ShapeEnum kind) {
    TopTools_IndexedMapOfShape subshapes;
    TopExp::MapShapes(shape, kind, subshapes);
    return subshapes.Extent();
}

gp_Pnt map_plane_point(int plane_code, double u, double v, double offset) {
    switch (plane_code) {
        case 1: // XZ plane
            return gp_Pnt(u, offset, v);
        case 2: // YZ plane
            return gp_Pnt(offset, u, v);
        case 0: // XY plane
        default:
            return gp_Pnt(u, v, offset);
    }
}

gp_Vec map_plane_extrude_vec(int plane_code, double height) {
    switch (plane_code) {
        case 1: // XZ plane -> extrude along Y
            return gp_Vec(0.0, height, 0.0);
        case 2: // YZ plane -> extrude along X
            return gp_Vec(height, 0.0, 0.0);
        case 0: // XY plane -> extrude along Z
        default:
            return gp_Vec(0.0, 0.0, height);
    }
}

void copy_xyz(const gp_XYZ& xyz, double* out) {
    out[0] = xyz.X();
    out[1] = xyz.Y();
    out[2] = xyz.Z();
}

std::string lower_ascii(std::string_view text) {
    std::string result(text);
    std::transform(result.begin(), result.end(), result.begin(), [](unsigned char c) {
        return static_cast<char>(std::tolower(c));
    });
    return result;
}

std::filesystem::path utf8_path(const char* path) {
    return std::filesystem::path(reinterpret_cast<const char8_t*>(path));
}

std::string_view normalize_length_unit(std::string_view name) {
    const std::string unit = lower_ascii(name);
    if (unit == "mm" || unit == "millimetre" || unit == "millimeter") return "mm";
    if (unit == "cm" || unit == "centimetre" || unit == "centimeter") return "cm";
    if (unit == "m" || unit == "metre" || unit == "meter") return "m";
    if (unit == "km" || unit == "kilometre" || unit == "kilometer") return "km";
    if (unit == "in" || unit == "inch" || unit == "inches") return "in";
    if (unit == "ft" || unit == "foot" || unit == "feet") return "ft";
    if (unit == "mi" || unit == "mile") return "mi";
    if (unit == "um" || unit == "micron" || unit == "micrometre" || unit == "micrometer") return "um";
    if (unit == "mil" || unit == "thou") return "mil";
    if (unit == "uin" || unit == "microinch") return "uin";
    return "unknown";
}

std::string_view step_source_unit(STEPControl_Reader& reader) {
    TColStd_SequenceOfAsciiString length, angle, solid_angle;
    reader.FileUnits(length, angle, solid_angle);
    if (length.IsEmpty()) {
        return "unknown";
    }
    const auto first = normalize_length_unit(length.First().ToCString());
    for (int i = 2; i <= length.Length(); ++i) {
        if (normalize_length_unit(length.Value(i).ToCString()) != first) {
            return "unknown"; // Multiple source length units cannot be represented by one field.
        }
    }
    return first;
}

std::string_view iges_source_unit(IGESCAFControl_Reader& reader) {
    const auto model = reader.IGESModel();
    if (model.IsNull()) return "unknown";
    const auto& global = model->GlobalSection();
    switch (global.UnitFlag()) {
        case 1: return "in";
        case 2: return "mm";
        case 3: {
            const auto name = global.UnitName();
            return name.IsNull() ? "unknown" : normalize_length_unit(name->ToCString());
        }
        case 4: return "ft";
        case 5: return "mi";
        case 6: return "m";
        case 7: return "km";
        case 8: return "mil";
        case 9: return "um";
        case 10: return "cm";
        case 11: return "uin";
        default: return "unknown";
    }
}

bool has_iges_external_references(const Handle(IGESData_IGESModel)& model) {
    if (!model.IsNull()) {
        for (int i = 1; i <= model->NbEntities(); ++i) {
            const auto entity = model->Entity(i);
            if (entity.IsNull()) continue;
            const int type = entity->TypeNumber();
            // Reject the reference entities, their file index, and the file property.
            if (type == 416 || ((type == 402 || type == 406) && entity->FormNumber() == 12)) return true;
        }
    }
    return false;
}

class BridgeDiagnosticPrinter final : public Message_Printer {
    DEFINE_STANDARD_RTTI_INLINE(BridgeDiagnosticPrinter, Message_Printer)
public:
    BridgeDiagnosticPrinter() { SetTraceLevel(Message_Warning); }

    std::string summary() const {
        std::lock_guard<std::mutex> lock(mutex_);
        return summary_;
    }

protected:
    void send(const TCollection_AsciiString& theString,
              const Message_Gravity theGravity) const override {
        if (theGravity < Message_Warning || theString.IsEmpty()) {
            return;
        }
        std::string chunk(theString.ToCString());
        for (char& ch : chunk) {
            if (ch == '\r' || ch == '\n' || ch == '\t' ||
                static_cast<unsigned char>(ch) < 0x20u ||
                static_cast<unsigned char>(ch) == 0x7fu) {
                ch = ' ';
            }
        }
        while (!chunk.empty() && chunk.back() == ' ') {
            chunk.pop_back();
        }
        const auto first_non_space = chunk.find_first_not_of(' ');
        if (first_non_space == std::string::npos) {
            return;
        }
        if (first_non_space > 0) {
            chunk.erase(0, first_non_space);
        }
        std::lock_guard<std::mutex> lock(mutex_);
        constexpr size_t kMaxDiagBytes = 360;
        const size_t sep_len = summary_.empty() ? 0 : 2;
        if (summary_.size() + sep_len >= kMaxDiagBytes) {
            return;
        }
        const size_t avail = kMaxDiagBytes - summary_.size() - sep_len;
        size_t count = (std::min)(chunk.size(), avail);
        if (count < chunk.size()) {
            while (count > 0 && (static_cast<unsigned char>(chunk[count]) & 0xc0u) == 0x80u) {
                --count;
            }
        }
        if (count == 0) {
            return;
        }
        if (sep_len != 0) {
            summary_ += "; ";
        }
        summary_.append(chunk.data(), count);
    }

private:
    mutable std::mutex mutex_;
    mutable std::string summary_;
};

// Exchange translators write progress to OCCT's process-wide default messenger.
// Keep CLI stdout available for its own output while capturing bounded warnings/failures.
// This guard is scoped under g_step_io_mutex and restores the original printers.
class QuietExchangeTranslation {
public:
    QuietExchangeTranslation() : printer_(new BridgeDiagnosticPrinter()) {
        auto& printers = Message::DefaultMessenger()->ChangePrinters();
        std::swap(printers_, printers);
        printers.Append(printer_);
    }
    ~QuietExchangeTranslation() {
        std::swap(printers_, Message::DefaultMessenger()->ChangePrinters());
    }
    QuietExchangeTranslation(const QuietExchangeTranslation&) = delete;
    QuietExchangeTranslation& operator=(const QuietExchangeTranslation&) = delete;

    std::string diagnostic_summary() const {
        return printer_.IsNull() ? std::string{} : printer_->summary();
    }

    std::string format_failure(std::string_view base) const {
        const std::string detail = diagnostic_summary();
        if (detail.empty()) {
            return std::string(base);
        }
        std::string out(base);
        out += " [";
        out += detail;
        out += "]";
        return out;
    }

private:
    NCollection_Sequence<Handle(Message_Printer)> printers_;
    Handle(BridgeDiagnosticPrinter) printer_;
};

constexpr int32_t kCheckerSIFaceLimit = 256;

struct SolidStatus {
    int32_t open_shell_count = 0;
    bool has_solid = false;
    bool has_shell = false;
    bool all_closed_solids = true;

    void add_open_boundary() {
        if (open_shell_count == std::numeric_limits<int32_t>::max()) {
            throw std::overflow_error("Too many open shells or free faces");
        }
        ++open_shell_count;
    }
};

bool has_manifold_edges(const TopoDS_Shape& shape) {
    TopTools_IndexedMapOfShape edges;
    std::vector<int> uses;
    for (TopExp_Explorer exp(shape, TopAbs_EDGE); exp.More(); exp.Next()) {
        const auto edge = TopoDS::Edge(exp.Current());
        if ((edge.Orientation() != TopAbs_FORWARD && edge.Orientation() != TopAbs_REVERSED) ||
            BRep_Tool::Degenerated(edge)) {
            continue;
        }
        const auto index = static_cast<size_t>(edges.Add(edge)) - 1;
        if (index == uses.size()) uses.push_back(0);
        if (++uses[index] > 2) return false;
    }
    return std::all_of(uses.begin(), uses.end(), [](int count) { return count == 2; });
}

void inspect_topology(const TopoDS_Shape& shape, SolidStatus& status) {
    switch (shape.ShapeType()) {
        case TopAbs_COMPOUND:
        case TopAbs_COMPSOLID:
            for (TopoDS_Iterator it(shape); it.More(); it.Next()) {
                inspect_topology(it.Value(), status);
            }
            return;
        case TopAbs_SOLID: {
            status.has_solid = true;
            bool has_shell = false;
            for (TopExp_Explorer exp(shape, TopAbs_SHELL); exp.More(); exp.Next()) {
                has_shell = true;
                status.has_shell = true;
                const auto shell = TopoDS::Shell(exp.Current());
                BRepCheck_Shell check(shell);
                if (check.Closed() != BRepCheck_NoError) {
                    status.add_open_boundary();
                    status.all_closed_solids = false;
                } else if (!has_manifold_edges(shell)) {
                    status.all_closed_solids = false;
                }
            }
            status.all_closed_solids &= has_shell;
            return;
        }
        case TopAbs_SHELL: {
            status.has_shell = true;
            BRepCheck_Shell check(TopoDS::Shell(shape));
            if (check.Closed() != BRepCheck_NoError) {
                status.add_open_boundary();
            }
            break;
        }
        case TopAbs_FACE:
            status.add_open_boundary();
            break;
        default:
            break;
    }
    status.all_closed_solids = false;
}

bool is_watertight(const TopoDS_Shape& shape, int32_t* open_shell_count = nullptr) {
    SolidStatus status;
    inspect_topology(shape, status);
    if (open_shell_count) {
        *open_shell_count = status.open_shell_count;
    }
    return status.has_solid && status.all_closed_solids && BRepCheck_Analyzer(shape).IsValid();
}

std::optional<int32_t> checker_interference_pairs(const TopoDS_Shape& shape) {
    BOPAlgo_CheckerSI checker;
    TopTools_ListOfShape args;
    args.Append(shape);
    checker.SetArguments(args);
    checker.SetNonDestructive(Standard_True);
    checker.SetRunParallel(Standard_False);
    checker.Perform();
    if (checker.HasErrors()) return std::nullopt;
    return checker.DS().Interferences().Extent();
}

bool measure_brep_volume(const TopoDS_Shape& solid, double& volume) {
    GProp_GProps properties;
    BRepGProp::VolumeProperties(solid, properties, /*OnlyClosed=*/true,
                                /*SkipShared=*/false, /*UseTriangulation=*/false);
    volume = properties.Mass();
    return std::isfinite(volume) && volume >= 0.0;
}

double integrated_volume(const TopoDS_Shape& solid) {
    GProp_GProps properties;
    BRepGProp::VolumeProperties(solid, properties, 1.0e-10, true);
    return properties.Mass();
}

bool solid_has_self_intersection(const TopoDS_Shape& shape) {
    for (TopExp_Explorer exp(shape, TopAbs_SOLID); exp.More(); exp.Next()) {
        if (checker_interference_pairs(exp.Current()).value_or(0) > 0) return true;
    }
    return false;
}

std::optional<double> common_solid_volume(const TopoDS_Shape& a, const TopoDS_Shape& b) {
    TopTools_ListOfShape args, tools;
    args.Append(a);
    tools.Append(b);
    BRepAlgoAPI_Common common;
    common.SetArguments(args);
    common.SetTools(tools);
    common.SetUseOBB(Standard_True);
    common.SetNonDestructive(Standard_True);
    common.SetRunParallel(Standard_False);
    build_with_bridge_progress(common, "boolean_common");
    if (!common.IsDone() || common.HasErrors() || common.Shape().IsNull()) return std::nullopt;
    double volume;
    // With OnlyClosed enabled, touching faces and edges have no volume.
    if (!measure_brep_volume(common.Shape(), volume)) return std::nullopt;
    return volume;
}

bool has_positive_solid_overlap(const TopoDS_Shape& shape) {
    struct Body {
        TopoDS_Shape solid;
        Bnd_Box bounds;
    };
    std::vector<Body> bodies;
    for (TopExp_Explorer exp(shape, TopAbs_SOLID); exp.More(); exp.Next()) {
        const auto& solid = exp.Current();
        Bnd_Box bounds;
        BRepBndLib::Add(solid, bounds, Standard_False);
        for (const auto& other : bodies) {
            if (bounds.IsOut(other.bounds)) continue;
            if (common_solid_volume(solid, other.solid).value_or(0.0) > 0.0) return true;
        }
        bodies.push_back({solid, bounds});
    }
    return false;
}

bool has_brep_self_intersection(const TopoDS_Shape& shape) {
    if (checker_interference_pairs(shape).value_or(0) == 0) return false;
    if (shape.ShapeType() == TopAbs_SOLID) return true;
    // Contacts between distinct solids are legal when they share only a boundary.
    return solid_has_self_intersection(shape) || has_positive_solid_overlap(shape);
}

bool measure_cut_volume(const TopoDS_Shape& base, const TopoDS_Shape& tool, double& volume) {
    TopTools_ListOfShape arguments, tools;
    arguments.Append(base);
    tools.Append(tool);
    BRepAlgoAPI_Cut cut;
    cut.SetArguments(arguments);
    cut.SetTools(tools);
    cut.SetNonDestructive(Standard_True);
    cut.SetRunParallel(should_run_occt_parallel() ? Standard_True : Standard_False);
    build_with_bridge_progress(cut, "boolean_cut");
    if (!cut.IsDone() || cut.HasErrors() || cut.Shape().IsNull()) return false;

    const auto& result = cut.Shape();
    volume = 0.0;
    // Equal/contained solids can give a valid empty compound, not a solid.
    if (result.ShapeType() == TopAbs_COMPOUND && !TopoDS_Iterator(result).More()) return true;
    if (!is_watertight(result)) return false;

    TopTools_IndexedMapOfShape solids;
    TopExp::MapShapes(result, TopAbs_SOLID, solids);
    for (int index = 1; index <= solids.Extent(); ++index) {
        double mass;
        if (!measure_brep_volume(solids(index), mass) || mass <= 0.0) return false;
        volume += mass;
    }
    return std::isfinite(volume);
}

MeshOptions mesh_options(const OcctImportOptions* opts, MeshOptions defaults = {}) {
    if (opts) {
        const auto option = [](double value, double fallback) {
            if (!std::isfinite(value) || value < 0.0) {
                throw std::invalid_argument("Invalid mesh deflection");
            }
            return value == 0.0 ? fallback : value;
        };
        defaults.linear = option(opts->linear_deflection_mm, defaults.linear);
        defaults.angular = option(opts->angular_deflection_rad, defaults.angular);
    }
    return defaults;
}

TopoDS_Shape combine_shapes(const std::vector<TopoDS_Shape>& shapes) {
    if (shapes.empty()) return {};
    if (shapes.size() == 1) return shapes.front();
    BRep_Builder builder;
    TopoDS_Compound compound;
    builder.MakeCompound(compound);
    for (const auto& shape : shapes) builder.Add(compound, shape);
    return compound;
}

TopoDS_Shape promote_closed_shells(const TopoDS_Shape& shape) {
    if (shape.ShapeType() == TopAbs_COMPOUND) {
        std::vector<TopoDS_Shape> children;
        for (TopoDS_Iterator it(shape); it.More(); it.Next()) {
            children.push_back(promote_closed_shells(it.Value()));
        }
        return combine_shapes(children);
    }
    if (shape.ShapeType() == TopAbs_SHELL) {
        const auto shell = TopoDS::Shell(shape);
        if (BRepCheck_Shell(shell).Closed() == BRepCheck_NoError && has_manifold_edges(shell)) {
            BRep_Builder builder;
            TopoDS_Solid solid;
            builder.MakeSolid(solid);
            builder.Add(solid, shell);
            if (BRepLib::OrientClosedSolid(solid) && BRepCheck_Analyzer(solid).IsValid()) return solid;
            try {
                ShapeFix_Solid sfs(solid);
                sfs.Perform();
                const TopoDS_Shape fixed = sfs.Solid();
                if (!fixed.IsNull() && fixed.ShapeType() == TopAbs_SOLID) {
                    TopoDS_Solid fixed_solid = TopoDS::Solid(fixed);
                    BRepLib::OrientClosedSolid(fixed_solid);
                    if (BRepCheck_Analyzer(fixed_solid).IsValid()) return fixed_solid;
                }
            } catch (...) {
            }
        }
    }
    return shape; // Preserve unresolved topology so E505 and preview still work.
}

void partition_surfaces(const TopoDS_Shape& shape, std::vector<TopoDS_Shape>& surfaces,
                        std::vector<TopoDS_Shape>& other) {
    if (shape.ShapeType() == TopAbs_COMPOUND) {
        for (TopoDS_Iterator it(shape); it.More(); it.Next()) {
            partition_surfaces(it.Value(), surfaces, other);
        }
    } else if (shape.ShapeType() == TopAbs_FACE || shape.ShapeType() == TopAbs_SHELL) {
        surfaces.push_back(shape);
    } else {
        other.push_back(shape);
    }
}

TopoDS_Shape prepare_imported_shape(TopoDS_Shape shape, const OcctImportOptions* opts) {
    if (!opts || shape.IsNull()) return shape;
    if (opts->heal_geometry) {
        const double tol = opts->sewing_tol_mm == 0.0 ? kDefaultSewingTolerance : opts->sewing_tol_mm;
        if (!std::isfinite(tol) || tol <= 0.0) {
            throw std::invalid_argument("Invalid sewing tolerance");
        }
        // ShapeFix may update geometry/tolerances in place. Work on a copy so
        // independently placed XCAF occurrences cannot affect each other.
        ShapeFix_Shape fixer(BRepBuilderAPI_Copy(shape).Shape());
        fixer.SetPrecision(tol);
        fixer.SetMaxTolerance(tol);
        fixer.Perform();
        shape = fixer.Shape();
        if (shape.IsNull()) return shape;

        // Sewing returns faces/shells; do not feed already solid boundaries to it.
        std::vector<TopoDS_Shape> surfaces, other;
        partition_surfaces(shape, surfaces, other);
        if (!surfaces.empty()) {
            const TopoDS_Shape combined = combine_shapes(surfaces);
            TopoDS_Shape fallback_sewed;
            const TopoDS_Shape split = occt_repair::try_repair_shared_face_surfaces(
                combined, tol, nullptr, &fallback_sewed);
            if (!split.IsNull()) {
                other.push_back(split);
            } else if (!fallback_sewed.IsNull()) {
                other.push_back(promote_closed_shells(fallback_sewed));
            } else {
                BRepBuilderAPI_Sewing sewing(tol);
                sewing.SetLocalTolerancesMode(Standard_False);
                sewing.SetMaxTolerance(tol);
                for (const auto& surface : surfaces) sewing.Add(surface);
                sewing.Perform();
                const auto sewed = sewing.SewedShape();
                other.push_back(promote_closed_shells(sewed.IsNull() ? combined : sewed));
            }
            shape = combine_shapes(other);
        }
    }
    if (opts->unify_same_domain && !shape.IsNull()) {
        ShapeUpgrade_UnifySameDomain unify(shape, Standard_True, Standard_True);
        unify.Build();
        shape = unify.Shape();
    }
    return shape;
}

bool is_valid_utf8_bytes(std::string_view s, bool& has_multibyte) noexcept {
    has_multibyte = false;
    size_t i = 0;
    while (i < s.size()) {
        const unsigned char c = static_cast<unsigned char>(s[i]);
        if (c < 0x80) {
            ++i;
            continue;
        }
        has_multibyte = true;
        if ((c & 0xE0) == 0xC0) {
            if (i + 1 >= s.size() || (static_cast<unsigned char>(s[i + 1]) & 0xC0) != 0x80) return false;
            const uint32_t cp = ((c & 0x1Fu) << 6) | (static_cast<unsigned char>(s[i + 1]) & 0x3Fu);
            if (cp < 0x80) return false;
            i += 2;
        } else if ((c & 0xF0) == 0xE0) {
            if (i + 2 >= s.size() ||
                (static_cast<unsigned char>(s[i + 1]) & 0xC0) != 0x80 ||
                (static_cast<unsigned char>(s[i + 2]) & 0xC0) != 0x80) return false;
            const uint32_t cp = ((c & 0x0Fu) << 12) |
                ((static_cast<unsigned char>(s[i + 1]) & 0x3Fu) << 6) |
                (static_cast<unsigned char>(s[i + 2]) & 0x3Fu);
            if (cp < 0x800 || (cp >= 0xD800 && cp <= 0xDFFF)) return false;
            i += 3;
        } else if ((c & 0xF8) == 0xF0) {
            if (i + 3 >= s.size() ||
                (static_cast<unsigned char>(s[i + 1]) & 0xC0) != 0x80 ||
                (static_cast<unsigned char>(s[i + 2]) & 0xC0) != 0x80 ||
                (static_cast<unsigned char>(s[i + 3]) & 0xC0) != 0x80) return false;
            const uint32_t cp = ((c & 0x07u) << 18) |
                ((static_cast<unsigned char>(s[i + 1]) & 0x3Fu) << 12) |
                ((static_cast<unsigned char>(s[i + 2]) & 0x3Fu) << 6) |
                (static_cast<unsigned char>(s[i + 3]) & 0x3Fu);
            if (cp < 0x10000 || cp > 0x10FFFF) return false;
            i += 4;
        } else {
            return false;
        }
    }
    return true;
}

std::string label_name(const TDF_Label& label) {
    Handle(TDataStd_Name) name;
    if (!label.FindAttribute(TDataStd_Name::GetID(), name)) {
        return {};
    }
    const TCollection_ExtendedString& value = name->Get();
    const int len = value.Length();
    bool all_byte_range = true;
    bool has_high_byte = false;
    for (int i = 1; i <= len; ++i) {
        const Standard_ExtCharacter ch = value.Value(i);
        if (ch > 0x00FF) {
            all_byte_range = false;
            break;
        }
        if (ch >= 0x0080) {
            has_high_byte = true;
        }
    }
    if (all_byte_range && has_high_byte) {
        std::string raw;
        raw.reserve(static_cast<size_t>(len));
        for (int i = 1; i <= len; ++i) {
            raw.push_back(static_cast<char>(static_cast<unsigned char>(value.Value(i))));
        }
        bool has_multibyte = false;
        if (is_valid_utf8_bytes(raw, has_multibyte) && has_multibyte) {
            return raw;
        }
#ifdef _WIN32
        // SolidWorks IGES files written on Chinese Windows store GBK/CP936 bytes verbatim,
        // which OCCT widens as Latin-1 code points. Detect genuine GB2312/GBK sequences
        // without corrupting Western Latin-1 names such as "modèle".
        bool valid_gbk_stream = true;
        int gb2312_pairs = 0;
        int ascii_trail_pairs = 0;
        for (size_t i = 0; i < raw.size();) {
            const unsigned char b0 = static_cast<unsigned char>(raw[i]);
            if (b0 < 0x80) {
                ++i;
            } else if (b0 >= 0x81 && b0 <= 0xFE && i + 1 < raw.size()) {
                const unsigned char b1 = static_cast<unsigned char>(raw[i + 1]);
                if (b1 < 0x40 || b1 == 0x7F || b1 == 0xFF) {
                    valid_gbk_stream = false;
                    break;
                }
                if (b0 >= 0xA1 && b0 <= 0xF7 && b1 >= 0xA1 && b1 <= 0xFE) {
                    ++gb2312_pairs;
                } else if (b1 < 0x80) {
                    ++ascii_trail_pairs;
                }
                i += 2;
            } else {
                valid_gbk_stream = false;
                break;
            }
        }
        if (valid_gbk_stream && gb2312_pairs > 0 && gb2312_pairs >= ascii_trail_pairs) {
            const int wlen = MultiByteToWideChar(
                936, MB_ERR_INVALID_CHARS, raw.data(), static_cast<int>(raw.size()), nullptr, 0);
            if (wlen > 0) {
                std::wstring wide(static_cast<size_t>(wlen), L'\0');
                if (MultiByteToWideChar(
                        936, MB_ERR_INVALID_CHARS, raw.data(), static_cast<int>(raw.size()),
                        wide.data(), wlen) == wlen) {
                    const int u8len = WideCharToMultiByte(
                        CP_UTF8, 0, wide.data(), wlen, nullptr, 0, nullptr, nullptr);
                    if (u8len > 0) {
                        std::string converted(static_cast<size_t>(u8len), '\0');
                        if (WideCharToMultiByte(
                                CP_UTF8, 0, wide.data(), wlen,
                                converted.data(), u8len, nullptr, nullptr) == u8len) {
                            return converted;
                        }
                    }
                }
            }
        }
#endif
    }

    std::string utf8(static_cast<size_t>(value.LengthOfCString()) + 1, '\0');
    char* dest = utf8.data();
    utf8.resize(static_cast<size_t>(value.ToUTF8CString(dest)));
    return utf8;
}

struct PreparedProtoKey {
    const void* tshape = nullptr;
    int orientation = 0;
    bool operator<(const PreparedProtoKey& other) const noexcept {
        if (tshape != other.tshape) return tshape < other.tshape;
        return orientation < other.orientation;
    }
};

void reconcile_step_edge_tolerances(const TopoDS_Shape& solid) {
    if (BRepCheck_Analyzer(solid, true, false, true).IsValid() || !is_watertight(solid)) return;

    // STEP transfer can leave an edge at 1e-7 mm even when its reconstructed
    // pcurve is slightly farther from the 3D curve. Measure the actual deviation
    // and allow only submicron corrections. Curves and topology stay intact.
    constexpr double max_tolerance_mm = 1.0e-6;
    TopTools_IndexedMapOfShape edges;
    std::vector<double> tolerances;
    for (TopExp_Explorer faces(solid, TopAbs_FACE); faces.More(); faces.Next()) {
        const auto face = TopoDS::Face(faces.Current());
        for (TopExp_Explorer exp(face, TopAbs_EDGE); exp.More(); exp.Next()) {
            const auto edge = TopoDS::Edge(exp.Current());
            if (BRep_Tool::Degenerated(edge) || !BRep_Tool::SameParameter(edge)) continue;
            BRepLib_CheckCurveOnSurface check(edge, face);
            check.Perform();
            if (!check.IsDone()) continue;
            const double deviation = check.MaxDistance();
            if (deviation <= BRep_Tool::Tolerance(edge)) continue;
            const double tolerance = deviation * 1.001;
            if (!std::isfinite(tolerance) || tolerance > max_tolerance_mm) return;
            const auto index = static_cast<size_t>(edges.Add(edge) - 1);
            if (index == tolerances.size()) tolerances.push_back(tolerance);
            else tolerances[index] = std::max(tolerances[index], tolerance);
        }
    }
    if (tolerances.empty() || checker_interference_pairs(solid).value_or(-1) != 0) return;

    // Validate on a copy before updating the STEP-owned prototype shared by the
    // XCAF root and its occurrences. A failed check leaves the import untouched.
    BRepBuilderAPI_Copy copy(solid, Standard_False, Standard_False);
    BRep_Builder builder;
    for (int i = 1; i <= edges.Extent(); ++i) {
        builder.UpdateEdge(TopoDS::Edge(copy.ModifiedShape(edges(i))), tolerances[static_cast<size_t>(i - 1)]);
    }
    if (!BRepCheck_Analyzer(copy.Shape(), true, false, true).IsValid() ||
        checker_interference_pairs(copy.Shape()).value_or(-1) != 0) return;
    for (int i = 1; i <= edges.Extent(); ++i) {
        builder.UpdateEdge(TopoDS::Edge(edges(i)), tolerances[static_cast<size_t>(i - 1)]);
    }
}

void reconcile_step_solids(const TopoDS_Shape& shape) {
    std::set<PreparedProtoKey> checked_prototypes;
    for (TopExp_Explorer solids(shape, TopAbs_SOLID); solids.More(); solids.Next()) {
        const auto& solid = solids.Current();
        const PreparedProtoKey key{solid.TShape().get(), static_cast<int>(solid.Orientation())};
        if (checked_prototypes.insert(key).second) {
            try {
                reconcile_step_edge_tolerances(solid.Located(TopLoc_Location()));
            } catch (const Standard_Failure&) {
                // Keep the transferred geometry if tolerance verification fails.
            }
        }
    }
}

void add_component(std::vector<Component>& out, TopoDS_Shape shape,
                   const TopLoc_Location& world, std::string_view name) {
    if (shape.IsNull()) {
        return;
    }
    if (out.size() >= static_cast<size_t>(std::numeric_limits<int32_t>::max())) {
        throw std::overflow_error("Too many assembly components");
    }
    Component component;
    auto& descriptor = component.descriptor;
    const std::string id = "comp_" + std::to_string(out.size());
    copy_utf8(descriptor.component_id, sizeof descriptor.component_id, id);
    copy_utf8(descriptor.part_name, sizeof descriptor.part_name, name.empty() ? std::string_view(id) : name);
    const gp_Trsf& transform = world.Transformation();
    for (int column = 0; column < 4; ++column) {
        for (int row = 0; row < 3; ++row) {
            descriptor.transform_col_major[4 * column + row] = transform.Value(row + 1, column + 1);
        }
    }
    descriptor.transform_col_major[15] = 1.0;
    component.local_shape = std::move(shape);
    component.world = world;
    out.push_back(std::move(component));
}

void collect_components(const TDF_Label& label, const TopLoc_Location& parent,
                        const OcctImportOptions* opts, std::vector<Component>& out,
                        std::map<PreparedProtoKey, TopoDS_Shape>& prepared_cache,
                        unsigned depth = 0, const std::string& instance_name = {}) {
    if (depth >= 256) {
        throw std::runtime_error("Assembly hierarchy is too deep or cyclic");
    }
    TDF_Label referred;
    if (XCAFDoc_ShapeTool::GetReferredShape(label, referred)) {
        collect_components(referred, parent * XCAFDoc_ShapeTool::GetLocation(label),
                           opts, out, prepared_cache, depth + 1, label_name(label));
        return;
    }
    const TopoDS_Shape shape = XCAFDoc_ShapeTool::GetShape(label);
    if (shape.IsNull()) {
        return;
    }
    const TopLoc_Location world = parent * shape.Location();
    TDF_LabelSequence children;
    if (XCAFDoc_ShapeTool::GetComponents(label, children)) {
        for (int i = 1; i <= children.Length(); ++i) {
            collect_components(children.Value(i), world, opts, out, prepared_cache, depth + 1);
        }
        return;
    }
    const std::string name = label_name(label);
    const TopoDS_Shape local_raw = shape.Located(TopLoc_Location());
    TopoDS_Shape local_prepared = local_raw;
    if (opts && (opts->heal_geometry || opts->unify_same_domain)) {
        const PreparedProtoKey key{
            local_raw.TShape().get(),
            static_cast<int>(local_raw.Orientation())
        };
        auto it = prepared_cache.find(key);
        if (it == prepared_cache.end()) {
            it = prepared_cache.emplace(key, prepare_imported_shape(local_raw, opts)).first;
        }
        local_prepared = it->second;
    }
    // XCAF uses "=>[<definition label>]" as the automatic name of an unnamed reference.
    const bool named_instance = !instance_name.empty() &&
        !(instance_name.starts_with("=>[") && instance_name.ends_with(']'));
    add_component(out, std::move(local_prepared), world, named_instance ? instance_name : name);
}

TopoDS_Shape xde_root(const Handle(TDocStd_Document)& doc, const OcctImportOptions* opts,
                      std::vector<Component>& components) {
    const auto tool = XCAFDoc_DocumentTool::ShapeTool(doc->Main());
    TDF_LabelSequence roots;
    tool->GetFreeShapes(roots);
    // Surface-mode exchange files can expose every face/shell as a bare free XCAF root.
    // Sew bare FACE/SHELL roots together, while preserving named/compound IGES subfigure
    // parts (TopAbs_COMPOUND) as independent assembly components with prototype sharing.
    std::vector<int> loose_indices;
    std::vector<TopoDS_Shape> loose_roots;
    if (opts && opts->heal_geometry) {
        for (int i = 1; i <= roots.Length(); ++i) {
            const auto& label = roots.Value(i);
            if (XCAFDoc_ShapeTool::IsAssembly(label) || XCAFDoc_ShapeTool::IsReference(label)) continue;
            const auto shape = XCAFDoc_ShapeTool::GetShape(label);
            if (shape.IsNull()) continue;
            const auto st = shape.ShapeType();
            if (st == TopAbs_FACE || st == TopAbs_SHELL) {
                loose_indices.push_back(i);
                loose_roots.push_back(shape);
            }
        }
    }
    std::map<PreparedProtoKey, TopoDS_Shape> prepared_cache;
    for (int i = 1; i <= roots.Length(); ++i) {
        if (loose_indices.size() > 1 && std::binary_search(loose_indices.begin(), loose_indices.end(), i)) {
            if (i == loose_indices.front()) {
                add_component(components, prepare_imported_shape(combine_shapes(loose_roots), opts),
                              TopLoc_Location(), "");
            }
        } else {
            collect_components(roots.Value(i), TopLoc_Location(), opts, components, prepared_cache);
        }
    }
    if (components.empty()) {
        return {};
    }
    TopoDS_Compound compound;
    if (!opts || (!opts->heal_geometry && !opts->unify_same_domain)) {
        if (roots.Length() == 1) {
            return XCAFDoc_ShapeTool::GetShape(roots.First());
        }
        BRep_Builder builder;
        builder.MakeCompound(compound);
        for (int i = 1; i <= roots.Length(); ++i) {
            const auto root_shape = XCAFDoc_ShapeTool::GetShape(roots.Value(i));
            if (!root_shape.IsNull()) builder.Add(compound, root_shape);
        }
        return compound;
    }
    // Reassemble processed local geometry using each occurrence's same pose.
    BRep_Builder builder;
    builder.MakeCompound(compound);
    for (const auto& component : components) {
        builder.Add(compound, component.local_shape.Moved(component.world, Standard_False));
    }
    return compound;
}

void append_triangulation(const TopoDS_Face& face, const BRepAdaptor_Surface& surface,
                          OcctFaceDescriptor& descriptor, MeshSnapshot& out) {
    TopLoc_Location location;
    const auto tri = BRep_Tool::Triangulation(face, location);
    if (tri.IsNull()) {
        return;
    }
    const uint64_t vertices = static_cast<uint64_t>(tri->NbNodes());
    const uint64_t indices = 3ULL * static_cast<uint64_t>(tri->NbTriangles());
    if (vertices + out.counts.total_vertices > std::numeric_limits<uint32_t>::max() ||
        vertices + out.counts.total_vertices > out.positions.max_size() / 3 ||
        indices + out.counts.total_indices > std::numeric_limits<uint32_t>::max()) {
        throw std::overflow_error("Tessellation exceeds buffer index range");
    }
    const auto& transform = location.Transformation();
    const size_t position_offset = out.positions.size();
    out.positions.resize(position_offset + 3 * static_cast<size_t>(vertices));
    out.normals.resize(out.positions.size());
    for (uint32_t i = 0; i < vertices; ++i) {
        const gp_Pnt p = tri->Node(static_cast<int>(i + 1)).Transformed(transform);
        copy_xyz(p.XYZ(), out.positions.data() + position_offset + 3 * static_cast<size_t>(i));
    }

    std::vector<gp_Vec> fallback_normals(static_cast<size_t>(vertices));
    const bool reversed = face.Orientation() == TopAbs_REVERSED;
    const auto point = [&](uint32_t i) {
        const double* xyz = out.positions.data() + position_offset + 3 * static_cast<size_t>(i);
        return gp_Pnt(xyz[0], xyz[1], xyz[2]);
    };
    for (uint64_t i = 0; i < indices / 3; ++i) {
        int a, b, c;
        tri->Triangle(static_cast<int>(i + 1)).Get(a, b, c);
        if (a <= 0 || b <= 0 || c <= 0 || a > tri->NbNodes() || b > tri->NbNodes() || c > tri->NbNodes()) {
            throw std::runtime_error("Invalid tessellation index");
        }
        if (reversed) std::swap(b, c);
        const auto ia = static_cast<uint32_t>(a - 1);
        const auto ib = static_cast<uint32_t>(b - 1);
        const auto ic = static_cast<uint32_t>(c - 1);
        out.indices.insert(out.indices.end(), {ia, ib, ic});
        const gp_Pnt origin = point(ia);
        const gp_Vec normal = gp_Vec(origin, point(ib)).Crossed(gp_Vec(origin, point(ic)));
        fallback_normals[ia] += normal;
        fallback_normals[ib] += normal;
        fallback_normals[ic] += normal;
    }
    // Prefer exact support normals, using the oriented triangle fan at singularities.
    for (uint32_t i = 0; i < vertices; ++i) {
        gp_Vec normal;
        if (descriptor.surface_kind == 0) {
            normal = gp_Vec(descriptor.normal_or_axis[0], descriptor.normal_or_axis[1], descriptor.normal_or_axis[2]);
        } else if (tri->HasUVNodes()) {
            try {
                const auto uv = tri->UVNode(static_cast<int>(i + 1));
                gp_Pnt p;
                gp_Vec du, dv;
                surface.D1(uv.X(), uv.Y(), p, du, dv);
                normal = du.Crossed(dv);
                if (reversed) normal.Reverse();
            } catch (const Standard_Failure&) {
                // Some surfaces cannot give derivatives at a UV node (e.g. a knot).
            }
        }
        double magnitude = normal.Magnitude();
        if (!std::isfinite(magnitude) || magnitude <= 1.0e-15) {
            normal = fallback_normals[i];
            magnitude = normal.Magnitude();
        }
        if (std::isfinite(magnitude) && magnitude > 0.0) {
            copy_xyz(normal.XYZ() / magnitude,
                     out.normals.data() + position_offset + 3 * static_cast<size_t>(i));
        }
    }
    descriptor.tri_vertex_count = static_cast<uint32_t>(vertices);
    descriptor.tri_index_count = static_cast<uint32_t>(indices);
    out.counts.total_vertices += descriptor.tri_vertex_count;
    out.counts.total_indices += descriptor.tri_index_count;
}

MeshSnapshot make_mesh(uint64_t handle, const TopoDS_Shape& shape, MeshOptions opts) {
    MeshSnapshot out;
    out.handle = handle;
    out.options = opts;
    if (!TopExp_Explorer(shape, TopAbs_FACE).More()) {
        return out;
    }
    // Copy topology, not its triangulation: meshing writes to faces and edges.
    BRepBuilderAPI_Copy copy(shape, Standard_True, Standard_False);
    const TopoDS_Shape& scratch = copy.Shape();
    // Copy may keep existing tessellation when a face has no support surface.
    BRepTools::Clean(scratch);
    const Standard_Boolean mesh_parallel =
        should_run_occt_parallel() ? Standard_True : Standard_False;
    BRepMesh_IncrementalMesh mesh(scratch, opts.linear, Standard_False, opts.angular, mesh_parallel);
    if (!mesh.IsDone()) {
        throw std::runtime_error("OCCT meshing failed");
    }
    TopTools_IndexedMapOfShape faces;
    TopExp::MapShapes(scratch, TopAbs_FACE, faces);
    out.faces.reserve(faces.Extent());
    for (int i = 0; i < faces.Extent(); ++i) {
        const TopoDS_Face face = TopoDS::Face(faces(i + 1));
        TopLoc_Location support_location;
        if (BRep_Tool::Surface(face, support_location).IsNull()) {
            throw std::runtime_error("B-Rep face has no geometric support surface");
        }
        const BRepAdaptor_Surface surface(face);
        OcctFaceDescriptor descriptor{};
        descriptor.face_index = out.counts.face_count++;
        descriptor.tri_vertex_offset = out.counts.total_vertices;
        descriptor.tri_index_offset = out.counts.total_indices;
        occt_topology::describe_face(face, surface, descriptor);
        append_triangulation(face, surface, descriptor, out);
        out.faces.push_back(descriptor);
    }
    return out;
}

// The first direct-edit slice accepts a periodic wall with two complete circular
// rims, each an inner wire of a distinct perpendicular exterior planar face.
constexpr double kHoleLengthTol = 1.0e-6;
constexpr double kHoleAngleTol = 1.0e-7;

struct ThroughHole {
    gp_Ax2 axis;
    double height = 0.0;
    double radius = 0.0;
    int caps[2]{};
    TopoDS_Edge rims[2];
};

TopoDS_Shape single_solid(TopoDS_Shape shape) {
    while (!shape.IsNull() && shape.ShapeType() == TopAbs_COMPOUND) {
        TopoDS_Iterator it(shape);
        if (!it.More()) return {};
        const auto child = it.Value();
        it.Next();
        if (it.More()) return {};
        shape = child;
    }
    return !shape.IsNull() && shape.ShapeType() == TopAbs_SOLID ? shape : TopoDS_Shape{};
}

bool read_through_hole(const TopTools_IndexedMapOfShape& faces, int wall_index, ThroughHole& hole) {
    const auto wall = TopoDS::Face(faces(wall_index));
    const BRepAdaptor_Surface surface(wall);
    if (surface.GetType() != GeomAbs_Cylinder ||
        std::abs(surface.LastUParameter() - surface.FirstUParameter() - 2.0 * std::numbers::pi) > kHoleAngleTol ||
        (wall.Orientation() != TopAbs_FORWARD && wall.Orientation() != TopAbs_REVERSED)) return false;
    const auto cylinder = surface.Cylinder();
    const auto axis = cylinder.Axis();
    const auto dir = axis.Direction();
    gp_Pnt mid;
    gp_Vec du, dv;
    surface.D1((surface.FirstUParameter() + surface.LastUParameter()) / 2.0,
               (surface.FirstVParameter() + surface.LastVParameter()) / 2.0, mid, du, dv);
    const auto radial = gp_Vec(axis.Location(), mid);
    const double radial_dot = du.Crossed(dv).Dot(radial);
    if (wall.Orientation() == TopAbs_REVERSED ? radial_dot <= 0.0 : radial_dot >= 0.0) return false;

    TopTools_IndexedMapOfShape wall_edges;
    TopExp::MapShapes(wall, TopAbs_EDGE, wall_edges);
    if (wall_edges.Extent() != 3) return false;
    double axial[2]{};
    int rim_count = 0, seam_count = 0;
    for (int i = 1; i <= wall_edges.Extent(); ++i) {
        const auto edge = TopoDS::Edge(wall_edges(i));
        const BRepAdaptor_Curve curve(edge);
        if (BRep_Tool::IsClosed(edge, wall)) {
            if (curve.GetType() != GeomAbs_Line ||
                !curve.Line().Direction().IsParallel(dir, kHoleAngleTol)) return false;
            ++seam_count;
            continue;
        }
        if (rim_count == 2 || curve.GetType() != GeomAbs_Circle || !BRep_Tool::IsClosed(edge) ||
            std::abs(curve.LastParameter() - curve.FirstParameter() - 2.0 * std::numbers::pi) > kHoleAngleTol) return false;
        const auto ring = curve.Circle();
        const auto shift = gp_Vec(axis.Location(), ring.Location());
        const double t = shift.Dot(gp_Vec(dir));
        if (shift.Crossed(gp_Vec(dir)).Magnitude() > kHoleLengthTol ||
            std::abs(ring.Radius() - cylinder.Radius()) > kHoleLengthTol ||
            !ring.Axis().Direction().IsParallel(dir, kHoleAngleTol)) return false;
        int cap_index = 0;
        for (int f = 1; f <= faces.Extent(); ++f) {
            if (f == wall_index) continue;
            const auto cap = TopoDS::Face(faces(f));
            TopTools_IndexedMapOfShape cap_edges;
            TopExp::MapShapes(cap, TopAbs_EDGE, cap_edges);
            if (!cap_edges.Contains(edge)) continue;
            if (cap_index != 0) return false;
            const BRepAdaptor_Surface support(cap);
            if (support.GetType() != GeomAbs_Plane) return false;
            auto normal = support.Plane().Axis().Direction();
            if (cap.Orientation() == TopAbs_REVERSED) normal.Reverse();
            const double along = normal.Dot(dir);
            if (!normal.IsParallel(dir, kHoleAngleTol)) return false;
            const auto outer = BRepTools::OuterWire(cap);
            bool inner_circle = false;
            for (TopoDS_Iterator it(cap); it.More(); it.Next()) {
                const auto& wire = it.Value();
                if (wire.ShapeType() != TopAbs_WIRE || wire.IsSame(outer)) continue;
                TopoDS_Iterator edges(wire);
                if (edges.More() && edges.Value().IsSame(edge)) {
                    edges.Next();
                    if (!edges.More()) inner_circle = true;
                }
            }
            if (!inner_circle) return false;
            // Keep the opening side for the low/high orientation check below.
            cap_index = along > 0.0 ? f : -f;
        }
        if (cap_index == 0) return false;
        axial[rim_count] = t;
        hole.rims[rim_count] = edge;
        hole.caps[rim_count++] = cap_index;
    }
    if (rim_count != 2 || seam_count != 1) return false;
    if (axial[0] > axial[1]) {
        std::swap(axial[0], axial[1]);
        std::swap(hole.caps[0], hole.caps[1]);
        std::swap(hole.rims[0], hole.rims[1]);
    }
    if (hole.caps[0] >= 0 || hole.caps[1] <= 0 || -hole.caps[0] == hole.caps[1]) return false;
    hole.caps[0] = -hole.caps[0];
    hole.axis = gp_Ax2(axis.Location().Translated(gp_Vec(dir) * axial[0]), dir,
                      cylinder.Position().XDirection());
    hole.height = axial[1] - axial[0];
    hole.radius = cylinder.Radius();
    return hole.height > kHoleLengthTol && hole.radius > kHoleLengthTol;
}

template <typename Operation>
void set_binary_shape_arguments(Operation& op, const TopoDS_Shape& base, const TopoDS_Shape& tool) {
    TopTools_ListOfShape arguments, tools;
    arguments.Append(base);
    tools.Append(tool);
    op.SetArguments(arguments);
    op.SetTools(tools);
}

template <typename Operation>
void run_shape_operation(Operation& op, const TopoDS_Shape& base, const TopoDS_Shape& tool,
                         const char* stage) {
    set_binary_shape_arguments(op, base, tool);
    op.SetNonDestructive(Standard_True);
    op.SetRunParallel(should_run_occt_parallel() ? Standard_True : Standard_False);
    build_with_bridge_progress(op, stage);
}

bool finite_xyz(const double* xyz) {
    return xyz && std::all_of(xyz, xyz + 3, [](double value) { return std::isfinite(value); });
}

// Scale first so small and large finite directions can both be normalized.
std::optional<gp_Dir> unit_xyz(const double* xyz) {
    if (!finite_xyz(xyz)) return std::nullopt;
    const double scale = std::max({std::abs(xyz[0]), std::abs(xyz[1]), std::abs(xyz[2])});
    if (scale == 0.0) return std::nullopt;
    return gp_Dir(xyz[0] / scale, xyz[1] / scale, xyz[2] / scale);
}

const char* rigid_transform_from_matrix(const double* m, gp_Trsf& transform) {
    if (!m || !std::all_of(m, m + 16, [](double x) { return std::isfinite(x); })) {
        return "Transform matrix must contain 16 finite values";
    }
    constexpr double tolerance = 1.0e-8;
    if (std::abs(m[3]) > tolerance || std::abs(m[7]) > tolerance ||
        std::abs(m[11]) > tolerance || std::abs(m[15] - 1.0) > tolerance) {
        return "Transform matrix must be affine";
    }
    // Only rigid transforms (including reflections); never silently orthogonalize a scale/shear.
    for (int a = 0; a < 3; ++a) {
        for (int b = a; b < 3; ++b) {
            const double dot = m[4 * a] * m[4 * b] + m[4 * a + 1] * m[4 * b + 1] +
                               m[4 * a + 2] * m[4 * b + 2];
            if (!std::isfinite(dot) || std::abs(dot - (a == b ? 1.0 : 0.0)) > tolerance) return "Transform matrix must be rigid";
        }
    }
    transform.SetValues(m[0], m[4], m[8], m[12], m[1], m[5], m[9], m[13], m[2], m[6], m[10], m[14]);
    // Remove residual numerical scale from rotations accepted to tolerance.
    if (std::abs(transform.ScaleFactor()) != 1.0) {
        transform.SetScaleFactor(transform.IsNegative() ? -1.0 : 1.0);
    }
    return nullptr;
}

bool matches_through_hole(const ThroughHole& actual, const ThroughHole& expected,
                          double radius, const int (&caps)[2]) {
    const auto end = expected.axis.Location().Translated(gp_Vec(expected.axis.Direction()) * expected.height);
    const bool same_direction = actual.axis.Direction().Dot(expected.axis.Direction()) > 0.0;
    return std::abs(actual.radius - radius) <= kHoleLengthTol &&
           std::abs(actual.height - expected.height) <= kHoleLengthTol &&
           actual.axis.Direction().IsParallel(expected.axis.Direction(), kHoleAngleTol) &&
           actual.caps[0] == caps[same_direction ? 0 : 1] &&
           actual.caps[1] == caps[same_direction ? 1 : 0] &&
           actual.axis.Location().Distance(same_direction ? expected.axis.Location() : end) <= kHoleLengthTol;
}

// Map result faces back to the operand. Only the two opening faces may be
// replaced by history; all other surviving faces must retain their identity.
int map_hole_faces(const TopTools_IndexedMapOfShape& original,
                   const TopTools_IndexedMapOfShape& updated, int removed_wall,
                   const int (&caps)[2], BRepAlgoAPI_BooleanOperation* history,
                   std::vector<int32_t>& sources, int (&updated_caps)[2]) {
    for (int i = 1; i <= original.Extent(); ++i) {
        if (i == removed_wall) continue;
        int j = updated.FindIndex(original(i));
        const bool cap = i == caps[0] || i == caps[1];
        if (history && cap && j == 0) {
            const auto& modified = history->Modified(original(i));
            if (modified.Extent() == 1) j = updated.FindIndex(modified.First());
        }
        if (j == 0 || sources[j - 1] != -1 || (!cap && !updated(j).IsEqual(original(i)))) return -1;
        sources[j - 1] = i - 1;
        if (cap) updated_caps[i == caps[0] ? 0 : 1] = j;
    }
    const auto unmapped = std::find(sources.begin(), sources.end(), -1);
    if (unmapped == sources.end()) return 0;
    if (std::find(unmapped + 1, sources.end(), -1) != sources.end()) return -1;
    return static_cast<int>(unmapped - sources.begin()) + 1;
}

bool cap_without_rim_matches(const TopoDS_Shape& open, const TopoDS_Edge& rim,
                             const TopoDS_Shape& filled) {
    TopTools_IndexedMapOfShape open_edges, filled_edges;
    TopExp::MapShapes(open, TopAbs_EDGE, open_edges);
    TopExp::MapShapes(filled, TopAbs_EDGE, filled_edges);
    if (!open_edges.Contains(rim) || filled_edges.Contains(rim) ||
        open_edges.Extent() != filled_edges.Extent() + 1) return false;
    for (int i = 1; i <= filled_edges.Extent(); ++i) {
        if (!open_edges.Contains(filled_edges(i))) return false;
    }
    return true;
}

bool hole_volume_delta_matches(double larger, double smaller, double expected) {
    return std::isfinite(expected) &&
           std::abs(larger - smaller - expected) <= std::max(1.0e-6, 1.0e-7 * std::abs(expected));
}

bool cutter_clears_other_boundaries(const TopoDS_Shape& cutter, const TopTools_IndexedMapOfShape& faces,
                                    const int (&caps)[2]) {
    BRep_Builder builder;
    TopoDS_Compound boundaries;
    builder.MakeCompound(boundaries);
    for (int i = 1; i <= faces.Extent(); ++i) {
        if (i == caps[0] || i == caps[1]) {
            for (TopoDS_Iterator it(faces(i)); it.More(); it.Next()) builder.Add(boundaries, it.Value());
        } else {
            builder.Add(boundaries, faces(i));
        }
    }
    BRepExtrema_DistShapeShape distance(cutter, boundaries);
    return distance.IsDone() && !distance.InnerSolution() && distance.Value() > kHoleLengthTol;
}

int32_t boolean_failure(const BridgeError& error, const BRepAlgoAPI_BuilderAlgo& boolean,
                        const char* fallback) {
    if (boolean.HasErrors()) {
        std::ostringstream report;
        boolean.DumpErrors(report);
        const std::string text = std::move(report).str();
        if (!text.empty()) return error.fail(-3, text);
    }
    return error.fail(-3, fallback);
}

int32_t relocate_through_hole(const BridgeError& error, uint64_t handle, int32_t face_index, const double* offset,
                              int32_t capacity, int32_t* out_sources, uint64_t* out_handle) {
    if (face_index < 0 || !out_sources || !out_handle) return error.fail(-1, "Invalid face index or missing output buffer");
    const bool move = offset != nullptr;
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-1, "Invalid shape handle");
        const auto base = single_solid(record->shape);
        if (base.IsNull() || !is_watertight(base)) return error.fail(-2, "Expected a single watertight solid");
        TopTools_IndexedMapOfShape original;
        TopExp::MapShapes(base, TopAbs_FACE, original);
        const int count = original.Extent();
        if (face_index >= count || capacity != count - (move ? 0 : 1)) return error.fail(-1, "Invalid face index or capacity");
        const int wall = face_index + 1;
        ThroughHole hole;
        if (!read_through_hole(original, wall, hole)) return error.fail(-2, "Face is not the wall of a supported through hole");

        ThroughHole target = hole;
        if (move) {
            gp_Vec shift(offset[0], offset[1], offset[2]);
            const gp_Vec direction(hole.axis.Direction());
            const double axial = shift.Dot(direction);
            const double length = std::hypot(offset[0], offset[1], offset[2]);
            if (!std::isfinite(length) || !std::isfinite(axial)) return error.fail(-3, "Hole offset is not finite");
            if (std::abs(axial) > std::min(kHoleLengthTol, kHoleAngleTol * length)) return error.fail(-5, "Hole offset must be perpendicular to its axis");
            if (length == 0.0) {
                const uint64_t result = store_shape(base, record->mesh_defaults);
                if (result == 0) return error.fail(-3, "Could not store hole result");
                for (int i = 0; i < count; ++i) out_sources[i] = i;
                *out_handle = result;
                return OCCT_OK;
            }
            if (length <= kHoleLengthTol) return error.fail(-3, "Hole offset is below geometric tolerance");
            // Discard only axial floating-point noise so the openings stay coplanar.
            target.axis.Translate(shift - direction * axial);
        }

        // Fill the exact space bounded by the wall and its two rims. Merge
        // the planar disks into their opening faces, then check the untouched perimeter.
        const auto old_cylinder = BRepPrimAPI_MakeCylinder(hole.axis, hole.radius, hole.height).Shape();
        BRepAlgoAPI_Fuse fuse;
        run_shape_operation(fuse, base, old_cylinder, "boolean_fuse");
        if (!fuse.IsDone() || fuse.HasErrors()) {
            return boolean_failure(error, fuse, "OCCT could not fill the through hole");
        }
        fuse.SimplifyResult(false, true);
        if (fuse.HasErrors()) {
            return boolean_failure(error, fuse, "OCCT could not simplify the filled solid");
        }
        const auto filled = single_solid(fuse.Shape());
        if (filled.IsNull() || !is_watertight(filled)) return error.fail(-3, "Filled hole did not produce a watertight solid");
        double base_volume, filled_volume;
        const double hole_volume = std::numbers::pi * hole.radius * hole.radius * hole.height;
        if (!measure_brep_volume(base, base_volume) || !measure_brep_volume(filled, filled_volume) ||
            !hole_volume_delta_matches(filled_volume, base_volume, hole_volume)) return error.fail(-3, "Filled hole changed the volume unexpectedly");

        TopTools_IndexedMapOfShape filled_faces;
        TopExp::MapShapes(filled, TopAbs_FACE, filled_faces);
        if (filled_faces.Extent() != count - 1) return error.fail(-3, "Filled hole changed the face count unexpectedly");
        std::vector<int32_t> sources(count - 1, -1);
        int filled_caps[2]{};
        if (map_hole_faces(original, filled_faces, wall, hole.caps, &fuse, sources, filled_caps) != 0) return error.fail(-3, "Could not map the remaining faces");
        for (int i = 0; i < 2; ++i) {
            if (!cap_without_rim_matches(original(hole.caps[i]), hole.rims[i], filled_faces(filled_caps[i]))) return error.fail(-3, "Filled hole changed a cap boundary");
        }

        TopoDS_Shape result = filled;
        if (move) {
            const auto cutter = BRepPrimAPI_MakeCylinder(target.axis, target.radius, target.height).Shape();
            if (!cutter_clears_other_boundaries(cutter, filled_faces, filled_caps)) return error.fail(-3, "New hole intersects another face boundary");
            BRepAlgoAPI_Cut cut;
            run_shape_operation(cut, filled, cutter, "boolean_cut");
            if (!cut.IsDone() || cut.HasErrors()) {
                return boolean_failure(error, cut, "OCCT could not cut the moved hole");
            }
            result = single_solid(cut.Shape());
            double moved_volume;
            if (result.IsNull() || !is_watertight(result) || !measure_brep_volume(result, moved_volume) ||
                !hole_volume_delta_matches(filled_volume, moved_volume, hole_volume) ||
                !hole_volume_delta_matches(moved_volume, base_volume, 0.0)) return error.fail(-3, "Moved hole did not preserve the expected solid volume");
            TopTools_IndexedMapOfShape moved_faces;
            TopExp::MapShapes(result, TopAbs_FACE, moved_faces);
            if (moved_faces.Extent() != count) return error.fail(-3, "Moved hole changed the face count");
            std::vector<int32_t> moved_sources(count, -1);
            int moved_caps[2]{};
            const int moved_wall = map_hole_faces(filled_faces, moved_faces, 0, filled_caps, &cut,
                                                  moved_sources, moved_caps);
            ThroughHole verified;
            if (moved_wall <= 0 || !read_through_hole(moved_faces, moved_wall, verified) ||
                !matches_through_hole(verified, target, target.radius, moved_caps)) return error.fail(-3, "Moved hole failed geometric verification");
            for (int i = 0; i < 2; ++i) {
                const int side = verified.caps[i] == moved_caps[0] ? 0 : 1;
                if (!cap_without_rim_matches(moved_faces(verified.caps[i]), verified.rims[i],
                                             filled_faces(filled_caps[side]))) return error.fail(-3, "Moved hole changed a cap boundary");
            }
            for (auto& source : moved_sources) source = source < 0 ? face_index : sources[source];
            sources = std::move(moved_sources);
        }
        const uint64_t result_handle = store_shape(result, record->mesh_defaults);
        if (result_handle == 0) return error.fail(-3, "Could not store hole result");
        std::copy(sources.begin(), sources.end(), out_sources);
        *out_handle = result_handle;
        return OCCT_OK;
    } catch (...) {
        return error.exception(-3);
    }
}

const char* fillet_failure(const BRepFilletAPI_MakeFillet& fillet) {
    if (fillet.NbFaultyContours() > 0) {
        switch (fillet.StripeStatus(fillet.FaultyContour(1))) {
            case ChFiDS_Error: return "OCCT fillet contour failed (ChFiDS_Error)";
            case ChFiDS_WalkingFailure: return "OCCT fillet could not follow the contour (ChFiDS_WalkingFailure)";
            case ChFiDS_StartsolFailure: return "OCCT fillet could not find a starting solution (ChFiDS_StartsolFailure)";
            case ChFiDS_TwistedSurface: return "OCCT fillet encountered a twisted surface (ChFiDS_TwistedSurface)";
            default: break;
        }
    }
    return "OCCT fillet builder did not complete";
}

const char* shell_failure(BRepOffset_Error status) {
    switch (status) {
        case BRepOffset_BadNormalsOnGeometry: return "OCCT shell encountered invalid surface normals";
        case BRepOffset_C0Geometry: return "OCCT shell encountered C0 geometry";
        case BRepOffset_NullOffset: return "OCCT shell rejected the offset distance";
        case BRepOffset_NotConnectedShell: return "OCCT shell encountered disconnected faces";
        case BRepOffset_CannotTrimEdges: return "OCCT shell could not trim edges";
        case BRepOffset_CannotFuseVertices: return "OCCT shell could not fuse vertices";
        case BRepOffset_CannotExtentEdge: return "OCCT shell could not extend an edge";
        case BRepOffset_UserBreak: return "OCCT shell operation was interrupted";
        default: return "OCCT shell builder did not complete";
    }
}

const char* step_write_failure(IFSelect_ReturnStatus status) {
    switch (status) {
        case IFSelect_RetVoid: return "OCCT STEP writer produced no output (IFSelect_RetVoid)";
        case IFSelect_RetError: return "OCCT STEP writer rejected the output (IFSelect_RetError)";
        case IFSelect_RetFail: return "OCCT STEP writer could not write the file (IFSelect_RetFail)";
        case IFSelect_RetStop: return "OCCT STEP write was interrupted (IFSelect_RetStop)";
        default: return "OCCT STEP writer did not complete";
    }
}

// Serialize while the algorithm history and both shape maps are available. The
// registry owns this snapshot for as long as the result handle is alive.
uint64_t store_with_history(const ShapeRecord& parent, const TopoDS_Shape& child,
                            const Handle(BRepTools_History)& history,
                            const Handle(BRepTools_History)& retained = {}) {
    if (child.IsNull()) return 0;
    TopTools_IndexedMapOfShape parent_faces, child_faces;
    TopExp::MapShapes(parent.shape, TopAbs_FACE, parent_faces);
    TopExp::MapShapes(child, TopAbs_FACE, child_faces);
    std::ostringstream json;
    json.imbue(std::locale::classic());
    json << "{\"parent_face_count\":" << parent_faces.Extent()
         << ",\"child_face_count\":" << child_faces.Extent();

    using FaceLinks = std::map<int, std::set<int>>;
    FaceLinks survived, modified, generated;
    std::vector<int> deleted;
    const auto collect = [&](const TopTools_ListOfShape& results, std::set<int>& indices) {
        for (const auto& result : results) {
            const int index = child_faces.FindIndex(result);
            if (index != 0) indices.insert(index - 1);
        }
    };
    for (int i = 1; i <= parent_faces.Extent(); ++i) {
        const auto& face = parent_faces(i);
        const int same = child_faces.FindIndex(face);
        if (same != 0) survived[i - 1].insert(same - 1);
        for (const auto* branch : {&history, &retained}) {
            if (branch->IsNull()) continue;
            collect((*branch)->Modified(face), modified[i - 1]);
            if (!(*branch)->HasGenerated()) continue;
            collect((*branch)->Generated(face), generated[i - 1]);
            // Fillets and chamfers generate faces from edges and vertices.
            // Record those faces against the incident parent faces.
            for (TopAbs_ShapeEnum kind : {TopAbs_EDGE, TopAbs_VERTEX}) {
                for (TopExp_Explorer subshape(face, kind); subshape.More(); subshape.Next()) {
                    collect((*branch)->Generated(subshape.Current()), generated[i - 1]);
                }
            }
        }
        if (same == 0 && modified[i - 1].empty()) deleted.push_back(i - 1);
    }
    const auto write_indices = [&](const auto& indices) {
        json << '[';
        bool first = true;
        for (int index : indices) {
            if (!first) json << ',';
            json << index;
            first = false;
        }
        json << ']';
    };
    const auto write_links = [&](const char* key, const FaceLinks& links) {
        json << ",\"" << key << "\":{";
        bool first = true;
        for (const auto& [source, indices] : links) {
            if (indices.empty()) continue;
            if (!first) json << ',';
            json << '"' << source << "\":";
            write_indices(indices);
            first = false;
        }
        json << '}';
    };
    write_links("survived", survived);
    write_links("modified", modified);
    write_links("generated", generated);
    json << ",\"deleted\":";
    write_indices(deleted);
    json << '}';
    return store_shape(child, parent.mesh_defaults, {}, -1,
                       std::make_shared<const std::string>(std::move(json).str()));
}

template <typename Operation>
Handle(BRepTools_History) dressup_history(const TopoDS_Shape& source, Operation& operation,
                                         Handle(BRepTools_History) prior = {}) {
    TopTools_ListOfShape inputs;
    inputs.Append(source);
    if (prior.IsNull()) return new BRepTools_History(inputs, operation);
    // Keep the unification history intact for offset retries.
    Handle(BRepTools_History) history = new BRepTools_History;
    history->Merge(prior);
    history->Merge(inputs, operation);
    return history;
}

bool is_valid_solid(const TopoDS_Shape& shape) {
    if (shape.IsNull() || !is_watertight(shape)) return false;
    GProp_GProps props;
    BRepGProp::VolumeProperties(shape, props, Standard_True);
    return std::isfinite(props.Mass()) && props.Mass() > 0.0;
}

bool is_clean_boolean_result(const TopoDS_Shape& shape) {
    return !shape.IsNull() && is_valid_solid(shape) &&
           (count_subshapes(shape, TopAbs_FACE) > kCheckerSIFaceLimit || !has_brep_self_intersection(shape));
}

bool is_empty_cut(const TopoDS_Shape& shape) {
    return !shape.IsNull() && shape.ShapeType() == TopAbs_COMPOUND && !TopoDS_Iterator(shape).More();
}

enum class BooleanQuality { missing, raw, valid, clean };

struct BooleanResult {
    TopoDS_Shape shape;
    Handle(BRepTools_History) history;
    BooleanQuality quality = BooleanQuality::missing;
    std::string failure;
};

void merge_history(Handle(BRepTools_History)& history, const Handle(BRepTools_History)& next) {
    if (next.IsNull()) return;
    if (history.IsNull()) history = new BRepTools_History;
    history->Merge(next);
}

template <typename Operation>
BooleanResult build_boolean(const TopoDS_Shape& base, const TopTools_ListOfShape& tools) {
    constexpr bool is_cut = std::is_same_v<Operation, BRepAlgoAPI_Cut>;
    constexpr bool is_fuse = std::is_same_v<Operation, BRepAlgoAPI_Fuse>;
    constexpr double max_fuse_fuzzy = 1.0e-4;
    bool prefer_single_solid = false;
    if constexpr (is_fuse) {
        if (tools.Extent() == 1 && count_subshapes(base, TopAbs_SOLID) == 1 &&
            count_subshapes(tools.First(), TopAbs_SOLID) == 1) {
            Bnd_Box base_box, tool_box;
            BRepBndLib::AddOptimal(base, base_box, Standard_False, Standard_False);
            BRepBndLib::AddOptimal(tools.First(), tool_box, Standard_False, Standard_False);
            base_box.Enlarge(max_fuse_fuzzy);
            prefer_single_solid = !base_box.IsOut(tool_box);
        }
    }
    BooleanResult best;
    const auto try_fuzzy = [&](const TopoDS_Shape& argument, bool recovering,
                               const Handle(BRepTools_History)& prior) {
        TopTools_ListOfShape arguments;
        arguments.Append(argument);
        for (double fuzzy : {0.0, 1.0e-6, 1.0e-5, 5.0e-5, max_fuse_fuzzy}) {
            if (!is_fuse && fuzzy == max_fuse_fuzzy) break;
            Operation boolean;
            boolean.SetArguments(arguments);
            boolean.SetTools(tools);
            boolean.SetNonDestructive(Standard_True);
            boolean.SetRunParallel(should_run_occt_parallel() ? Standard_True : Standard_False);
            boolean.SetUseOBB(Standard_True);
            boolean.SetFuzzyValue(fuzzy);
            build_with_bridge_progress(boolean, "boolean_build");
            if (!boolean.IsDone() || boolean.Shape().IsNull()) {
                if (!recovering && best.quality == BooleanQuality::missing && boolean.HasErrors()) {
                    std::ostringstream report;
                    boolean.DumpErrors(report);
                    best.failure = std::move(report).str();
                }
                continue;
            }

            const auto quality_of = [&](const TopoDS_Shape& shape) {
                if (shape.IsNull()) return BooleanQuality::missing;
                // Overlapping boxes are only a hint. Keep a valid disjoint union
                // if no tolerance produces a clean single solid.
                const bool split = prefer_single_solid && count_subshapes(shape, TopAbs_SOLID) > 1;
                if ((is_cut && is_empty_cut(shape)) || (!split && is_clean_boolean_result(shape))) {
                    return BooleanQuality::clean;
                }
                return is_valid_solid(shape) ? BooleanQuality::valid : BooleanQuality::raw;
            };
            const auto save = [&](BooleanQuality quality, bool copy_history) {
                auto history = boolean.History();
                if (recovering || copy_history) {
                    Handle(BRepTools_History) composed;
                    merge_history(composed, prior);
                    merge_history(composed, history);
                    history = composed;
                }
                best = {boolean.Shape(), history, quality, {}};
            };
            const auto raw_quality = quality_of(boolean.Shape());
            // Preserve the face layout of an already clean, exact Boolean.
            const bool simplify = (is_fuse && (raw_quality != BooleanQuality::clean || fuzzy > 0.0 || recovering)) ||
                                  (is_cut && recovering && raw_quality != BooleanQuality::clean);
            const bool saved_raw = raw_quality > best.quality;
            if (saved_raw) save(raw_quality, simplify);
            if (simplify) {
                try {
                    boolean.SimplifyResult(Standard_True, Standard_True, Precision::Angular());
                    const auto simplified_quality = quality_of(boolean.Shape());
                    if (simplified_quality > best.quality ||
                        (saved_raw && simplified_quality == best.quality)) {
                        save(simplified_quality, false);
                    }
                } catch (const Standard_Failure&) {
                    // Keep the raw candidate if simplification fails.
                }
            }
            if (best.quality == BooleanQuality::clean) return;
        }
    };
    try_fuzzy(base, false, {});
    if constexpr (is_cut || is_fuse) {
        if (best.quality != BooleanQuality::clean) {
            try {
                ShapeUpgrade_UnifySameDomain unify(base, Standard_True, Standard_True, Standard_False);
                unify.SetSafeInputMode(Standard_True);
                unify.Build();
                if (!unify.Shape().IsNull()) try_fuzzy(unify.Shape(), true, unify.History());
            } catch (const Standard_Failure&) {
                // Keep the best result from the primary pass when recovery fails.
            }
        }
    }
    return best;
}

BooleanResult fuse_boolean_results(const BooleanResult& a, const BooleanResult& b) {
    TopTools_ListOfShape tool;
    tool.Append(b.shape);
    auto result = build_boolean<BRepAlgoAPI_Fuse>(a.shape, tool);
    if (!result.shape.IsNull() && (!a.history.IsNull() || !b.history.IsNull())) {
        Handle(BRepTools_History) history;
        merge_history(history, a.history);
        merge_history(history, b.history);
        merge_history(history, result.history);
        result.history = history;
    }
    return result;
}

template <typename Operation>
uint64_t make_boolean(const BridgeError& error, uint64_t base_handle, uint64_t tool_handle) {
    try {
        ActiveOcctOpGuard op_guard;
        const auto base = get_record(base_handle);
        const auto tool = get_record(tool_handle);
        if (!base || !tool) return error.no_handle(-1, "Invalid base or tool shape handle");
        TopTools_ListOfShape tools;
        tools.Append(tool->shape);
        const auto result = build_boolean<Operation>(base->shape, tools);
        if (!result.shape.IsNull()) return store_with_history(*base, result.shape, result.history);
        return error.no_handle(-3, result.failure.empty() ? "OCCT Boolean builder produced no shape"
                                                         : result.failure);
    } catch (...) {
        return error.handle_exception();
    }
}

TopoDS_Face make_polygon_face(int plane_code, const double* xy_pairs, int point_count, double offset) {
    BRepBuilderAPI_MakePolygon poly;
    for (size_t i = 0; i < static_cast<size_t>(point_count); ++i) {
        poly.Add(map_plane_point(plane_code, xy_pairs[2 * i], xy_pairs[2 * i + 1], offset));
    }
    poly.Close();
    if (!poly.IsDone()) {
        return {};
    }
    BRepBuilderAPI_MakeFace face(poly.Wire(), Standard_True);
    return face.IsDone() ? face.Face() : TopoDS_Face();
}

// Boolean results usually wrap one solid in a compound. Dress-up and offset
// algorithms are applied to that solid; the edge order is unchanged.
TopoDS_Shape single_solid_or_shape(const TopoDS_Shape& shape) {
    if (shape.ShapeType() != TopAbs_SOLID && count_subshapes(shape, TopAbs_SOLID) == 1) {
        TopExp_Explorer exp(shape, TopAbs_SOLID);
        return exp.Current();
    }
    return shape;
}

// Only a validated closed solid is a dress-up result. Never return the input.
uint64_t store_valid_solid(const TopoDS_Shape& shape, MeshOptions mesh_defaults) {
    return is_valid_solid(shape) ? store_shape(shape, mesh_defaults) : 0;
}

double solid_volume(const TopoDS_Shape& shape) {
    GProp_GProps props;
    BRepGProp::VolumeProperties(shape, props, Standard_True);
    return props.Mass();
}

// OCCT can report IsDone() yet hand back the unmodified operand (e.g. an
// impossible offset). A dress-up always adds faces; a shell always removes
// material. Anything else is a failure, not a result.
bool changed_by_dressup(const TopoDS_Shape& input, const TopoDS_Shape& result) {
    return !result.IsNull() && !result.IsSame(input) &&
           count_subshapes(result, TopAbs_FACE) > count_subshapes(input, TopAbs_FACE);
}

bool hollowed_by_shell(const TopoDS_Shape& input, const TopoDS_Shape& result) {
    if (result.IsNull() || result.IsSame(input)) return false;
    const double before = solid_volume(input);
    const double after = solid_volume(result);
    return std::isfinite(before) && std::isfinite(after) && after > 0.0 &&
           after < before * (1.0 - 1.0e-9);
}

bool thickened_outward_by_shell(const TopoDS_Shape& input, const TopoDS_Shape& result) {
    if (result.IsNull() || result.IsSame(input)) return false;
    const double after = solid_volume(result);
    if (!std::isfinite(after) || after <= 0.0) return false;
    Bnd_Box in_box, out_box;
    BRepBndLib::Add(input, in_box);
    BRepBndLib::Add(result, out_box);
    if (in_box.IsVoid() || out_box.IsVoid()) return false;
    double ix0 = 0.0, iy0 = 0.0, iz0 = 0.0, ix1 = 0.0, iy1 = 0.0, iz1 = 0.0;
    double ox0 = 0.0, oy0 = 0.0, oz0 = 0.0, ox1 = 0.0, oy1 = 0.0, oz1 = 0.0;
    in_box.Get(ix0, iy0, iz0, ix1, iy1, iz1);
    out_box.Get(ox0, oy0, oz0, ox1, oy1, oz1);
    const double in_extent_sum = (ix1 - ix0) + (iy1 - iy0) + (iz1 - iz0);
    const double out_extent_sum = (ox1 - ox0) + (oy1 - oy0) + (oz1 - oz0);
    return out_extent_sum > in_extent_sum + 1.0e-4 &&
           count_subshapes(result, TopAbs_FACE) > count_subshapes(input, TopAbs_FACE);
}

using EdgeFaceMap =
    NCollection_IndexedDataMap<TopoDS_Shape, NCollection_List<TopoDS_Shape>, TopTools_ShapeMapHasher>;

// A feature edge joins exactly two faces with a tangent discontinuity. Seams,
// degenerate edges and splits between tangent faces cannot be dressed up.
bool is_sharp_edge(const TopoDS_Edge& edge, const NCollection_List<TopoDS_Shape>& faces) {
    if (faces.Extent() != 2 || BRep_Tool::Degenerated(edge)) return false;
    return BRep_Tool::Continuity(edge, TopoDS::Face(faces.First()), TopoDS::Face(faces.Last())) <
           GeomAbs_G1;
}

// BRepGProp_Face accounts for orientation. Try nearby interior UV samples
// if the midpoint is singular (e.g. a pole of a swept surface).
std::optional<gp_Dir> midpoint_face_normal(const TopoDS_Face& face) {
    BRepGProp_Face surface(face);
    double umin = 0.0, umax = 0.0, vmin = 0.0, vmax = 0.0;
    surface.Bounds(umin, umax, vmin, vmax);
    constexpr std::pair<double, double> samples[] = {
        {0.5, 0.5}, {0.25, 0.5}, {0.75, 0.5}, {0.5, 0.25}, {0.5, 0.75},
    };
    for (const auto& [u, v] : samples) {
        gp_Pnt point;
        gp_Vec normal;
        surface.Normal(std::lerp(umin, umax, u), std::lerp(vmin, vmax, v), point, normal);
        const double xyz[] = {normal.X(), normal.Y(), normal.Z()};
        if (auto unit = unit_xyz(xyz)) return unit;
    }
    return std::nullopt;
}

TopoDS_Face chamfer_reference_face(const NCollection_List<TopoDS_Shape>& faces,
                                  const std::optional<gp_Dir>& direction) {
    TopoDS_Face best;
    std::array<double, 7> best_rank{};
    // There are exactly two adjacent faces (checked by is_sharp_edge).
    const auto higher_rank = [](const auto& a, const auto& b) {
        if (a[0] != b[0]) return a[0] > b[0]; // Explicit direction: maximum dot product.
        for (size_t i = 1; i < a.size(); ++i) {
            if (std::abs(a[i] - b[i]) > 1.0e-9) return a[i] > b[i];
        }
        return a > b; // Exact comparison breaks ties within the tolerance.
    };
    for (const auto& candidate : faces) {
        const auto& face = TopoDS::Face(candidate);
        const auto normal = midpoint_face_normal(face);
        if (!normal) continue;
        GProp_GProps props;
        BRepGProp::SurfaceProperties(face, props);
        const auto center = props.CentreOfMass();
        const std::array rank{direction ? normal->Dot(*direction) : 0.0,
                              normal->Z(), normal->Y(), normal->X(),
                              center.Z(), center.Y(), center.X()};
        if (best.IsNull() || higher_rank(rank, best_rank)) {
            best = face;
            best_rank = rank;
        }
    }
    if (best.IsNull()) throw std::runtime_error("Could not determine an adjacent chamfer face normal");
    return best;
}

// Merge coplanar/coaxial faces split by Booleans so "all edges" means real
// feature edges. Keep the original if unification does not give a valid solid.
TopoDS_Shape unify_for_dressup(const TopoDS_Shape& shape, Handle(BRepTools_History)& history) {
    try {
        ShapeUpgrade_UnifySameDomain unify(shape, Standard_True, Standard_True, Standard_False);
        unify.Build();
        const TopoDS_Shape result = single_solid_or_shape(unify.Shape());
        if (!result.IsNull() && is_watertight(result)) {
            history = unify.History();
            return result;
        }
    } catch (const Standard_Failure&) {
    }
    return shape;
}

// edge_indices == nullptr && edge_count == 0 selects every sharp edge of the
// unified solid. Otherwise every index is a zero-based TopExp edge-map index of
// the stored shape (as in occt_bridge_extract_topology) and must name a
// distinct sharp edge.
template <typename Maker, typename AddEdge>
uint64_t dress_up_edges_with(uint64_t handle, const int32_t* edge_indices, int32_t edge_count,
                             const char* op_name, AddEdge&& add_edge) {
    const BridgeError error(op_name);
    const bool all_edges = (edge_indices == nullptr && edge_count == 0);
    if (handle == 0 || (!all_edges && (!edge_indices || edge_count <= 0))) {
        return error.no_handle(-1, "Invalid shape handle, dress-up size, or edge list");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record || !is_watertight(record->shape)) {
            return error.no_handle(-2, "Dress-up requires a valid watertight solid");
        }
        const TopoDS_Shape base = single_solid_or_shape(record->shape);
        Handle(BRepTools_History) history;
        const TopoDS_Shape shape = all_edges ? unify_for_dressup(base, history) : base;

        EdgeFaceMap edge_faces;
        TopExp::MapShapesAndUniqueAncestors(shape, TopAbs_EDGE, TopAbs_FACE, edge_faces);
        Maker maker(shape);
        int32_t added = 0;
        if (all_edges) {
            for (int i = 1; i <= edge_faces.Extent(); ++i) {
                const TopoDS_Edge& edge = TopoDS::Edge(edge_faces.FindKey(i));
                const auto& faces = edge_faces.FindFromIndex(i);
                if (!is_sharp_edge(edge, faces) || maker.Contour(edge) != 0) {
                    continue;
                }
                add_edge(maker, edge, faces);
                ++added;
            }
        } else {
            TopTools_IndexedMapOfShape edges;
            TopExp::MapShapes(shape, TopAbs_EDGE, edges);
            std::vector<bool> seen(static_cast<size_t>(edges.Extent()), false);
            for (int32_t k = 0; k < edge_count; ++k) {
                const int32_t index = edge_indices[k];
                if (index < 0 || index >= edges.Extent() || seen[static_cast<size_t>(index)]) {
                    return error.no_handle(-1, "Edge index out of range or duplicated");
                }
                seen[static_cast<size_t>(index)] = true;
                const TopoDS_Edge& edge = TopoDS::Edge(edges(index + 1));
                const int ancestors = edge_faces.FindIndex(edge);
                if (ancestors == 0 || !is_sharp_edge(edge, edge_faces.FindFromIndex(ancestors))) {
                    return error.no_handle(-1, "Selected edge is not a sharp feature edge");
                }
                if (maker.Contour(edge) == 0) {
                    add_edge(maker, edge, edge_faces.FindFromIndex(ancestors));
                }
                ++added;
            }
        }
        if (added == 0) return error.no_handle(-3, "No eligible sharp edges found for dress-up");
        build_with_bridge_progress(maker, op_name);
        if (!maker.IsDone()) {
            if constexpr (std::is_same_v<Maker, BRepFilletAPI_MakeFillet>) {
                return error.no_handle(-3, fillet_failure(maker));
            } else {
                return error.no_handle(-3, "OCCT chamfer builder did not complete");
            }
        }
        if (!changed_by_dressup(shape, maker.Shape())) {
            return error.no_handle(-3, "OCCT dress-up builder did not produce modified geometry");
        }
        if (!is_valid_solid(maker.Shape())) {
            return error.no_handle(-3, "OCCT dress-up result is not a valid closed solid");
        }
        return store_with_history(*record, maker.Shape(), dressup_history(shape, maker, history));
    } catch (...) {
        return error.handle_exception();
    }
}

template <typename Maker>
uint64_t dress_up_edges(uint64_t handle, double value, const int32_t* edge_indices,
                        int32_t edge_count, const char* op_name) {
    if (!std::isfinite(value) || value <= 0.0) {
        const BridgeError error(op_name);
        return error.no_handle(-1, "Invalid shape handle, dress-up size, or edge list");
    }
    return dress_up_edges_with<Maker>(
        handle, edge_indices, edge_count, op_name,
        [value](Maker& maker, const TopoDS_Edge& edge, const NCollection_List<TopoDS_Shape>&) {
            maker.Add(value, edge);
        });
}

#else

void report_no_occt(char* err_buf, int32_t err_buf_len) {
    if (err_buf && err_buf_len > 0) {
        const char message[] = "OCCT support is unavailable";
        const auto length = std::min(sizeof message - 1, static_cast<size_t>(err_buf_len - 1));
        std::memcpy(err_buf, message, length);
        err_buf[length] = '\0';
    }
}

struct MockSolidRecord {
    OcctBridgeMetrics metrics;
};

ShardedHandleRegistry<MockSolidRecord> g_registry;

uint64_t store_mock_solid(const OcctBridgeMetrics& metrics) {
    if (metrics.volume_mm3 <= 1.0e-9 || metrics.face_count <= 0 || metrics.edge_count <= 0) {
        return 0;
    }
    return g_registry.insert(MockSolidRecord{metrics});
}

bool get_mock_solid(uint64_t handle, MockSolidRecord& out) {
    if (handle == 0) return false;
    const auto record = g_registry.get(handle);
    if (!record) return false;
    out = *record;
    return true;
}

double min_bbox_extent(const OcctBridgeBBox& bbox) {
    const double dx = bbox.max[0] - bbox.min[0];
    const double dy = bbox.max[1] - bbox.min[1];
    const double dz = bbox.max[2] - bbox.min[2];
    return std::min({dx, dy, dz});
}

double intersection_volume_bbox(const OcctBridgeBBox& a, const OcctBridgeBBox& b) {
    const double ix = std::max(0.0, std::min(a.max[0], b.max[0]) - std::max(a.min[0], b.min[0]));
    const double iy = std::max(0.0, std::min(a.max[1], b.max[1]) - std::max(a.min[1], b.min[1]));
    const double iz = std::max(0.0, std::min(a.max[2], b.max[2]) - std::max(a.min[2], b.min[2]));
    return ix * iy * iz;
}

#endif

} // namespace

extern "C" {

int32_t occt_bridge_take_last_error(OcctBridgeLastError* out) {
    if (!out) return 0;
    *out = g_last_error;
    const bool had_error = g_last_error.status_code != OCCT_OK;
    g_last_error = {};
    return had_error ? 1 : 0;
}

void occt_bridge_clear_last_error(void) {
    g_last_error = {};
}

const char* occt_bridge_version() {
    return "occt-bridge/0.1.0 (OCCT dynamic LGPL-2.1 boundary)";
}

uint32_t aicad_kernel_abi_version(void) {
    return AICAD_KERNEL_ABI_VERSION;
}

int32_t occt_bridge_serialize_bin(uint64_t handle, uint8_t** out_bytes, size_t* out_len) {
    const BridgeError error("serialize_bin");
    if (out_bytes) *out_bytes = nullptr;
    if (out_len) *out_len = 0;
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    if (!out_bytes || !out_len) return error.fail(-1, "Missing binary B-Rep output");
    try {
        ActiveOcctOpGuard op_guard;
        TopoDS_Shape shape;
        if (!get_shape(handle, shape)) return error.fail(-2, "Invalid shape handle");
        std::ostringstream stream(std::ios::binary);
        BinTools::Write(shape, stream, false, false, BinTools_FormatVersion_CURRENT);
        const auto bytes = stream.view();
        if (!stream || bytes.empty()) return error.fail(-3, "Could not write binary B-Rep");
        auto buffer = std::make_unique_for_overwrite<uint8_t[]>(bytes.size());
        std::memcpy(buffer.get(), bytes.data(), bytes.size());
        *out_len = bytes.size();
        *out_bytes = buffer.release();
        return OCCT_OK;
    } catch (...) {
        return error.exception(-3);
    }
#else
    (void)handle;
    return error.fail(-4, "OCCT backend not enabled");
#endif
}

void occt_bridge_free_bytes(uint8_t* ptr) {
    delete[] ptr;
}

uint64_t occt_bridge_deserialize_bin(const uint8_t* bytes, size_t len) {
    const BridgeError error("deserialize_bin");
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    if (!bytes || len == 0 || len > std::string{}.max_size()) {
        return error.no_handle(-1, "Invalid binary B-Rep input");
    }
    try {
        ActiveOcctOpGuard op_guard;
        std::istringstream stream(std::string(reinterpret_cast<const char*>(bytes), len), std::ios::binary);
        TopoDS_Shape shape;
        BinTools::Read(shape, stream);
        if (!stream || shape.IsNull()) return error.no_handle(-3, "Could not read binary B-Rep");
        return error.handle_result(store_shape(std::move(shape)), "Binary B-Rep could not be registered");
    } catch (...) {
        return error.handle_exception();
    }
#else
    (void)bytes;
    (void)len;
    return error.no_handle(-4, "OCCT backend not enabled");
#endif
}

void occt_bridge_purge_memory(void) {
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    try {
        Standard::Purge();
    } catch (...) {
        BridgeError("purge_memory").exception(-3);
    }
#endif
}

uint64_t occt_bridge_handle_count(void) {
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    try {
        return g_shapes.count();
    } catch (...) {
        BridgeError("handle_count").exception(-3);
    }
#endif
    return 0;
}

#if defined(AI_NATIVE_CAD_HAS_OCCT)

uint64_t occt_bridge_make_box(
    double dx,
    double dy,
    double dz,
    double ox,
    double oy,
    double oz) {
    const BridgeError error("make_box");
    if (!std::isfinite(dx) || !std::isfinite(dy) || !std::isfinite(dz) ||
        !std::isfinite(ox) || !std::isfinite(oy) || !std::isfinite(oz) ||
        dx <= 0.0 || dy <= 0.0 || dz <= 0.0) {
        return error.no_handle(-1, "Dimensions must be positive and all parameters finite");
    }
    try {
        ActiveOcctOpGuard op_guard;
        gp_Pnt origin(ox, oy, oz);
        BRepPrimAPI_MakeBox builder(origin, dx, dy, dz);
        builder.Build();
        if (!builder.IsDone()) {
            return error.no_handle(-3, "OCCT primitive builder did not complete");
        }
        return error.handle_result(store_shape(builder.Shape()), "OCCT primitive builder produced no shape");
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_make_cylinder(
    double diameter,
    double height,
    double ox,
    double oy,
    double oz) {
    const BridgeError error("make_cylinder");
    if (!std::isfinite(diameter) || !std::isfinite(height) ||
        !std::isfinite(ox) || !std::isfinite(oy) || !std::isfinite(oz) ||
        diameter <= 0.0 || height <= 0.0) {
        return error.no_handle(-1, "Dimensions must be positive and all parameters finite");
    }
    try {
        ActiveOcctOpGuard op_guard;
        gp_Ax2 axis(gp_Pnt(ox, oy, oz), gp_Dir(0.0, 0.0, 1.0));
        BRepPrimAPI_MakeCylinder builder(axis, diameter * 0.5, height);
        builder.Build();
        if (!builder.IsDone()) {
            return error.no_handle(-3, "OCCT primitive builder did not complete");
        }
        return error.handle_result(store_shape(builder.Shape()), "OCCT primitive builder produced no shape");
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_make_sphere(double cx, double cy, double cz, double radius_mm) {
    const BridgeError error("make_sphere");
    const double center[] = {cx, cy, cz};
    if (!finite_xyz(center) || !std::isfinite(radius_mm) || radius_mm <= 0.0) {
        return error.no_handle(-1, "Expected a finite center and positive sphere radius");
    }
    try {
        ActiveOcctOpGuard op_guard;
        BRepPrimAPI_MakeSphere sphere(gp_Pnt(cx, cy, cz), radius_mm);
        sphere.Build();
        return sphere.IsDone() ? error.handle_result(store_shape(sphere.Shape()), "OCCT sphere is empty")
                               : error.no_handle(-3, "OCCT sphere builder did not complete");
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_make_torus(double cx, double cy, double cz, double ax, double ay, double az,
                               double major_r_mm, double minor_r_mm) {
    const BridgeError error("make_torus");
    const double center[] = {cx, cy, cz};
    const double axis[] = {ax, ay, az};
    if (!finite_xyz(center) || !std::isfinite(major_r_mm) || !std::isfinite(minor_r_mm) ||
        !(major_r_mm > minor_r_mm && minor_r_mm > 0.0)) {
        return error.no_handle(-1, "Expected a finite center and major radius greater than positive minor radius");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const auto direction = unit_xyz(axis);
        if (!direction) return error.no_handle(-1, "Torus axis must be finite and nonzero");
        BRepPrimAPI_MakeTorus torus(gp_Ax2(gp_Pnt(cx, cy, cz), *direction), major_r_mm, minor_r_mm);
        torus.Build();
        return torus.IsDone() ? error.handle_result(store_shape(torus.Shape()), "OCCT torus is empty")
                              : error.no_handle(-3, "OCCT torus builder did not complete");
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_split_solid(uint64_t target_id, uint64_t tool_id) {
    const BridgeError error("split_solid");
    try {
        ActiveOcctOpGuard op_guard;
        const auto target = get_record(target_id);
        TopoDS_Shape tool;
        if (!target || !get_shape(tool_id, tool)) return error.no_handle(-1, "Invalid target or tool handle");
        if (!is_watertight(target->shape)) return error.no_handle(-2, "Split target must be a watertight solid");
        BRepAlgoAPI_Splitter splitter;
        run_shape_operation(splitter, target->shape, tool, "split_solid");
        if (!splitter.IsDone() || splitter.HasErrors() || splitter.Shape().IsNull()) {
            boolean_failure(error, splitter, "OCCT splitter produced no shape");
            return 0;
        }
        return store_with_history(*target, splitter.Shape(), splitter.History());
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_section_plane(uint64_t target_id, double ox, double oy, double oz,
                                   double nx, double ny, double nz) {
    const BridgeError error("section_plane");
    const double origin[] = {ox, oy, oz};
    const double normal[] = {nx, ny, nz};
    try {
        ActiveOcctOpGuard op_guard;
        const auto target = get_record(target_id);
        const auto direction = unit_xyz(normal);
        if (!target || !finite_xyz(origin) || !direction) {
            return error.no_handle(-1, "Expected a valid target, finite origin and nonzero finite normal");
        }
        BRepBuilderAPI_MakeFace plane(gp_Pln(gp_Pnt(ox, oy, oz), *direction));
        BRepAlgoAPI_Section section;
        run_shape_operation(section, target->shape, plane.Face(), "section_plane");
        if (!section.IsDone() || section.HasErrors() || section.Shape().IsNull()) {
            boolean_failure(error, section, "OCCT section produced no shape");
            return 0;
        }
        return store_shape(section.Shape(), target->mesh_defaults);
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_make_half_space(double ox, double oy, double oz, double nx, double ny, double nz) {
    const BridgeError error("make_half_space");
    const double origin[] = {ox, oy, oz};
    const double normal[] = {nx, ny, nz};
    try {
        ActiveOcctOpGuard op_guard;
        const auto direction = unit_xyz(normal);
        if (!finite_xyz(origin) || !direction) {
            return error.no_handle(-1, "Expected a finite origin and nonzero finite normal");
        }
        const gp_Pnt point(ox, oy, oz);
        BRepBuilderAPI_MakeFace plane(gp_Pln(point, *direction));
        BRepPrimAPI_MakeHalfSpace half_space(plane.Face(), point.Translated(gp_Vec(*direction)));
        return half_space.IsDone() ? store_shape(half_space.Solid())
                                   : error.no_handle(-3, "OCCT half-space builder did not complete");
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_boolean_cut(uint64_t base_handle, uint64_t tool_handle) {
    const BridgeError error("boolean_cut");
    return make_boolean<BRepAlgoAPI_Cut>(error, base_handle, tool_handle);
}

uint64_t occt_bridge_boolean_cut_many(uint64_t base_handle, const uint64_t* tool_handles,
                                      int32_t tool_count) {
    const BridgeError error("boolean_cut_many");
    if (base_handle == 0 || !tool_handles || tool_count < 1) {
        return error.no_handle(-1, "Invalid base handle or tool list");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const auto base = get_record(base_handle);
        if (!base) {
            return error.no_handle(-1, "Invalid base shape handle");
        }
        TopTools_ListOfShape tools;
        for (int32_t i = 0; i < tool_count; ++i) {
            const auto tool = get_record(tool_handles[i]);
            if (!tool) {
                return error.no_handle(-1, "Invalid tool shape handle");
            }
            tools.Append(tool->shape);
        }
        auto result = build_boolean<BRepAlgoAPI_Cut>(base->shape, tools);
        if (tool_count > 1 && result.quality != BooleanQuality::clean) {
            // Combined tool intersections can fail when tools overlap or are tangent.
            // Rebuild against the remaining solid and compose the history of each cut.
            BooleanResult sequential{base->shape, {}, BooleanQuality::missing, {}};
            for (const auto& tool : tools) {
                TopTools_ListOfShape one_tool;
                one_tool.Append(tool);
                const auto step = build_boolean<BRepAlgoAPI_Cut>(sequential.shape, one_tool);
                sequential.shape = step.shape;
                sequential.quality = step.quality;
                merge_history(sequential.history, step.history);
                if (sequential.shape.IsNull() || is_empty_cut(sequential.shape)) break;
            }
            if (sequential.quality > result.quality) result = std::move(sequential);
        }
        if (!result.shape.IsNull()) return store_with_history(*base, result.shape, result.history);
        return error.no_handle(-3, result.failure.empty() ? "OCCT Boolean builder produced no shape"
                                                         : result.failure);
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_boolean_union(uint64_t base_handle, uint64_t tool_handle) {
    const BridgeError error("boolean_union");
    return make_boolean<BRepAlgoAPI_Fuse>(error, base_handle, tool_handle);
}

uint64_t occt_bridge_boolean_union_many(const uint64_t* handles, int32_t count) {
    const BridgeError error("boolean_union_many");
    if (!handles || count < 1) return error.no_handle(-1, "Expected at least one shape handle");
    try {
        ActiveOcctOpGuard op_guard;
        const auto first = get_record(handles[0]);
        if (!first) return error.no_handle(-1, "Invalid shape handle");
        if (count == 1) {
            return store_shape(first->shape, first->mesh_defaults, first->components,
                               first->imported_watertight, first->face_history);
        }
        std::vector<BooleanResult> operands;
        operands.reserve(static_cast<size_t>(count));
        operands.push_back({first->shape, {}, BooleanQuality::missing, {}});
        TopTools_ListOfShape tools;
        for (int32_t i = 1; i < count; ++i) {
            const auto record = get_record(handles[i]);
            if (!record) return error.no_handle(-1, "Invalid shape handle");
            operands.push_back({record->shape, {}, BooleanQuality::missing, {}});
            tools.Append(record->shape);
        }
        auto result = build_boolean<BRepAlgoAPI_Fuse>(first->shape, tools);
        if (count > 2 && result.quality != BooleanQuality::clean) {
            const auto fuse_range = [&](const auto& self, size_t begin, size_t end) -> BooleanResult {
                if (end - begin == 1) return operands[begin];
                const size_t mid = begin + (end - begin) / 2;
                auto left = self(self, begin, mid);
                if (left.shape.IsNull()) return left;
                auto right = self(self, mid, end);
                if (right.shape.IsNull()) return right;
                return fuse_boolean_results(left, right);
            };
            auto balanced = fuse_range(fuse_range, 0, operands.size());
            if (balanced.quality > result.quality) result = std::move(balanced);
            if (result.quality != BooleanQuality::clean) {
                auto sequential = operands.front();
                for (size_t i = 1; i < operands.size(); ++i) {
                    sequential = fuse_boolean_results(sequential, operands[i]);
                    if (sequential.shape.IsNull()) break;
                }
                if (sequential.quality > result.quality) result = std::move(sequential);
            }
        }
        if (!result.shape.IsNull()) return store_with_history(*first, result.shape, result.history);
        return error.no_handle(-3, result.failure.empty() ? "OCCT Boolean builder produced no shape"
                                                         : result.failure);
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_boolean_intersect(uint64_t base_handle, uint64_t tool_handle) {
    const BridgeError error("boolean_intersect");
    return make_boolean<BRepAlgoAPI_Common>(error, base_handle, tool_handle);
}

int32_t occt_bridge_read_through_holes(uint64_t handle, int32_t count,
                                       const int32_t* face_indices, double* out_radii) {
    const BridgeError error("read_through_holes");
    if (count < 1 || !face_indices || !out_radii) return error.fail(-1, "Invalid face count or missing indices or radii buffer");
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-1, "Invalid shape handle");
        const auto base = single_solid(record->shape);
        if (base.IsNull() || !is_watertight(base)) return error.fail(-2, "Expected a single watertight solid");
        TopTools_IndexedMapOfShape faces;
        TopExp::MapShapes(base, TopAbs_FACE, faces);
        for (int32_t i = 0; i < count; ++i) {
            const int32_t index = face_indices[i];
            ThroughHole hole;
            if (index < 0 || index >= faces.Extent()) return error.fail(-1, "Face index is out of range");
            out_radii[i] = read_through_hole(faces, index + 1, hole) ? hole.radius : 0.0;
        }
        return 0;
    } catch (...) {
        return error.exception(-3);
    }
}

int32_t occt_bridge_offset_through_hole(uint64_t handle, int32_t face_index, double delta_mm,
                                        int32_t capacity, int32_t* out_source_indices,
                                        uint64_t* out_handle) {
    const BridgeError error("offset_through_hole");
    if (face_index < 0 || !std::isfinite(delta_mm) || !out_source_indices || !out_handle) return error.fail(-1, "Invalid face index, hole offset, or output buffer");
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-1, "Invalid shape handle");
        const auto base = single_solid(record->shape);
        if (base.IsNull() || !is_watertight(base)) return error.fail(-2, "Expected a single watertight solid");
        TopTools_IndexedMapOfShape original;
        TopExp::MapShapes(base, TopAbs_FACE, original);
        const int count = original.Extent();
        if (face_index >= count || capacity != count) return error.fail(-1, "Invalid face index or output capacity");
        const int wall = face_index + 1;
        ThroughHole hole;
        if (!read_through_hole(original, wall, hole)) return error.fail(-2, "Face is not the wall of a supported through hole");
        const double radius = hole.radius + delta_mm;
        if (!std::isfinite(radius) || radius <= kHoleLengthTol ||
            (delta_mm != 0.0 && std::abs(delta_mm) <= kHoleLengthTol)) return error.fail(-3, "New radius or offset lies outside the supported range");

        // A larger cylinder removes the annulus; a smaller hole is formed by
        // fusing the exact annulus between the two radii. Neither tool extends
        // beyond the hole's two planar openings.
        TopoDS_Shape result = base;
        BRepAlgoAPI_Cut cut, ring;
        BRepAlgoAPI_Fuse fuse;
        BRepAlgoAPI_BooleanOperation* history = nullptr;
        if (delta_mm != 0.0) {
            const auto cylinder = BRepPrimAPI_MakeCylinder(hole.axis, radius, hole.height).Shape();
            if (delta_mm > 0.0) {
                run_shape_operation(cut, base, cylinder, "boolean_cut");
                history = &cut;
            } else {
                const auto old_cylinder = BRepPrimAPI_MakeCylinder(hole.axis, hole.radius, hole.height).Shape();
                run_shape_operation(ring, old_cylinder, cylinder, "boolean_cut");
                if (!ring.IsDone() || ring.HasErrors()) {
                    return boolean_failure(error, ring, "OCCT could not construct the offset ring");
                }
                run_shape_operation(fuse, base, ring.Shape(), "boolean_fuse");
                if (!fuse.IsDone() || fuse.HasErrors()) {
                    return boolean_failure(error, fuse, "OCCT could not fuse the offset ring");
                }
                // The annulus has coplanar ends that must merge with the caps.
                fuse.SimplifyResult(false, true);
                history = &fuse;
            }
            if (!history->IsDone() || history->HasErrors()) {
                return boolean_failure(error, *history, "OCCT could not offset the through hole");
            }
            result = single_solid(history->Shape());
            if (result.IsNull() || !is_watertight(result)) return error.fail(-3, "Offset did not produce a single watertight solid");
            GProp_GProps before, after;
            BRepGProp::VolumeProperties(base, before);
            BRepGProp::VolumeProperties(result, after);
            const double expected = std::numbers::pi * delta_mm * (radius + hole.radius) * hole.height;
            const double removed = before.Mass() - after.Mass();
            if (!std::isfinite(expected) || !std::isfinite(removed) ||
                std::abs(removed - expected) > std::max(1.0e-6, 1.0e-7 * std::abs(expected))) return error.fail(-3, "Hole offset did not produce the expected volume change");
        }

        TopTools_IndexedMapOfShape updated;
        TopExp::MapShapes(result, TopAbs_FACE, updated);
        if (updated.Extent() != count) return error.fail(-3, "Hole offset changed the face count");
        std::vector<int32_t> sources(count, -1);
        int updated_caps[2]{};
        for (int i = 1; i <= count; ++i) {
            if (i == wall) continue;
            int j = updated.FindIndex(original(i));
            const bool cap = i == hole.caps[0] || i == hole.caps[1];
            if (history && cap && j == 0) {
                const auto& modified = history->Modified(original(i));
                if (modified.Extent() == 1) j = updated.FindIndex(modified.First());
            }
            // Outside the two cap faces, every original non-wall face must
            // still be present unchanged. An extra face cannot go unnoticed.
            if (j == 0 || sources[j - 1] != -1) return error.fail(-3, "Hole offset changed an unrelated face");
            sources[j - 1] = i - 1;
            if (cap) updated_caps[i == hole.caps[0] ? 0 : 1] = j;
        }
        const auto new_wall = std::find(sources.begin(), sources.end(), -1);
        if (new_wall == sources.end()) return error.fail(-3, "Hole offset did not produce a new wall face");
        ThroughHole verified;
        if (!read_through_hole(updated, static_cast<int>(new_wall - sources.begin()) + 1, verified) ||
            std::abs(verified.radius - radius) > kHoleLengthTol ||
            std::abs(verified.height - hole.height) > kHoleLengthTol ||
            !verified.axis.Direction().IsParallel(hole.axis.Direction(), kHoleAngleTol) ||
            (verified.caps[0] != updated_caps[0] && verified.caps[0] != updated_caps[1]) ||
            (verified.caps[1] != updated_caps[0] && verified.caps[1] != updated_caps[1]) ||
            std::min(verified.axis.Location().Distance(hole.axis.Location()),
                     verified.axis.Location().Distance(hole.axis.Location().Translated(
                         gp_Vec(hole.axis.Direction()) * hole.height))) > kHoleLengthTol) return error.fail(-3, "Offset hole failed geometric verification");
        *new_wall = face_index;
        const uint64_t new_handle = store_shape(result, record->mesh_defaults);
        if (new_handle == 0) return error.fail(-3, "Could not store the offset result");
        std::copy(sources.begin(), sources.end(), out_source_indices);
        *out_handle = new_handle;
        return OCCT_OK;
    } catch (...) {
        return error.exception(-3);
    }
}

int32_t occt_bridge_move_through_hole(uint64_t handle, int32_t face_index, const double* offset_mm,
                                      int32_t capacity, int32_t* out_source_indices,
                                      uint64_t* out_handle) {
    const BridgeError error("move_through_hole");
    if (!finite_xyz(offset_mm)) return error.fail(-1, "Hole offset must contain three finite values");
    return relocate_through_hole(error, handle, face_index, offset_mm, capacity, out_source_indices, out_handle);
}

int32_t occt_bridge_delete_through_hole(uint64_t handle, int32_t face_index, int32_t capacity,
                                        int32_t* out_source_indices, uint64_t* out_handle) {
    const BridgeError error("delete_through_hole");
    return relocate_through_hole(error, handle, face_index, nullptr, capacity, out_source_indices, out_handle);
}

int32_t occt_bridge_distance_extrema(uint64_t shape_a, uint64_t shape_b, OcctDistanceExtremaResult* out) {
    const BridgeError error("distance_extrema");
    if (!out) return error.fail(-1, "Missing distance result output");
    *out = {};
    try {
        ActiveOcctOpGuard op_guard;
        TopoDS_Shape a, b;
        if (!get_shape(shape_a, a) || !get_shape(shape_b, b)) return error.fail(-1, "Invalid shape handle");
        BRepExtrema_DistShapeShape distance(a, b);
        const bool has_witness = distance.IsDone() && distance.NbSolution() != 0 &&
                                 std::isfinite(distance.Value());
        OcctDistanceExtremaResult result{};
        gp_Pnt witness_a, witness_b;
        if (has_witness) {
            result.min_distance_mm = distance.InnerSolution() ? 0.0 : distance.Value();
            result.intersects = result.min_distance_mm == 0.0;
            witness_a = distance.PointOnShape1(1);
            witness_b = distance.PointOnShape2(1);
        }
        // Extrema on crossing curved faces can miss their intersection curve.
        // Measure the common solid independently of the reported distance.
        if (TopExp_Explorer(a, TopAbs_SOLID).More() && TopExp_Explorer(b, TopAbs_SOLID).More()) {
            BRepAlgoAPI_Common common;
            run_shape_operation(common, a, b, "boolean_common");
            if (!common.IsDone() || common.HasErrors() || common.Shape().IsNull()) {
                return boolean_failure(error, common, "OCCT could not compute penetration volume");
            }
            TopTools_IndexedMapOfShape solids;
            TopExp::MapShapes(common.Shape(), TopAbs_SOLID, solids);
            for (int i = 1; i <= solids.Extent(); ++i) {
                const double volume = integrated_volume(solids(i));
                if (!std::isfinite(volume) || volume < 0.0) {
                    return error.fail(-3, "OCCT could not measure a common solid");
                }
                result.penetration_volume_mm3 += volume;
            }
            if (!std::isfinite(result.penetration_volume_mm3)) {
                return error.fail(-3, "Penetration volume is not finite");
            }
            if (result.penetration_volume_mm3 > 0.0 && !result.intersects) {
                TopExp_Explorer vertices(common.Shape(), TopAbs_VERTEX);
                if (!vertices.More()) return error.fail(-3, "OCCT common solid has no witness vertex");
                witness_a = witness_b = BRep_Tool::Pnt(TopoDS::Vertex(vertices.Current()));
                result.intersects = 1;
                result.min_distance_mm = 0.0;
            }
        }
        if (!has_witness && !result.intersects) return error.fail(-3, "OCCT could not compute minimum distance");
        for (int i = 0; i < 3; ++i) {
            result.witness_a[i] = witness_a.Coord(i + 1);
            result.witness_b[i] = witness_b.Coord(i + 1);
        }
        *out = result;
        return OCCT_OK;
    } catch (...) {
        return error.exception(-3);
    }
}

int32_t occt_bridge_get_last_history(uint64_t result_shape_id, char* out_json, uint32_t out_cap) {
    const BridgeError error("get_last_history");
    if (!out_json || out_cap == 0) return error.fail(-1, "Missing history output buffer");
    out_json[0] = '\0';
    try {
        const auto record = get_record(result_shape_id);
        if (!record || !record->face_history) return error.fail(-1, "No history for this shape handle");
        const auto& json = *record->face_history;
        if (json.size() >= out_cap || json.size() > static_cast<size_t>(std::numeric_limits<int32_t>::max())) {
            return error.fail(-1, "History output buffer is too small");
        }
        std::memcpy(out_json, json.c_str(), json.size() + 1);
        return static_cast<int32_t>(json.size());
    } catch (...) {
        return error.exception(-1);
    }
}

int32_t occt_bridge_has_exact_interference() { return 1; }

int32_t occt_bridge_check_interference(uint64_t a_handle, uint64_t b_handle,
                                      double min_clearance_mm, double* out_measurement) {
    const BridgeError error("check_interference");
    if (!out_measurement || !std::isfinite(min_clearance_mm) || min_clearance_mm < 0.0) return error.fail(-1, "Invalid minimum clearance or missing measurement output");
    constexpr double volume_tolerance_mm3 = 1e-4;
    constexpr double distance_tolerance_mm = 1e-4;
    try {
        ActiveOcctOpGuard op_guard;
        TopoDS_Shape a, b;
        if (!get_shape(a_handle, a) || !get_shape(b_handle, b)) return error.fail(-1, "Invalid shape handle");
        if (!is_watertight(a) || !is_watertight(b)) return error.fail(-2, "Expected two watertight shapes");

        TopTools_ListOfShape arguments, tools;
        arguments.Append(a);
        tools.Append(b);
        BRepAlgoAPI_Common common;
        common.SetArguments(arguments);
        common.SetTools(tools);
        common.SetNonDestructive(Standard_True);
        common.SetRunParallel(should_run_occt_parallel() ? Standard_True : Standard_False);
        build_with_bridge_progress(common, "boolean_common");
        if (!common.IsDone() || common.HasErrors() || common.Shape().IsNull()) {
            return boolean_failure(error, common, "OCCT could not compute the intersection for interference");
        }

        // Only common solids contribute volume, never shared contact faces or edges.
        double volume_mm3 = 0.0;
        TopTools_IndexedMapOfShape solids;
        TopExp::MapShapes(common.Shape(), TopAbs_SOLID, solids);
        for (int index = 1; index <= solids.Extent(); ++index) {
            const auto& solid = solids(index);
            if (!is_watertight(solid)) return error.fail(-3, "Intersection solid is not watertight");
            double volume;
            if (!measure_brep_volume(solid, volume)) return error.fail(-3, "Could not measure intersection volume");
            volume_mm3 += volume;
        }
        if (!std::isfinite(volume_mm3)) return error.fail(-3, "Intersection volume is not finite");
        if (volume_mm3 > volume_tolerance_mm3) {
            *out_measurement = volume_mm3;
            return 1;
        }
        const double distance_limit = min_clearance_mm - distance_tolerance_mm;
        if (distance_limit <= 0.0) return 0; // No nonnegative distance can violate it.

        // A subthreshold common volume passes the overlap gate but still has zero clearance.
        double distance_mm = 0.0;
        if (volume_mm3 == 0.0) {
            BRepExtrema_DistShapeShape distance;
            distance.LoadS1(a);
            distance.LoadS2(b);
            if (!distance.Perform() || !distance.IsDone() || distance.NbSolution() == 0) return error.fail(-3, "OCCT could not compute clearance distance");
            distance_mm = distance.InnerSolution() ? 0.0 : distance.Value();
            if (!std::isfinite(distance_mm) || distance_mm < 0.0) return error.fail(-3, "Clearance distance is invalid");
        }
        if (distance_mm < distance_limit) {
            *out_measurement = distance_mm;
            return 2;
        }
        return 0;
    } catch (...) {
        return error.exception(-3);
    }
}

int32_t occt_bridge_measure_symmetric_difference(uint64_t candidate_handle,
                                                  uint64_t reference_handle,
                                                  OcctBridgeSymmetricDifference* out) {
    const BridgeError error("measure_symmetric_difference");
    if (!out) return error.fail(-1, "Missing symmetric difference output");
    try {
        ActiveOcctOpGuard op_guard;
        TopoDS_Shape candidate, reference;
        if (!get_shape(candidate_handle, candidate) || !get_shape(reference_handle, reference)) return error.fail(-1, "Invalid shape handle");
        if (!is_watertight(candidate) || !is_watertight(reference)) return error.fail(-2, "Expected two watertight shapes");

        TopTools_IndexedMapOfShape candidate_solids, reference_solids;
        TopExp::MapShapes(candidate, TopAbs_SOLID, candidate_solids);
        TopExp::MapShapes(reference, TopAbs_SOLID, reference_solids);
        if (candidate_solids.Extent() != 1 || reference_solids.Extent() != 1) return error.fail(-5, "Expected one solid in each shape");
        const auto& a = candidate_solids(1);
        const auto& b = reference_solids(1);
        OcctBridgeSymmetricDifference result{};
        double candidate_volume;
        if (!measure_brep_volume(a, candidate_volume) || candidate_volume <= 0.0 ||
            !measure_brep_volume(b, result.reference_volume_mm3) || result.reference_volume_mm3 <= 0.0) return error.fail(-2, "Expected finite positive input volumes");

        if (!a.IsEqual(b) &&
            (!measure_cut_volume(a, b, result.candidate_only_mm3) ||
             !measure_cut_volume(b, a, result.reference_only_mm3))) return error.fail(-3, "OCCT could not measure the two Boolean differences");
        *out = result;
        return 0;
    } catch (...) {
        return error.exception(-3);
    }
}

uint64_t occt_bridge_fillet_all(uint64_t handle, double radius) {
    return dress_up_edges<BRepFilletAPI_MakeFillet>(handle, radius, nullptr, 0, "fillet_all");
}

uint64_t occt_bridge_chamfer_all(uint64_t handle, double distance) {
    return dress_up_edges<BRepFilletAPI_MakeChamfer>(handle, distance, nullptr, 0, "chamfer_all");
}

uint64_t occt_bridge_fillet_edges(uint64_t handle, double radius, const int32_t* edge_indices,
                                  int32_t edge_count) {
    if (!edge_indices) {
        const BridgeError error("fillet_edges");
        return error.no_handle(-1, "Missing edge index array");
    }
    return dress_up_edges<BRepFilletAPI_MakeFillet>(
        handle, radius, edge_indices, edge_count, "fillet_edges");
}

uint64_t occt_bridge_chamfer_edges(uint64_t handle, double distance, const int32_t* edge_indices,
                                   int32_t edge_count) {
    if (!edge_indices) {
        const BridgeError error("chamfer_edges");
        return error.no_handle(-1, "Missing edge index array");
    }
    return dress_up_edges<BRepFilletAPI_MakeChamfer>(
        handle, distance, edge_indices, edge_count, "chamfer_edges");
}

uint64_t occt_bridge_make_cone_axis(double d1, double d2, double height,
                                    const double origin[3], const double axis[3]) {
    const BridgeError error("make_cone_axis");
    constexpr double tolerance = 1.0e-9;
    if (!std::isfinite(d1) || !std::isfinite(d2) || d1 < 0.0 || d2 < 0.0 ||
        std::max(d1, d2) <= tolerance || !std::isfinite(height) || height <= tolerance) {
        return error.no_handle(-1, "Invalid cone diameters or height");
    }
    if (!finite_xyz(origin) || (origin[0] == 0.0 && origin[1] == 0.0 && origin[2] == 0.0)) {
        return error.no_handle(-1, "Cone origin must be finite and nonzero");
    }
    try {
        const auto direction = unit_xyz(axis);
        if (!direction) return error.no_handle(-1, "Cone axis must be finite and nonzero");
        if (std::abs(d1 - d2) <= tolerance) {
            const double unit_axis[] = {direction->X(), direction->Y(), direction->Z()};
            const auto handle = occt_bridge_make_cylinder_axis(std::max(d1, d2), height, origin, unit_axis);
            if (handle != 0) return handle;
            OcctBridgeLastError cylinder_error{};
            occt_bridge_take_last_error(&cylinder_error);
            return error.no_handle(-3, cylinder_error.message);
        }
        ActiveOcctOpGuard op_guard;
        const gp_Ax2 frame(gp_Pnt(origin[0], origin[1], origin[2]), *direction);
        BRepPrimAPI_MakeCone builder(frame, d1 * 0.5, d2 * 0.5, height);
        builder.Build();
        if (!builder.IsDone()) return error.no_handle(-3, "OCCT cone builder did not complete");
        return error.handle_result(store_valid_solid(builder.Shape(), MeshOptions{}),
                                   "OCCT cone is not a valid closed solid");
    } catch (...) {
        return error.handle_exception();
    }
}

static uint64_t chamfer_edges_asymmetric_impl(
    uint64_t handle, double d1, double d2_or_angle_deg, int32_t mode,
    const int32_t* edge_indices, int32_t edge_count, const double* ref_normal, const char* op_name) {
    const BridgeError error(op_name);
    std::optional<gp_Dir> direction;
    try {
        direction = unit_xyz(ref_normal);
    } catch (...) {
        return error.handle_exception();
    }
    if (ref_normal && !direction) {
        return error.no_handle(-1, "Chamfer reference normal must be a finite nonzero direction");
    }
    if (!std::isfinite(d1) || d1 <= 0.0 || !std::isfinite(d2_or_angle_deg)) {
        return error.no_handle(-1, "Asymmetric chamfer distances/angle must be finite and positive");
    }
    if (mode == 0) {
        if (d2_or_angle_deg <= 0.0) {
            return error.no_handle(-1, "Second chamfer distance d2 must be positive");
        }
    } else if (mode == 1) {
        if (d2_or_angle_deg <= 0.0 || d2_or_angle_deg >= 90.0) {
            return error.no_handle(-1, "Chamfer angle must be strictly between 0 and 90 degrees");
        }
    } else {
        return error.no_handle(-1, "Invalid asymmetric chamfer mode (expected 0 or 1)");
    }
    return dress_up_edges_with<BRepFilletAPI_MakeChamfer>(
        handle, edge_indices, edge_count, op_name,
        [&](BRepFilletAPI_MakeChamfer& maker, const TopoDS_Edge& edge,
            const NCollection_List<TopoDS_Shape>& faces) {
            const auto ref_face = chamfer_reference_face(faces, direction);
            if (mode == 0) {
                maker.Add(d1, d2_or_angle_deg, edge, ref_face);
            } else {
                const double angle_rad = d2_or_angle_deg * (std::numbers::pi / 180.0);
                maker.AddDA(d1, angle_rad, edge, ref_face);
            }
        });
}

uint64_t occt_bridge_chamfer_edges_asymmetric(uint64_t handle, double d1, double d2_or_angle_deg,
                                              int32_t mode, const int32_t* edge_indices,
                                              int32_t edge_count) {
    return chamfer_edges_asymmetric_impl(handle, d1, d2_or_angle_deg, mode, edge_indices, edge_count,
                                       nullptr, "chamfer_edges_asymmetric");
}

uint64_t occt_bridge_chamfer_edges_asymmetric_on_face(
    uint64_t handle, double d1, double d2_or_angle_deg, int32_t mode,
    const int32_t* edge_indices, int32_t edge_count, const double ref_normal[3]) {
    return chamfer_edges_asymmetric_impl(handle, d1, d2_or_angle_deg, mode, edge_indices, edge_count,
                                       ref_normal, "chamfer_edges_asymmetric_on_face");
}

} // extern "C"

namespace {

uint64_t build_shell(const BridgeError& error, const ShapeRecord& record,
                            const TopoDS_Shape& shape, const TopTools_ListOfShape& closing_faces,
                            double thickness, bool outward, const Handle(BRepTools_History)& prior) {
    const char* failure = "OCCT shell result is not a valid closed solid";
    for (double tolerance : {1.0e-5, 1.0e-4}) {
        BRepOffsetAPI_MakeThickSolidByJoin maker;
        maker.MakeThickSolidByJoin(shape, closing_faces, outward ? thickness : -thickness, tolerance,
                                   BRepOffset_Skin, false, false,
                                   closing_faces.IsEmpty() ? GeomAbs_Intersection : GeomAbs_Arc);
        if (!maker.IsDone() || maker.Shape().IsNull()) {
            failure = shell_failure(maker.MakeOffset().Error());
            continue;
        }
        TopoDS_Shape result = maker.Shape();
        auto history = dressup_history(shape, maker, prior);
        if (closing_faces.IsEmpty()) {
            // An offset with no openings returns only the offset boundary.
            // Subtract the inner solid from the outer to retain both boundaries.
            failure = "OCCT did not produce a valid closed offset boundary";
            result = single_solid_or_shape(result);
            if (result.ShapeType() != TopAbs_SOLID) {
                TopTools_IndexedMapOfShape shells;
                TopExp::MapShapes(result, TopAbs_SHELL, shells);
                if (shells.Extent() != 1) continue;
                BRepBuilderAPI_MakeSolid solid(TopoDS::Shell(shells(1)));
                result = solid.Solid();
            }
            TopoDS_Solid oriented = TopoDS::Solid(result);
            if (!BRepLib::OrientClosedSolid(oriented)) continue;
            result = oriented;
            if (!is_valid_solid(result)) continue;
            const auto& outer = outward ? result : shape;
            const auto& inner = outward ? shape : result;
            failure = "OCCT offset boundaries have inconsistent volumes";
            if (!hollowed_by_shell(outer, inner)) continue;
            BRepAlgoAPI_Cut cavity;
            run_shape_operation(cavity, outer, inner, "boolean_cut");
            failure = "OCCT could not form a valid solid between the offset boundaries";
            if (!cavity.IsDone() || cavity.HasErrors() || !is_valid_solid(cavity.Shape()) ||
                !hollowed_by_shell(outer, cavity.Shape())) continue;
            // Integrate curved faces adaptively to compare the three volumes.
            const double outer_volume = integrated_volume(outer);
            const double residual = integrated_volume(cavity.Shape()) - (outer_volume - integrated_volume(inner));
            failure = "OCCT closed cavity does not preserve the offset volume difference";
            if (!std::isfinite(residual) || std::abs(residual) > outer_volume * 1.0e-8) continue;
            // The closed result retains the original boundary as well as the
            // offset. Compose both paths from the original input to the cut.
            Handle(BRepTools_History) retained = new BRepTools_History;
            if (!prior.IsNull()) retained->Merge(prior);
            const auto cut_history = cavity.History();
            if (!cut_history.IsNull()) {
                history->Merge(cut_history);
                retained->Merge(cut_history);
            }
            return store_with_history(record, cavity.Shape(), history, retained);
        }
        if (!is_valid_solid(result)) continue;
        if (!(outward ? thickened_outward_by_shell(shape, result) : hollowed_by_shell(shape, result))) {
            return error.no_handle(-3, shell_failure(maker.MakeOffset().Error()));
        }
        return store_with_history(record, result, history);
    }
    return error.no_handle(-3, failure);
}

// Resolve an original selection through same-domain unification.
TopoDS_Shape unified_selection(const TopoDS_Shape& selected,
                                      const TopTools_IndexedMapOfShape& unified,
                                      const Handle(BRepTools_History)& history) {
    const int unchanged = unified.FindIndex(selected);
    if (unchanged != 0) return unified(unchanged);
    TopoDS_Shape result;
    if (!history.IsNull()) {
        for (const auto& replacement : history->Modified(selected)) {
            const int index = unified.FindIndex(replacement);
            if (index == 0) continue;
            if (!result.IsNull() && !result.IsSame(unified(index))) return {};
            result = unified(index);
        }
    }
    return result;
}

} // namespace

extern "C" {

uint64_t occt_bridge_shell_faces(uint64_t target_id, double thickness_mm,
                                 const uint32_t* open_face_indices, uint32_t open_face_count,
                                 int32_t outward) {
    const BridgeError error("shell_faces");
    if (!std::isfinite(thickness_mm) || thickness_mm <= 0.0 ||
        (open_face_count != 0 && !open_face_indices)) {
        return error.no_handle(-1, "Expected positive finite thickness and an opening index array");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(target_id);
        if (!record) return error.no_handle(-1, "Invalid target handle");
        if (!is_watertight(record->shape)) return error.no_handle(-2, "Shell requires a watertight solid");
        Handle(BRepTools_History) history;
        const auto shape = unify_for_dressup(single_solid_or_shape(record->shape), history);
        TopTools_ListOfShape closing_faces;
        if (open_face_count != 0) {
            TopTools_IndexedMapOfShape original, unified, openings;
            TopExp::MapShapes(record->shape, TopAbs_FACE, original);
            TopExp::MapShapes(shape, TopAbs_FACE, unified);
            std::set<uint32_t> seen;
            for (uint32_t i = 0; i < open_face_count; ++i) {
                const uint32_t index = open_face_indices[i];
                if (index >= static_cast<uint32_t>(original.Extent()) || !seen.insert(index).second) {
                    return error.no_handle(-1, "Opening face index out of range or duplicated");
                }
                const auto face = unified_selection(original(static_cast<int>(index) + 1), unified, history);
                if (face.IsNull()) return error.no_handle(-1, "Opening face did not survive unification");
                if (!openings.Contains(face)) {
                    openings.Add(face);
                    closing_faces.Append(face);
                }
            }
        }
        return build_shell(error, *record, shape, closing_faces, thickness_mm, outward != 0, history);
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_variable_fillet_edges(uint64_t target_id, const uint32_t* edge_indices,
                                           const double* r_start_mm, const double* r_end_mm,
                                           uint32_t count) {
    const BridgeError error("variable_fillet_edges");
    if (count == 0 || !edge_indices || !r_start_mm || !r_end_mm) {
        return error.no_handle(-1, "Expected edge indices and paired start and end radii");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(target_id);
        if (!record) return error.no_handle(-1, "Invalid target handle");
        if (!is_watertight(record->shape)) return error.no_handle(-2, "Fillet requires a watertight solid");
        Handle(BRepTools_History) history;
        const auto shape = unify_for_dressup(single_solid_or_shape(record->shape), history);
        TopTools_IndexedMapOfShape original, unified, selected;
        TopExp::MapShapes(record->shape, TopAbs_EDGE, original);
        TopExp::MapShapes(shape, TopAbs_EDGE, unified);
        EdgeFaceMap edge_faces;
        TopExp::MapShapesAndUniqueAncestors(shape, TopAbs_EDGE, TopAbs_FACE, edge_faces);
        BRepFilletAPI_MakeFillet maker(shape);
        for (uint32_t i = 0; i < count; ++i) {
            const uint32_t index = edge_indices[i];
            double start = r_start_mm[i], end = r_end_mm[i];
            if (index >= static_cast<uint32_t>(original.Extent()) ||
                !std::isfinite(start) || !std::isfinite(end) || start <= 0.0 || end <= 0.0) {
                return error.no_handle(-1, "Expected a valid edge index and positive finite radii");
            }
            const auto& source = original(static_cast<int>(index) + 1);
            const auto mapped = unified_selection(source, unified, history);
            if (mapped.IsNull() || selected.Contains(mapped)) {
                return error.no_handle(-1, "Selected edges must map to distinct unified edges");
            }
            selected.Add(mapped);
            const auto& edge = TopoDS::Edge(mapped);
            const int ancestor = edge_faces.FindIndex(edge);
            if (ancestor == 0 || !is_sharp_edge(edge, edge_faces.FindFromIndex(ancestor))) {
                return error.no_handle(-1, "Selected edge is not a sharp feature edge");
            }
            int contour = maker.Contour(edge);
            if (contour == 0) {
                maker.Add(start, end, edge);
                contour = maker.Contour(edge);
            }
            if (contour == 0) return error.no_handle(-3, "OCCT could not add a fillet contour");
            const int edge_count = maker.NbEdges(contour);
            if (edge_count == 1 && maker.Closed(contour) && start != end) {
                return error.no_handle(-1, "A closed edge requires matching end radii");
            }
            // The indexed endpoints follow the original curve's parameters.
            // OCCT's radius law follows its traversal of the tangent contour.
            const auto first = TopExp::FirstVertex(TopoDS::Edge(source));
            for (int j = 1; j <= edge_count; ++j) {
                const auto& contour_edge = maker.Edge(contour, j);
                if (!contour_edge.IsSame(edge)) continue;
                const auto from = j == 1 ? maker.FirstVertex(contour) : TopExp::FirstVertex(contour_edge, true);
                const auto to = j == edge_count ? maker.LastVertex(contour) : TopExp::LastVertex(contour_edge, true);
                if (!first.IsNull() && !from.IsNull() && !to.IsNull()) {
                    const auto point = BRep_Tool::Pnt(first);
                    if (point.SquareDistance(BRep_Tool::Pnt(to)) < point.SquareDistance(BRep_Tool::Pnt(from))) {
                        std::swap(start, end);
                    }
                }
                maker.SetRadius(start, end, contour, j);
                break;
            }
        }
        build_with_bridge_progress(maker, "variable_fillet_edges");
        if (!maker.IsDone()) return error.no_handle(-3, fillet_failure(maker));
        if (!changed_by_dressup(shape, maker.Shape()) || !is_valid_solid(maker.Shape())) {
            return error.no_handle(-3, "OCCT variable fillet did not produce a valid modified solid");
        }
        return store_with_history(*record, maker.Shape(), dressup_history(shape, maker, history));
    } catch (...) {
        return error.handle_exception();
    }
}

static uint64_t shell_directed_impl(
    const BridgeError& error,
    uint64_t handle,
    double thickness,
    double open_nx,
    double open_ny,
    double open_nz,
    int32_t outward) {
    if (handle == 0 || !std::isfinite(thickness) || thickness <= 0.0 ||
        !std::isfinite(open_nx) || !std::isfinite(open_ny) || !std::isfinite(open_nz)) {
        return error.no_handle(-1, "Invalid shape handle or shell thickness");
    }
    const double norm_len = std::sqrt(open_nx * open_nx + open_ny * open_ny + open_nz * open_nz);
    if (!std::isfinite(norm_len) || norm_len <= 1.0e-12) {
        return error.no_handle(-1, "Shell opening direction must have a finite nonzero length");
    }
    try {
        const gp_Vec target_dir(open_nx / norm_len, open_ny / norm_len, open_nz / norm_len);
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record || !is_watertight(record->shape)) {
            return error.no_handle(-2, "Shell requires a valid watertight solid");
        }
        Handle(BRepTools_History) history;
        const TopoDS_Shape shape = unify_for_dressup(single_solid_or_shape(record->shape), history);

        TopoDS_Face best_face;
        double best_dot = -2.0;
        for (TopExp_Explorer exp(shape, TopAbs_FACE); exp.More(); exp.Next()) {
            const auto& face = TopoDS::Face(exp.Current());
            const auto normal = midpoint_face_normal(face);
            const double dot = normal ? gp_Vec(*normal).Dot(target_dir) : -2.0;
            if (dot > best_dot) {
                best_dot = dot;
                best_face = face;
            }
        }

        // Never open an arbitrary face: the opening must face the requested direction.
        if (best_face.IsNull() || best_dot < 0.9) {
            return error.no_handle(-3, "Shape has no face aligned with the shell opening normal");
        }

        TopTools_ListOfShape closing_faces;
        closing_faces.Append(best_face);

        return build_shell(error, *record, shape, closing_faces, thickness, outward != 0, history);
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_shell_directed(
    uint64_t handle,
    double thickness,
    double open_nx,
    double open_ny,
    double open_nz,
    int32_t outward) {
    const BridgeError error("shell_directed");
    return shell_directed_impl(error, handle, thickness, open_nx, open_ny, open_nz, outward);
}

uint64_t occt_bridge_shell(
    uint64_t handle,
    double thickness,
    double open_nx,
    double open_ny,
    double open_nz) {
    const BridgeError error("shell");
    return shell_directed_impl(error, handle, thickness, open_nx, open_ny, open_nz, 0);
}

uint64_t occt_bridge_extrude_polygon(
    int plane_code,
    const double* xy_pairs,
    int point_count,
    double height,
    int symmetric) {
    const BridgeError error("extrude_polygon");
    if (!is_valid_polygon_params(plane_code, xy_pairs, point_count, height)) {
        return error.no_handle(-1, "Invalid extrusion plane, polygon, or height");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const double z0 = (symmetric != 0) ? (-0.5 * height) : 0.0;
        const auto face = make_polygon_face(plane_code, xy_pairs, point_count, z0);
        if (face.IsNull()) return error.no_handle(-3, "OCCT could not construct the extrusion profile");

        const gp_Vec extrude_vec = map_plane_extrude_vec(plane_code, height);
        BRepPrimAPI_MakePrism prism(face, extrude_vec);
        prism.Build();
        if (!prism.IsDone()) {
            return error.no_handle(-3, "OCCT prism builder did not complete");
        }
        return error.handle_result(store_shape(prism.Shape()), "OCCT prism builder produced no shape");
    } catch (...) {
        return error.handle_exception();
    }
}

int32_t occt_bridge_check(uint64_t handle, OcctBridgeMetrics* out_metrics) {
    const BridgeError error("check");
    if (!out_metrics) {
        return error.fail(-1, "Missing metrics output");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-2, "Invalid shape handle");
        const auto& shape = record->shape;

        *out_metrics = {};
        // Reuse the import validation for stored roots and components, including
        // rigid placements. Shapes without a known result run the regular check.
        out_metrics->watertight = record->imported_watertight >= 0
            ? record->imported_watertight : (is_watertight(shape) ? 1 : 0);

        if (record->components.size() > 64) {
            // Prototype-cached metrics for large assemblies: compute exact volume and
            // local AABB once per unique prototype instead of re-integrating and running
            // AddOptimal across thousands of repeated instances.
            struct ProtoMetrics {
                double volume = 0.0;
                bool has_box = false;
                double bmin[3]{0.0, 0.0, 0.0};
                double bmax[3]{0.0, 0.0, 0.0};
            };
            std::map<PreparedProtoKey, ProtoMetrics> pcache;
            double total_vol = 0.0;
            double gmin[3]{std::numeric_limits<double>::infinity(),
                           std::numeric_limits<double>::infinity(),
                           std::numeric_limits<double>::infinity()};
            double gmax[3]{-std::numeric_limits<double>::infinity(),
                           -std::numeric_limits<double>::infinity(),
                           -std::numeric_limits<double>::infinity()};
            bool any_box = false;
            for (const auto& comp : record->components) {
                if (comp.local_shape.IsNull()) continue;
                const PreparedProtoKey key{
                    comp.local_shape.TShape().get(),
                    static_cast<int>(comp.local_shape.Orientation())
                };
                auto it = pcache.find(key);
                if (it == pcache.end()) {
                    ProtoMetrics pm{};
                    if (out_metrics->watertight) {
                        GProp_GProps vp;
                        BRepGProp::VolumeProperties(comp.local_shape, vp, 1.0e-5, Standard_True);
                        if (std::isfinite(vp.Mass()) && vp.Mass() > 0.0) pm.volume = vp.Mass();
                    }
                    Bnd_Box lbox;
                    if (count_subshapes(comp.local_shape, TopAbs_FACE) > 250) {
                        BRepBndLib::Add(comp.local_shape, lbox);
                    } else {
                        BRepBndLib::AddOptimal(comp.local_shape, lbox, Standard_False, Standard_False);
                        if (lbox.IsVoid()) BRepBndLib::Add(comp.local_shape, lbox);
                    }
                    if (!lbox.IsVoid()) {
                        lbox.Get(pm.bmin[0], pm.bmin[1], pm.bmin[2], pm.bmax[0], pm.bmax[1], pm.bmax[2]);
                        pm.has_box = true;
                    }
                    it = pcache.emplace(key, pm).first;
                }
                total_vol += it->second.volume;
                if (it->second.has_box) {
                    const gp_Trsf& tr = comp.world.Transformation();
                    for (int ix = 0; ix < 2; ++ix) {
                        const double x = ix == 0 ? it->second.bmin[0] : it->second.bmax[0];
                        for (int iy = 0; iy < 2; ++iy) {
                            const double y = iy == 0 ? it->second.bmin[1] : it->second.bmax[1];
                            for (int iz = 0; iz < 2; ++iz) {
                                const double z = iz == 0 ? it->second.bmin[2] : it->second.bmax[2];
                                const gp_Pnt p = gp_Pnt(x, y, z).Transformed(tr);
                                gmin[0] = std::min(gmin[0], p.X());
                                gmin[1] = std::min(gmin[1], p.Y());
                                gmin[2] = std::min(gmin[2], p.Z());
                                gmax[0] = std::max(gmax[0], p.X());
                                gmax[1] = std::max(gmax[1], p.Y());
                                gmax[2] = std::max(gmax[2], p.Z());
                                any_box = true;
                            }
                        }
                    }
                }
            }
            out_metrics->volume_mm3 = total_vol;
            if (out_metrics->watertight &&
                (!std::isfinite(out_metrics->volume_mm3) || out_metrics->volume_mm3 <= 0.0)) {
                out_metrics->watertight = 0;
                out_metrics->volume_mm3 = 0.0;
            }
            if (any_box) {
                for (int a = 0; a < 3; ++a) {
                    out_metrics->bbox.min[a] = gmin[a];
                    out_metrics->bbox.max[a] = gmax[a];
                }
            }
            out_metrics->face_count = count_subshapes(shape, TopAbs_FACE);
        } else {
            const int32_t face_count = count_subshapes(shape, TopAbs_FACE);
            out_metrics->face_count = face_count;
            GProp_GProps vol_props;
            // Adaptive integration uses tighter precision for simple analytic bodies and
            // balanced quadrature for large industrial B-Rep parts.
            if (out_metrics->watertight) {
                const double vol_eps = (face_count > 128) ? 1.0e-5 : 1.0e-9;
                BRepGProp::VolumeProperties(shape, vol_props, vol_eps, Standard_True);
            }
            out_metrics->volume_mm3 = vol_props.Mass();
            if (out_metrics->watertight &&
                (!std::isfinite(out_metrics->volume_mm3) || out_metrics->volume_mm3 <= 0.0)) {
                out_metrics->watertight = 0;
                out_metrics->volume_mm3 = 0.0;
            }

            Bnd_Box box;
            if (face_count > 250) {
                BRepBndLib::Add(shape, box);
            } else {
                BRepBndLib::AddOptimal(shape, box, Standard_False, Standard_False);
                if (box.IsVoid()) BRepBndLib::Add(shape, box);
            }
            if (!box.IsVoid()) {
                double xmin, ymin, zmin, xmax, ymax, zmax;
                box.Get(xmin, ymin, zmin, xmax, ymax, zmax);
                out_metrics->bbox.min[0] = xmin;
                out_metrics->bbox.min[1] = ymin;
                out_metrics->bbox.min[2] = zmin;
                out_metrics->bbox.max[0] = xmax;
                out_metrics->bbox.max[1] = ymax;
                out_metrics->bbox.max[2] = zmax;
            }
        }

        out_metrics->edge_count = count_subshapes(shape, TopAbs_EDGE);
        if (out_metrics->watertight && out_metrics->face_count <= kCheckerSIFaceLimit &&
            has_brep_self_intersection(shape)) {
            out_metrics->watertight = 0;
            out_metrics->volume_mm3 = 0.0;
        }
        return 0;
    } catch (...) {
        return error.exception(-4, -3);
    }
}

int32_t occt_bridge_check_diagnostics(uint64_t handle, OcctBrepDiagnostics* out_diag) {
    const BridgeError error("check_diagnostics");
    if (!out_diag) return error.fail(-1, "Missing B-Rep diagnostics output");
    *out_diag = {};
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-2, "Invalid shape handle");
        const auto& shape = record->shape;

        OcctBrepDiagnostics diag{};
        diag.default_valid = BRepCheck_Analyzer(shape).IsValid();
        diag.exact_valid = BRepCheck_Analyzer(shape, true, false, true).IsValid();
        SolidStatus topology;
        inspect_topology(shape, topology);
        diag.open_shell_count = topology.open_shell_count;
        diag.closed_shells = topology.has_shell && topology.open_shell_count == 0;
        diag.manifold_edges = count_subshapes(shape, TopAbs_EDGE) > 0 && has_manifold_edges(shape);
        if (topology.has_solid && diag.closed_shells) {
            diag.measured_volume_mm3 = integrated_volume(shape);
        }

        std::string summary;
        const auto add_issue = [&](std::string_view issue) {
            if (!summary.empty()) summary += "; ";
            summary += issue;
        };
        if (!diag.default_valid) add_issue("BRepCheck invalid");
        if (!diag.exact_valid) add_issue("Exact BRepCheck invalid");
        if (!diag.closed_shells) add_issue("Missing or open shells");
        if (!diag.manifold_edges) add_issue("Non-manifold or missing edges");
        if (!topology.has_solid) add_issue("No solid");
        else if (diag.closed_shells && !(std::isfinite(diag.measured_volume_mm3) &&
                                          diag.measured_volume_mm3 > 0.0)) add_issue("No positive finite volume");

        TopTools_IndexedMapOfShape solids;
        TopExp::MapShapes(shape, TopAbs_SOLID, solids);
        if (solids.Extent() > 1) {
            std::map<PreparedProtoKey, std::optional<int32_t>> checked_prototypes;
            int32_t skipped_solids = 0;
            int64_t self_intersection_pairs = 0;
            bool checker_failed = false;
            for (int i = 1; i <= solids.Extent(); ++i) {
                const auto& solid = solids(i);
                if (count_subshapes(solid, TopAbs_FACE) > kCheckerSIFaceLimit) {
                    ++skipped_solids;
                    continue;
                }
                const PreparedProtoKey key{solid.TShape().get(), static_cast<int>(solid.Orientation())};
                auto [it, inserted] = checked_prototypes.try_emplace(key);
                if (inserted) it->second = checker_interference_pairs(solid.Located(TopLoc_Location()));
                checker_failed |= !it->second.has_value();
                self_intersection_pairs += it->second.value_or(0);
            }
            diag.self_intersection_pairs = static_cast<int32_t>(
                std::min<int64_t>(self_intersection_pairs, std::numeric_limits<int32_t>::max()));
            if (checker_failed) add_issue("CheckerSI failed");
            else if (diag.self_intersection_pairs > 0) add_issue("Solid self-interference");
            if (skipped_solids > 0) add_issue("CheckerSI skipped on solid(s) with more than 256 faces");
            if (solids.Extent() <= 256) {
                diag.has_solid_overlap = has_positive_solid_overlap(shape);
            } else {
                add_issue("Solid overlap check skipped (more than 256 solids)");
            }
        } else if (count_subshapes(shape, TopAbs_FACE) <= kCheckerSIFaceLimit) {
            const auto pairs = checker_interference_pairs(shape);
            if (!pairs) add_issue("CheckerSI failed");
            diag.self_intersection_pairs = pairs.value_or(0);
            if (shape.ShapeType() != TopAbs_SOLID) {
                // Check positive common volume even when there is no boundary crossing (containment).
                diag.has_solid_overlap = has_positive_solid_overlap(shape);
            }
            if (diag.self_intersection_pairs > 0) {
                if (shape.ShapeType() == TopAbs_SOLID || solid_has_self_intersection(shape)) {
                    add_issue("Solid self-interference");
                } else if (!diag.has_solid_overlap) {
                    add_issue("CheckerSI reported boundary interference");
                }
            }
        } else {
            add_issue("CheckerSI skipped (more than 256 faces)");
        }
        if (diag.has_solid_overlap) add_issue("Solids overlap");
        copy_utf8(diag.summary, sizeof diag.summary, summary);
        *out_diag = diag;
        return OCCT_OK;
    } catch (...) {
        return error.exception(-4, -3);
    }
}

int32_t occt_bridge_check_assembly_interferences(
    uint64_t handle, double min_clearance_mm, OcctAssemblyInterference* out_pairs, int32_t max_pairs) {
    const BridgeError error("check_assembly_interferences");
    if (!valid_interference_args(min_clearance_mm, out_pairs, max_pairs)) {
        return error.fail(-1, "Invalid minimum clearance or output buffer");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-2, "Invalid shape handle");

        struct Body {
            TopoDS_Shape shape;
            std::string name;
            Bnd_Box tight;
            Bnd_Box enlarged;
        };
        std::vector<Body> bodies;
        if (record->components.size() > 1) {
            for (const auto& comp : record->components) {
                const auto& desc = comp.descriptor;
                std::string name = desc.part_name[0] ? desc.part_name : desc.component_id;
                if (name.empty()) name = "body_" + std::to_string(bodies.size());
                bodies.push_back({comp.local_shape.Located(comp.world), std::move(name), {}, {}});
            }
        } else {
            TopTools_IndexedMapOfShape solids;
            TopExp::MapShapes(record->shape, TopAbs_SOLID, solids);
            for (int i = 1; i <= solids.Extent(); ++i) {
                bodies.push_back({solids(i), "solid_" + std::to_string(i - 1), {}, {}});
            }
        }
        if (bodies.size() < 2) return 0;

        constexpr double overlap_threshold_mm3 = 1.0e-4;
        constexpr double clearance_tolerance_mm = 1.0e-4;
        for (auto& body : bodies) {
            if (!is_watertight(body.shape)) {
                return error.fail(-2, "Expected watertight solids for assembly interference check");
            }
            BRepBndLib::Add(body.shape, body.tight, Standard_False);
            body.enlarged = body.tight;
            body.enlarged.Enlarge(std::max(min_clearance_mm, clearance_tolerance_mm));
        }

        std::vector<OcctAssemblyInterference> pairs;
        for (size_t i = 0; i < bodies.size(); ++i) {
            const auto& a = bodies[i];
            for (size_t j = i + 1; j < bodies.size(); ++j) {
                const auto& b = bodies[j];
                if (a.enlarged.IsOut(b.enlarged)) continue;
                double volume_mm3 = 0.0;
                if (!a.tight.IsOut(b.tight)) {
                    const auto volume = common_solid_volume(a.shape, b.shape);
                    if (!volume) return error.fail(-3, "Could not measure common solid volume");
                    volume_mm3 = *volume;
                }

                OcctAssemblyInterference pair{};
                if (volume_mm3 > overlap_threshold_mm3) {
                    pair.kind = 1;
                    pair.overlap_volume_mm3 = volume_mm3;
                } else if (min_clearance_mm > clearance_tolerance_mm) {
                    double distance_mm = 0.0;
                    if (volume_mm3 == 0.0) {
                        BRepExtrema_DistShapeShape distance(a.shape, b.shape);
                        if (!distance.IsDone()) return error.fail(-3, "Could not measure body clearance");
                        distance_mm = distance.InnerSolution() ? 0.0 : distance.Value();
                        if (!std::isfinite(distance_mm) || distance_mm < 0.0) {
                            return error.fail(-3, "Invalid measured body clearance");
                        }
                    }
                    if (distance_mm >= min_clearance_mm - clearance_tolerance_mm) continue;
                    pair.kind = 2;
                    pair.clearance_mm = distance_mm;
                } else {
                    continue;
                }
                if (pairs.size() == static_cast<size_t>(std::numeric_limits<int32_t>::max()) ||
                    j > static_cast<size_t>(std::numeric_limits<int32_t>::max())) {
                    return error.fail(-3, "Too many assembly interferences or bodies");
                }
                pair.body_a = static_cast<int32_t>(i);
                pair.body_b = static_cast<int32_t>(j);
                copy_utf8(pair.name_a, sizeof pair.name_a, a.name);
                copy_utf8(pair.name_b, sizeof pair.name_b, b.name);
                pairs.push_back(pair);
            }
        }
        std::sort(pairs.begin(), pairs.end(), [](const auto& a, const auto& b) {
            if (a.kind != b.kind) return a.kind < b.kind;
            if (a.overlap_volume_mm3 != b.overlap_volume_mm3) return a.overlap_volume_mm3 > b.overlap_volume_mm3;
            if (a.clearance_mm != b.clearance_mm) return a.clearance_mm < b.clearance_mm;
            if (a.body_a != b.body_a) return a.body_a < b.body_a;
            return a.body_b < b.body_b;
        });
        const auto total = static_cast<int32_t>(pairs.size());
        if (out_pairs && max_pairs > 0) std::copy_n(pairs.begin(), std::min(total, max_pairs), out_pairs);
        return total;
    } catch (...) {
        return error.exception(-3);
    }
}

int32_t occt_bridge_classify_point_in_solid(uint64_t handle, const double point_mm[3], double tol_mm) {
    const BridgeError error("classify_point_in_solid");
    if (!finite_xyz(point_mm) || !std::isfinite(tol_mm) || tol_mm < 0.0) {
        return error.fail(-1, "Point and tolerance must be finite, and tolerance must be nonnegative");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-1, "Invalid shape handle");
        const gp_Pnt point(point_mm[0], point_mm[1], point_mm[2]);
        bool unknown = false;
        // The explorer also yields the root when it is itself a solid.
        TopExp_Explorer solids(record->shape, TopAbs_SOLID);
        if (!solids.More()) return error.fail(-1, "Shape contains no solid");
        for (; solids.More(); solids.Next()) {
            const BRepClass3d_SolidClassifier classifier(solids.Current(), point, tol_mm);
            const auto state = classifier.State();
            if (state == TopAbs_IN || state == TopAbs_ON) return 1;
            unknown |= state != TopAbs_OUT;
        }
        return unknown ? error.fail(-3, "OCCT could not classify the point") : 0;
    } catch (...) {
        return error.exception(-3);
    }
}

namespace {

// STEPCAF uses process-wide settings. Use only while holding g_step_io_mutex,
// after writer construction initializes the parameters.
class ScopedStepWriteSettings {
public:
    ~ScopedStepWriteSettings() {
        Interface_Static::SetCVal("write.step.schema", schema_.c_str());
        Interface_Static::SetIVal("write.precision.mode", precision_mode_);
        Interface_Static::SetRVal("write.precision.val", precision_value_);
    }

    bool apply() const {
        // Keep file uncertainty tight. STEP transfer can still underestimate
        // individual edge tolerances, which are reconciled after import.
        return Interface_Static::SetCVal("write.step.schema", "AP242DIS") &&
               Interface_Static::SetIVal("write.precision.mode", -1) &&
               Interface_Static::SetRVal("write.precision.val", 1.0e-6);
    }

private:
    std::string schema_ = Interface_Static::CVal("write.step.schema");
    int precision_mode_ = Interface_Static::IVal("write.precision.mode");
    double precision_value_ = Interface_Static::RVal("write.precision.val");
};

} // namespace

static int32_t export_step_impl(const BridgeError& error, uint64_t handle,
                                const char* path_utf8, const char* name_utf8);

int32_t occt_bridge_export_step(uint64_t handle, const char* path_utf8) {
    const BridgeError error("export_step");
    return export_step_impl(error, handle, path_utf8, nullptr);
}

int32_t occt_bridge_export_iges(uint64_t handle, const char* path) {
    const BridgeError error("export_iges");
    if (!path || !*path) return error.fail(-1, "Missing IGES output path");
    try {
        ActiveOcctOpGuard op_guard;
        TopoDS_Shape shape;
        if (!get_shape(handle, shape)) return error.fail(-2, "Invalid shape handle");

        // STEP and IGES share process-wide exchange settings and messengers.
        std::lock_guard<std::mutex> exchange_lock(g_step_io_mutex);
        const QuietExchangeTranslation quiet;
        IGESControl_Controller::Init();
        IGESControl_Writer writer("MM", 1); // Mode 1 writes B-Rep solids.
        if (!writer.AddShape(shape)) {
            return error.fail(-3, quiet.format_failure("OCCT could not transfer the shape for IGES export"));
        }
        writer.ComputeModel();
        return writer.Write(path) ? OCCT_OK : error.fail(-4, "Could not write IGES output file");
    } catch (...) {
        return error.exception(-3);
    }
}

int32_t occt_bridge_volume_centroid(uint64_t handle, double out_mm[3]) {
    const BridgeError error("volume_centroid");
    if (!out_mm) return error.fail(-1, "Missing centroid output");
    try {
        ActiveOcctOpGuard op_guard;
        TopoDS_Shape shape;
        if (!get_shape(handle, shape) || !is_watertight(shape)) return error.fail(-2, "Invalid handle or shape is not watertight");
        GProp_GProps props;
        BRepGProp::VolumeProperties(shape, props, Standard_True);
        if (!std::isfinite(props.Mass()) || props.Mass() <= 0.0) return error.fail(-2, "Shape has no finite positive volume");
        const gp_Pnt center = props.CentreOfMass();
        if (!std::isfinite(center.X()) || !std::isfinite(center.Y()) || !std::isfinite(center.Z())) {
            return error.fail(-2, "Centroid coordinates are not finite");
        }
        out_mm[0] = center.X();
        out_mm[1] = center.Y();
        out_mm[2] = center.Z();
        return 0;
    } catch (...) {
        return error.exception(-4, -3);
    }
}

int32_t occt_bridge_export_step_named(uint64_t handle, const char* path_utf8, const char* name_utf8) {
    const BridgeError error("export_step_named");
    return export_step_impl(error, handle, path_utf8, name_utf8);
}

static int32_t export_step_impl(const BridgeError& error, uint64_t handle,
                                const char* path_utf8, const char* name_utf8) {
    if (!path_utf8) {
        return error.fail(-1, "Missing STEP output path");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) {
            return error.fail(-2, "Invalid shape handle");
        }
        const TopoDS_Shape& shape = record->shape;

        std::lock_guard<std::mutex> step_lock(g_step_io_mutex);
        Handle(TDocStd_Document) doc = new TDocStd_Document("MDTV-XCAF");
        Handle(XCAFDoc_ShapeTool) shape_tool = XCAFDoc_DocumentTool::ShapeTool(doc->Main());
        const bool name_product = name_utf8 && *name_utf8;
        if (record->components.size() > 1) {
            // Preserve component hierarchy, part names, and prototype sharing when
            // exporting multi-component assemblies (avoids duplicating repeated parts).
            const TDF_Label root = shape_tool->NewShape();
            if (name_product) {
                TDataStd_Name::Set(root, TCollection_ExtendedString(name_utf8, Standard_True));
            }
            std::map<PreparedProtoKey, TDF_Label> proto_labels;
            for (const auto& comp : record->components) {
                if (comp.local_shape.IsNull()) continue;
                const PreparedProtoKey key{
                    comp.local_shape.TShape().get(),
                    static_cast<int>(comp.local_shape.Orientation())
                };
                auto it = proto_labels.find(key);
                if (it == proto_labels.end()) {
                    const TDF_Label proto = shape_tool->AddShape(comp.local_shape, Standard_False);
                    if (comp.descriptor.part_name[0] != '\0') {
                        TDataStd_Name::Set(
                            proto,
                            TCollection_ExtendedString(comp.descriptor.part_name, Standard_True));
                    }
                    it = proto_labels.emplace(key, proto).first;
                }
                const TDF_Label inst = shape_tool->AddComponent(root, it->second, comp.world);
                if (comp.descriptor.part_name[0] != '\0') {
                    TDataStd_Name::Set(
                        inst,
                        TCollection_ExtendedString(comp.descriptor.part_name, Standard_True));
                }
            }
            shape_tool->UpdateAssemblies();
        } else {
            // Preserve world placement when exporting a standalone located shape
            // (e.g. an individual split solid extracted from an assembly component):
            // XCAF's AddShape(shape, false) strips a top-level TopLoc_Location.
            TopoDS_Shape export_shape = shape;
            bool baked_location = true;
            if (!export_shape.Location().IsIdentity()) {
                try {
                    const gp_Trsf trsf = export_shape.Location().Transformation();
                    const TopoDS_Shape unlocated = export_shape.Located(TopLoc_Location());
                    BRepBuilderAPI_Transform xform(unlocated, trsf, Standard_True);
                    if (xform.IsDone() && !xform.Shape().IsNull()) {
                        export_shape = xform.Shape();
                    } else {
                        baked_location = false;
                    }
                } catch (...) {
                    baked_location = false;
                }
            }
            if (!baked_location) {
                const TopLoc_Location loc = shape.Location();
                const TopoDS_Shape unlocated = shape.Located(TopLoc_Location());
                const TDF_Label root = shape_tool->NewShape();
                const TDF_Label proto = shape_tool->AddShape(unlocated, Standard_False);
                const TDF_Label inst = shape_tool->AddComponent(root, proto, loc);
                if (name_product) {
                    const TCollection_ExtendedString ext(name_utf8, Standard_True);
                    TDataStd_Name::Set(root, ext);
                    TDataStd_Name::Set(proto, ext);
                    TDataStd_Name::Set(inst, ext);
                }
                shape_tool->UpdateAssemblies();
            } else {
                // Boolean operators may wrap a single solid in a compound. Keep its
                // product name on the solid instead of naming a synthetic assembly.
                const bool as_assembly = !name_product || count_subshapes(export_shape, TopAbs_SOLID) != 1;
                const TDF_Label label = shape_tool->AddShape(export_shape, as_assembly);
                if (name_product) {
                    TDataStd_Name::Set(label, TCollection_ExtendedString(name_utf8, Standard_True));
                }
            }
        }

        const QuietExchangeTranslation quiet;
        STEPCAFControl_Writer writer;
        writer.SetNameMode(Standard_True);
        const ScopedStepWriteSettings settings;
        if (!settings.apply()) {
            return error.fail(-3, quiet.format_failure("OCCT rejected the STEP writer settings"));
        }
        const std::string detail = path_filename_utf8(utf8_path(path_utf8));
        emit_bridge_progress("export_step_transfer", detail.c_str(), 0.0);
        const BridgeProgressGuard export_progress("export_step_transfer", detail);
        if (!export_progress.run([&](const Message_ProgressRange& range) {
                return writer.Transfer(doc, STEPControl_AsIs, nullptr, range);
            })) {
            return error.fail(-3, quiet.format_failure("OCCT could not transfer the shape for STEP export"));
        }
        emit_bridge_progress("export_step_transfer", detail.c_str(), 1.0);
        emit_bridge_progress("export_step_write", detail.c_str(), -1.0);
        export_progress.check_cancelled();
        const IFSelect_ReturnStatus status = writer.Write(path_utf8);
        if (status == IFSelect_RetDone) {
            emit_bridge_progress("export_step_write", detail.c_str(), 1.0);
        }
        return status == IFSelect_RetDone
            ? OCCT_OK
            : error.fail(-4, quiet.format_failure(step_write_failure(status)));
    } catch (...) {
        return error.exception(-6, -5);
    }
}

static int32_t export_step_assembly_impl(const BridgeError& error, int32_t count,
                                           const uint64_t* handles, const char* const* names_utf8,
                                           const double* colors_rgba,
                                           const char* assembly_name_utf8, const char* path_utf8) {
    if (count < 1 || !handles || !names_utf8 || !path_utf8 || !assembly_name_utf8 ||
        !*assembly_name_utf8) {
        return error.fail(-1, "Assembly export needs components, names, an assembly name and a path");
    }
    for (int32_t i = 0; i < count; ++i) {
        if (!names_utf8[i] || !*names_utf8[i]) {
            return error.fail(-1, "Assembly component names must be non-empty");
        }
        if (colors_rgba != nullptr) {
            const double* rgba = colors_rgba + 4 * static_cast<size_t>(i);
            for (int c = 0; c < 4; ++c) {
                if (!std::isfinite(rgba[c]) || rgba[c] < 0.0 || rgba[c] > 1.0) {
                    return error.fail(-1, "Assembly component RGBA colors must be finite values in [0, 1]");
                }
            }
        }
    }
    try {
        ActiveOcctOpGuard op_guard;
        std::vector<TopoDS_Shape> parts;
        parts.reserve(static_cast<size_t>(count));
        for (int32_t i = 0; i < count; ++i) {
            TopoDS_Shape shape;
            if (!get_shape(handles[i], shape) || shape.IsNull()) {
                return error.fail(-2, "Invalid assembly component handle");
            }
            parts.push_back(single_solid_or_shape(shape));
        }

        std::lock_guard<std::mutex> step_lock(g_step_io_mutex);
        Handle(TDocStd_Document) doc = new TDocStd_Document("MDTV-XCAF");
        Handle(XCAFDoc_ShapeTool) shape_tool = XCAFDoc_DocumentTool::ShapeTool(doc->Main());
        Handle(XCAFDoc_ColorTool) color_tool =
            colors_rgba != nullptr ? XCAFDoc_DocumentTool::ColorTool(doc->Main())
                                   : Handle(XCAFDoc_ColorTool)();
        const TDF_Label root = shape_tool->NewShape();
        TDataStd_Name::Set(root, TCollection_ExtendedString(assembly_name_utf8, Standard_True));
        std::map<PreparedProtoKey, TDF_Label> prototypes;
        for (int32_t i = 0; i < count; ++i) {
            const TopoDS_Shape& shape = parts[static_cast<size_t>(i)];
            const TCollection_ExtendedString name(names_utf8[i], Standard_True);
            // The part keeps the exact geometry; its placement becomes the
            // component location, so instances stay explicit in the STEP file.
            const PreparedProtoKey key{shape.TShape().get(), static_cast<int>(shape.Orientation())};
            auto [prototype, inserted] = prototypes.try_emplace(key);
            if (inserted) {
                prototype->second = shape_tool->AddShape(shape.Located(TopLoc_Location()), Standard_False);
                if (prototype->second.IsNull()) return error.fail(-3, "OCCT could not add a prototype");
                TDataStd_Name::Set(prototype->second, name);
            }
            const TDF_Label component = shape_tool->AddComponent(root, prototype->second, shape.Location());
            if (component.IsNull()) {
                return error.fail(-3, "OCCT could not add an assembly component");
            }
            TDataStd_Name::Set(component, name);
            if (!color_tool.IsNull()) {
                const double* rgba = colors_rgba + 4 * static_cast<size_t>(i);
                const Quantity_ColorRGBA color(
                    static_cast<float>(rgba[0]),
                    static_cast<float>(rgba[1]),
                    static_cast<float>(rgba[2]),
                    static_cast<float>(rgba[3]));
                color_tool->SetColor(component, color, XCAFDoc_ColorSurf);
            }
        }
        shape_tool->UpdateAssemblies();

        const QuietExchangeTranslation quiet;
        STEPCAFControl_Writer writer;
        writer.SetNameMode(Standard_True);
        writer.SetColorMode(Standard_True);
        const ScopedStepWriteSettings settings;
        if (!settings.apply()) {
            return error.fail(-3, quiet.format_failure("OCCT rejected the STEP writer settings"));
        }
        const std::string detail = path_filename_utf8(utf8_path(path_utf8));
        emit_bridge_progress("export_step_transfer", detail.c_str(), 0.0);
        const BridgeProgressGuard export_progress("export_step_transfer", detail);
        if (!export_progress.run([&](const Message_ProgressRange& range) {
                return writer.Transfer(doc, STEPControl_AsIs, nullptr, range);
            })) {
            return error.fail(-3, quiet.format_failure("OCCT could not transfer the assembly for STEP export"));
        }
        emit_bridge_progress("export_step_transfer", detail.c_str(), 1.0);
        emit_bridge_progress("export_step_write", detail.c_str(), -1.0);
        export_progress.check_cancelled();
        const IFSelect_ReturnStatus status = writer.Write(path_utf8);
        if (status == IFSelect_RetDone) {
            emit_bridge_progress("export_step_write", detail.c_str(), 1.0);
        }
        return status == IFSelect_RetDone
            ? OCCT_OK
            : error.fail(-4, quiet.format_failure(step_write_failure(status)));
    } catch (...) {
        return error.exception(-3);
    }
}

int32_t occt_bridge_export_step_assembly_colored(int32_t count, const uint64_t* handles,
                                                 const char* const* names_utf8,
                                                 const double* colors_rgba,
                                                 const char* assembly_name_utf8,
                                                 const char* path_utf8) {
    const BridgeError error("export_step_assembly_colored");
    return export_step_assembly_impl(
        error, count, handles, names_utf8, colors_rgba, assembly_name_utf8, path_utf8);
}

int32_t occt_bridge_export_step_assembly(int32_t count, const uint64_t* handles,
                                         const char* const* names_utf8,
                                         const char* assembly_name_utf8, const char* path_utf8) {
    const BridgeError error("export_step_assembly");
    return export_step_assembly_impl(
        error, count, handles, names_utf8, nullptr, assembly_name_utf8, path_utf8);
}

uint64_t occt_bridge_import_file(const char* path_utf8, int32_t format, const OcctImportOptions* opts,
                                 OcctImportMetadata* out_meta, char* err_buf, int32_t err_buf_len) {
    const BridgeError error("import_file");
    const auto report = [&](int32_t status, std::string_view message) {
        if (err_buf_len > 0) copy_utf8(err_buf, static_cast<size_t>(err_buf_len), message);
        return error.no_handle(status, message);
    };
    if (err_buf_len > 0) copy_utf8(err_buf, static_cast<size_t>(err_buf_len), "");
    if (out_meta) *out_meta = {};
    try {
        if (!path_utf8 || !*path_utf8) {
            return report(-1, "Missing model file path");
        }
        const auto path = utf8_path(path_utf8);
        if (format == 0) {
            const auto ext = lower_ascii(path.extension().string());
            if (ext == ".step" || ext == ".stp") format = 1;
            else if (ext == ".iges" || ext == ".igs") format = 2;
            else if (ext == ".brep") format = 3;
        }
        if (format < 1 || format > 3) {
            return report(-1, "Unsupported model format; expected STEP, IGES or BREP");
        }
        const auto deflection = mesh_options(opts);
        ActiveOcctOpGuard op_guard;
        std::error_code size_ec;
        const auto raw_file_size = std::filesystem::file_size(path, size_ec);
        const int64_t total_bytes = size_ec ? 0 : static_cast<int64_t>(raw_file_size);
        const std::string file_detail = path_filename_utf8(path);
        TopoDS_Shape shape;
        std::vector<Component> components;
        std::string_view source_unit = "unknown";
        std::string exchange_diag;
        if (format == 3) {
            // Native BREP has no unit metadata. Interpret coordinates as mm, but report the source as unknown.
            std::ifstream stream(path, std::ios::binary);
            if (!stream || !stream.rdbuf()) {
                return report(-3, "Could not open BREP file");
            }
            emit_bridge_progress("load_brep", file_detail.c_str(), total_bytes > 0 ? 0.0 : -1.0, 0, total_bytes);
            ProgressIStreamBuf pbuf(*stream.rdbuf(), "load_brep", file_detail, total_bytes);
            std::istream progress_stream(&pbuf);
            BRep_Builder builder;
            BRepTools::Read(shape, progress_stream, builder);
            emit_bridge_progress("load_brep", file_detail.c_str(), 1.0, total_bytes, total_bytes);
            shape = prepare_imported_shape(shape, opts);
            if (!shape.IsNull()) {
                add_component(components, shape.Located(TopLoc_Location()), shape.Location(), "");
            }
        } else {
            std::lock_guard<std::mutex> step_lock(g_step_io_mutex);
            const QuietExchangeTranslation quiet;
            Handle(TDocStd_Document) doc = new TDocStd_Document("MDTV-XCAF");
            if (format == 1) {
                STEPCAFControl_Reader reader;
                reader.SetNameMode(Standard_True);
                std::ifstream stream(path, std::ios::binary);
                if (!stream || !stream.rdbuf()) {
                    return report(-3, "Could not read STEP file");
                }
                emit_bridge_progress("parse_step", file_detail.c_str(), total_bytes > 0 ? 0.0 : -1.0, 0, total_bytes);
                ProgressIStreamBuf pbuf(*stream.rdbuf(), "parse_step", file_detail, total_bytes);
                std::istream progress_stream(&pbuf);
                if (reader.ReadStream(path_utf8, progress_stream) != IFSelect_RetDone) {
                    return report(-3, quiet.format_failure("Could not read STEP file"));
                }
                emit_bridge_progress("parse_step", file_detail.c_str(), 1.0, total_bytes, total_bytes);
                auto& step = reader.ChangeReader();
                STEPConstruct_ExternRefs external(step.WS());
                external.LoadExternRefs();
                if (external.NbExternRefs() != 0) {
                    return report(-3, "External STEP references are not supported");
                }
                source_unit = step_source_unit(step);
                Interface_Static::SetCVal("xstep.cascade.unit", "MM");
                step.SetSystemLengthUnit(1.0);
                XCAFDoc_DocumentTool::SetLengthUnit(doc, 0.001);
                emit_bridge_progress("transfer_step", file_detail.c_str(), 0.0);
                {
                    const BridgeProgressGuard transfer_progress("transfer_step", file_detail);
                    if (!reader.Transfer(doc, transfer_progress.start())) {
                        return report(-3, quiet.format_failure("Could not transfer STEP geometry"));
                    }
                }
                emit_bridge_progress("transfer_step", file_detail.c_str(), 1.0);
            } else {
                IGESCAFControl_Reader reader;
                reader.SetNameMode(Standard_True);
                emit_bridge_progress("parse_iges", file_detail.c_str(), -1.0, 0, total_bytes);
                if (reader.ReadFile(path_utf8) != IFSelect_RetDone) {
                    return report(-3, quiet.format_failure("Could not read IGES file"));
                }
                emit_bridge_progress("parse_iges", file_detail.c_str(), 1.0, total_bytes, total_bytes);
                if (has_iges_external_references(reader.IGESModel())) {
                    return report(-3, "External IGES references are not supported");
                }
                source_unit = iges_source_unit(reader);
                Interface_Static::SetCVal("xstep.cascade.unit", "MM");
                XCAFDoc_DocumentTool::SetLengthUnit(doc, 0.001);
                emit_bridge_progress("transfer_iges", file_detail.c_str(), 0.0);
                {
                    const BridgeProgressGuard transfer_progress("transfer_iges", file_detail);
                    if (!reader.Transfer(doc, transfer_progress.start())) {
                        return report(-3, quiet.format_failure("Could not transfer IGES geometry"));
                    }
                }
                emit_bridge_progress("transfer_iges", file_detail.c_str(), 1.0);
            }
            emit_bridge_progress("extract_components", file_detail.c_str(), -1.0);
            shape = xde_root(doc, opts, components);
            exchange_diag = quiet.diagnostic_summary();
        }
        if (shape.IsNull()) {
            if (!exchange_diag.empty()) {
                return report(-3, "Model has no transferable geometry [" + exchange_diag + "]");
            }
            return report(-3, "Model has no transferable geometry");
        }
        if (format == 1) reconcile_step_solids(shape);
        OcctImportMetadata metadata{};
        copy_utf8(metadata.unit_detected, sizeof metadata.unit_detected, source_unit);
        if (components.size() > 64) {
            struct ProtoWt {
                bool wt = false;
                int32_t open_shells = 0;
            };
            std::map<PreparedProtoKey, ProtoWt> wt_cache;
            bool all_wt = !components.empty();
            int64_t total_open = 0;
            const int64_t total_comps = static_cast<int64_t>(components.size());
            auto last_emit = BridgeClock::now();
            for (size_t ci = 0; ci < components.size(); ++ci) {
                auto& comp = components[ci];
                const PreparedProtoKey key{
                    comp.local_shape.TShape().get(),
                    static_cast<int>(comp.local_shape.Orientation())
                };
                auto it = wt_cache.find(key);
                if (it == wt_cache.end()) {
                    ProtoWt p{};
                    p.wt = is_watertight(comp.local_shape, &p.open_shells);
                    it = wt_cache.emplace(key, p).first;
                }
                comp.local_watertight = it->second.wt ? 1 : 0;
                all_wt = all_wt && it->second.wt;
                total_open += it->second.open_shells;
                if (g_progress_cb) {
                    const auto now = BridgeClock::now();
                    if (ci + 1 == components.size() || (now - last_emit) >= std::chrono::milliseconds(150)) {
                        last_emit = now;
                        const int64_t cur = static_cast<int64_t>(ci + 1);
                        emit_bridge_progress(
                            "extract_components",
                            file_detail.c_str(),
                            static_cast<double>(cur) / static_cast<double>(total_comps),
                            cur,
                            total_comps);
                    }
                }
            }
            metadata.is_watertight_solid = all_wt ? 1 : 0;
            metadata.open_shell_count = static_cast<int32_t>(
                std::min<int64_t>(total_open, std::numeric_limits<int32_t>::max()));
        } else {
            metadata.is_watertight_solid = is_watertight(shape, &metadata.open_shell_count) ? 1 : 0;
            emit_bridge_progress(
                "extract_components",
                file_detail.c_str(),
                1.0,
                static_cast<int64_t>(components.size()),
                static_cast<int64_t>(components.size()));
        }
        metadata.component_count = static_cast<int32_t>(components.size());
        const auto handle = store_shape(std::move(shape), deflection, std::move(components),
                                        metadata.is_watertight_solid);
        if (out_meta) *out_meta = metadata;
        return handle != 0 ? handle : report(-3, "OCCT could not store the imported shape");
    } catch (const Standard_Failure& failure) {
        const char* message = failure.GetMessageString();
        return report(-3, message && *message ? message : "OCCT model import failed");
    } catch (const std::exception& failure) {
        return report(-3, failure.what());
    } catch (...) {
        return report(-3, "Model import failed");
    }
}

int32_t occt_bridge_get_components(uint64_t root_handle, OcctComponentDescriptor* out_items, int32_t max_items) {
    const BridgeError error("get_components");
    try {
        const auto root = get_record(root_handle);
        if (!root) return error.fail(-2, "Invalid root shape handle");
        const auto count = static_cast<int32_t>(root->components.size());
        if (!out_items || max_items == 0) return count;
        if (max_items < count) return error.fail(OCCT_ERR_BUFFER_TOO_SMALL, "Component output capacity is too small");
        std::vector<OcctComponentDescriptor> items;
        items.reserve(root->components.size());
        try {
            for (const auto& component : root->components) {
                auto item = component.descriptor;
                item.shape_handle = store_shape(
                    component.local_shape,
                    root->mesh_defaults,
                    {},
                    component.local_watertight);
                items.push_back(item);
            }
        } catch (...) {
            for (const auto& item : items) free_shape_locked(item.shape_handle);
            throw;
        }
        if (!items.empty()) std::copy(items.begin(), items.end(), out_items);
        return count;
    } catch (...) {
        return error.exception(-3);
    }
}

int32_t occt_bridge_get_component_prototypes(uint64_t root_handle, int32_t* out_indices,
                                              int32_t capacity) {
    const BridgeError error("get_component_prototypes");
    try {
        const auto root = get_record(root_handle);
        if (!root) return error.fail(-2, "Invalid root shape handle");
        const auto count = static_cast<int32_t>(root->components.size());
        if (!out_indices || capacity < count) return error.fail(OCCT_ERR_BUFFER_TOO_SMALL, "Component output capacity is too small");
        // OCCT's indexed map compares TShape and location, but not orientation.
        TopTools_IndexedMapOfShape shapes[4];
        std::vector<int32_t> first[4];
        for (int32_t i = 0; i < count; ++i) {
            const auto& local = root->components[i].local_shape;
            const auto kind = static_cast<size_t>(local.Orientation());
            const auto key = static_cast<size_t>(shapes[kind].Add(local)) - 1;
            if (key == first[kind].size()) first[kind].push_back(i);
            out_indices[i] = first[kind][key];
        }
        return count;
    } catch (...) {
        return error.exception(-3);
    }
}

int32_t occt_bridge_mesh_and_query_counts(uint64_t handle, const OcctImportOptions* opts,
                                          OcctTessellationCounts* out_counts) {
    const BridgeError error("mesh_and_query_counts");
    if (!out_counts) return error.fail(-1, "Missing tessellation counts output");
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-2, "Invalid shape handle");
        const auto requested = mesh_options(opts, record->mesh_defaults);
        if (g_mesh_query.handle != handle || g_mesh_query.options.linear != requested.linear ||
            g_mesh_query.options.angular != requested.angular) {
            g_mesh_query = make_mesh(handle, record->shape, requested);
        }
        *out_counts = g_mesh_query.counts;
        return OCCT_OK;
    } catch (...) {
        return error.exception(-3);
    }
}

int32_t occt_bridge_extract_tessellation(uint64_t handle, int32_t max_faces, uint32_t max_vertices,
                                         uint32_t max_indices, OcctFaceDescriptor* out_faces,
                                         double* out_positions_mm, double* out_normals, uint32_t* out_indices) {
    const BridgeError error("extract_tessellation");
    try {
        const auto record = get_record(handle);
        if (!record || g_mesh_query.handle != handle) return error.fail(-2, "Invalid shape handle or missing mesh query on this thread");
        const auto& mesh = g_mesh_query;
        const auto& counts = mesh.counts;
        if (max_faces < counts.face_count || max_vertices < counts.total_vertices ||
            max_indices < counts.total_indices) {
            return error.fail(OCCT_ERR_BUFFER_TOO_SMALL, "Tessellation output capacity is too small");
        }
        if ((counts.face_count && !out_faces) ||
            (counts.total_vertices && (!out_positions_mm || !out_normals)) ||
            (counts.total_indices && !out_indices)) {
            return error.fail(-1, "Missing tessellation output buffer");
        }
        if (counts.face_count) std::copy(mesh.faces.begin(), mesh.faces.end(), out_faces);
        if (counts.total_vertices) {
            std::copy(mesh.positions.begin(), mesh.positions.end(), out_positions_mm);
            std::copy(mesh.normals.begin(), mesh.normals.end(), out_normals);
        }
        if (counts.total_indices) std::copy(mesh.indices.begin(), mesh.indices.end(), out_indices);
        return OCCT_OK;
    } catch (...) {
        return error.exception(-3);
    }
}

uint64_t occt_bridge_transform(uint64_t handle, const double mat_col_major[16]) {
    const BridgeError error("transform");
    try {
        gp_Trsf transform;
        if (const auto* invalid = rigid_transform_from_matrix(mat_col_major, transform)) {
            return error.no_handle(-1, invalid);
        }
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.no_handle(-1, "Invalid shape handle");
        if (!transform.IsNegative()) {
            return error.handle_result(
                store_shape(record->shape.Moved(TopLoc_Location(transform)), record->mesh_defaults,
                            {}, record->imported_watertight),
                "OCCT transform produced no shape");
        }
        BRepBuilderAPI_Transform builder(record->shape, transform, Standard_True);
        if (!builder.IsDone()) return error.no_handle(-3, "OCCT transform builder did not complete");
        return error.handle_result(store_shape(builder.Shape(), record->mesh_defaults), "OCCT transform produced no shape");
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_revolve_polygon(int plane_code, const double* xy_pairs, int point_count,
                                     const double axis_origin[3], const double axis_dir[3], double angle_deg) {
    const BridgeError error("revolve_polygon");
    if (!is_valid_polygon_params(plane_code, xy_pairs, point_count, angle_deg) ||
        std::abs(angle_deg) > 360.0 || !finite_xyz(axis_origin) || !finite_xyz(axis_dir)) {
        return error.no_handle(-1, "Invalid revolution plane, polygon, angle, or axis");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const auto face = make_polygon_face(plane_code, xy_pairs, point_count, 0.0);
        if (face.IsNull()) return error.no_handle(-3, "OCCT could not construct the revolution profile");
        const double sign = angle_deg < 0.0 ? -1.0 : 1.0;
        const double magnitude = std::hypot(axis_dir[0], axis_dir[1], axis_dir[2]);
        if (!std::isfinite(magnitude) || magnitude == 0.0) return error.no_handle(-1, "Revolution axis direction must have a finite nonzero length");
        const gp_Ax1 axis(gp_Pnt(axis_origin[0], axis_origin[1], axis_origin[2]),
                          gp_Dir(sign * (axis_dir[0] / magnitude), sign * (axis_dir[1] / magnitude),
                                 sign * (axis_dir[2] / magnitude)));
        BRepPrimAPI_MakeRevol builder(face, axis, std::abs(angle_deg) * std::numbers::pi / 180.0, Standard_True);
        if (!builder.IsDone()) return error.no_handle(-3, "OCCT revolution builder did not complete");
        if (!is_watertight(builder.Shape())) return error.no_handle(-3, "Revolution did not produce a watertight shape");
        return error.handle_result(store_shape(builder.Shape()), "OCCT revolution produced no shape");
    } catch (...) {
        return error.handle_exception();
    }
}

void occt_bridge_free(uint64_t handle) {
    try {
        free_shape_locked(handle);
    } catch (...) {
        // No C++ exception may cross the C boundary.
    }
}

#else

uint64_t occt_bridge_make_sphere(double, double, double, double) {
    return BridgeError("make_sphere").no_handle(-4, "OCCT support is unavailable");
}

uint64_t occt_bridge_make_torus(double, double, double, double, double, double, double, double) {
    return BridgeError("make_torus").no_handle(-4, "OCCT support is unavailable");
}

uint64_t occt_bridge_split_solid(uint64_t, uint64_t) {
    return BridgeError("split_solid").no_handle(-4, "OCCT support is unavailable");
}

uint64_t occt_bridge_section_plane(uint64_t, double, double, double, double, double, double) {
    return BridgeError("section_plane").no_handle(-4, "OCCT support is unavailable");
}

uint64_t occt_bridge_make_half_space(double, double, double, double, double, double) {
    return BridgeError("make_half_space").no_handle(-4, "OCCT support is unavailable");
}

uint64_t occt_bridge_shell_faces(uint64_t, double, const uint32_t*, uint32_t, int32_t) {
    return BridgeError("shell_faces").no_handle(-4, "OCCT support is unavailable");
}

uint64_t occt_bridge_variable_fillet_edges(uint64_t, const uint32_t*, const double*, const double*, uint32_t) {
    return BridgeError("variable_fillet_edges").no_handle(-4, "OCCT support is unavailable");
}

int32_t occt_bridge_distance_extrema(uint64_t, uint64_t, OcctDistanceExtremaResult*) {
    return BridgeError("distance_extrema").fail(-4, "OCCT support is unavailable");
}

int32_t occt_bridge_get_last_history(uint64_t, char*, uint32_t) {
    return BridgeError("get_last_history").fail(-4, "OCCT support is unavailable");
}

uint64_t occt_bridge_make_box(
    double dx,
    double dy,
    double dz,
    double ox,
    double oy,
    double oz) {
    const BridgeError error("make_box");
    if (!std::isfinite(dx) || !std::isfinite(dy) || !std::isfinite(dz) ||
        !std::isfinite(ox) || !std::isfinite(oy) || !std::isfinite(oz) ||
        dx <= 0.0 || dy <= 0.0 || dz <= 0.0) {
        return error.no_handle(-1, "Dimensions must be positive and all parameters finite");
    }
    OcctBridgeMetrics m{};
    m.watertight = 1;
    m.volume_mm3 = dx * dy * dz;
    m.bbox.min[0] = ox;
    m.bbox.min[1] = oy;
    m.bbox.min[2] = oz;
    m.bbox.max[0] = ox + dx;
    m.bbox.max[1] = oy + dy;
    m.bbox.max[2] = oz + dz;
    m.face_count = 6;
    m.edge_count = 12;
    return store_mock_solid(m);
}

uint64_t occt_bridge_make_cylinder(
    double diameter,
    double height,
    double ox,
    double oy,
    double oz) {
    const BridgeError error("make_cylinder");
    if (!std::isfinite(diameter) || !std::isfinite(height) ||
        !std::isfinite(ox) || !std::isfinite(oy) || !std::isfinite(oz) ||
        diameter <= 0.0 || height <= 0.0) {
        return error.no_handle(-1, "Dimensions must be positive and all parameters finite");
    }
    const double r = 0.5 * diameter;
    constexpr double kPi = 3.14159265358979323846;
    OcctBridgeMetrics m{};
    m.watertight = 1;
    m.volume_mm3 = kPi * r * r * height;
    m.bbox.min[0] = ox - r;
    m.bbox.min[1] = oy - r;
    m.bbox.min[2] = oz;
    m.bbox.max[0] = ox + r;
    m.bbox.max[1] = oy + r;
    m.bbox.max[2] = oz + height;
    m.face_count = 3;
    m.edge_count = 3;
    return store_mock_solid(m);
}

uint64_t occt_bridge_boolean_cut(uint64_t base_handle, uint64_t tool_handle) {
    const BridgeError error("boolean_cut");
    MockSolidRecord base{}, tool{};
    if (!get_mock_solid(base_handle, base) || !get_mock_solid(tool_handle, tool)) {
        return error.no_handle(-1, "Invalid base or tool shape handle");
    }
    const double overlap_vol = std::min(
        tool.metrics.volume_mm3,
        intersection_volume_bbox(base.metrics.bbox, tool.metrics.bbox));
    const double rem_vol = std::max(1.0e-3, base.metrics.volume_mm3 - overlap_vol);
    OcctBridgeMetrics m = base.metrics;
    m.watertight = (base.metrics.watertight != 0 && tool.metrics.watertight != 0) ? 1 : 0;
    m.volume_mm3 = rem_vol;
    m.face_count = base.metrics.face_count + std::max(1, tool.metrics.face_count - 2);
    m.edge_count = base.metrics.edge_count + tool.metrics.edge_count;
    return store_mock_solid(m);
}

uint64_t occt_bridge_boolean_cut_many(uint64_t base_handle, const uint64_t* tool_handles,
                                      int32_t tool_count) {
    const BridgeError error("boolean_cut_many");
    if (base_handle == 0 || !tool_handles || tool_count < 1) {
        return error.no_handle(-1, "Invalid base handle or tool list");
    }
    MockSolidRecord current{};
    if (!get_mock_solid(base_handle, current)) {
        return error.no_handle(-1, "Invalid base or tool shape handle");
    }
    for (int32_t i = 0; i < tool_count; ++i) {
        MockSolidRecord tool{};
        if (!get_mock_solid(tool_handles[i], tool)) {
            return error.no_handle(-1, "Invalid base or tool shape handle");
        }
        const double overlap_vol = std::min(
            tool.metrics.volume_mm3,
            intersection_volume_bbox(current.metrics.bbox, tool.metrics.bbox));
        current.metrics.watertight =
            (current.metrics.watertight != 0 && tool.metrics.watertight != 0) ? 1 : 0;
        current.metrics.volume_mm3 = std::max(1.0e-3, current.metrics.volume_mm3 - overlap_vol);
        current.metrics.face_count += std::max(1, tool.metrics.face_count - 2);
        current.metrics.edge_count += tool.metrics.edge_count;
    }
    return store_mock_solid(current.metrics);
}

static OcctBridgeMetrics fuse_mock_metrics(const OcctBridgeMetrics& base, const OcctBridgeMetrics& tool) {
    const double overlap_vol = std::min(
        {base.volume_mm3, tool.volume_mm3, intersection_volume_bbox(base.bbox, tool.bbox)});
    OcctBridgeMetrics m{};
    m.watertight = base.watertight != 0 && tool.watertight != 0;
    m.volume_mm3 = std::max(base.volume_mm3, base.volume_mm3 + tool.volume_mm3 - 0.5 * overlap_vol);
    for (int i = 0; i < 3; ++i) {
        m.bbox.min[i] = std::min(base.bbox.min[i], tool.bbox.min[i]);
        m.bbox.max[i] = std::max(base.bbox.max[i], tool.bbox.max[i]);
    }
    m.face_count = base.face_count + tool.face_count;
    m.edge_count = base.edge_count + tool.edge_count;
    return m;
}

uint64_t occt_bridge_boolean_union(uint64_t base_handle, uint64_t tool_handle) {
    const BridgeError error("boolean_union");
    MockSolidRecord base{}, tool{};
    if (!get_mock_solid(base_handle, base) || !get_mock_solid(tool_handle, tool)) {
        return error.no_handle(-1, "Invalid base or tool shape handle");
    }
    return store_mock_solid(fuse_mock_metrics(base.metrics, tool.metrics));
}

uint64_t occt_bridge_boolean_union_many(const uint64_t* handles, int32_t count) {
    const BridgeError error("boolean_union_many");
    if (!handles || count < 1) return error.no_handle(-1, "Expected at least one shape handle");
    try {
        MockSolidRecord current{};
        if (!get_mock_solid(handles[0], current)) return error.no_handle(-1, "Invalid shape handle");
        for (int32_t i = 1; i < count; ++i) {
            MockSolidRecord tool{};
            if (!get_mock_solid(handles[i], tool)) return error.no_handle(-1, "Invalid shape handle");
            current.metrics = fuse_mock_metrics(current.metrics, tool.metrics);
        }
        return store_mock_solid(current.metrics);
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_boolean_intersect(uint64_t base_handle, uint64_t tool_handle) {
    const BridgeError error("boolean_intersect");
    MockSolidRecord base{}, tool{};
    if (!get_mock_solid(base_handle, base) || !get_mock_solid(tool_handle, tool)) {
        return error.no_handle(-1, "Invalid base or tool shape handle");
    }
    OcctBridgeMetrics m{};
    for (int i = 0; i < 3; ++i) {
        m.bbox.min[i] = std::max(base.metrics.bbox.min[i], tool.metrics.bbox.min[i]);
        m.bbox.max[i] = std::min(base.metrics.bbox.max[i], tool.metrics.bbox.max[i]);
        if (m.bbox.min[i] >= m.bbox.max[i]) {
            return error.no_handle(-3, "Shapes do not overlap");
        }
    }
    const double bbox_vol = intersection_volume_bbox(base.metrics.bbox, tool.metrics.bbox);
    m.watertight = (base.metrics.watertight != 0 && tool.metrics.watertight != 0) ? 1 : 0;
    m.volume_mm3 = std::min({base.metrics.volume_mm3, tool.metrics.volume_mm3, bbox_vol});
    m.face_count = std::max(6, std::min(base.metrics.face_count, tool.metrics.face_count));
    m.edge_count = std::max(12, std::min(base.metrics.edge_count, tool.metrics.edge_count));
    return store_mock_solid(m);
}

int32_t occt_bridge_read_through_holes(uint64_t, int32_t, const int32_t*, double*) {
    const BridgeError error("read_through_holes");
    return error.fail(-4, "OCCT backend not enabled");
}

int32_t occt_bridge_offset_through_hole(uint64_t, int32_t, double, int32_t, int32_t*, uint64_t*) {
    const BridgeError error("offset_through_hole");
    return error.fail(-4, "OCCT backend not enabled");
}

int32_t occt_bridge_move_through_hole(uint64_t, int32_t, const double*, int32_t, int32_t*, uint64_t*) {
    const BridgeError error("move_through_hole");
    return error.fail(-4, "OCCT backend not enabled");
}

int32_t occt_bridge_delete_through_hole(uint64_t, int32_t, int32_t, int32_t*, uint64_t*) {
    const BridgeError error("delete_through_hole");
    return error.fail(-4, "OCCT backend not enabled");
}

int32_t occt_bridge_has_exact_interference() { return 0; }

int32_t occt_bridge_check_interference(uint64_t, uint64_t, double min_clearance_mm,
                                      double* out_measurement) {
    const BridgeError error("check_interference");
    if (!out_measurement || !std::isfinite(min_clearance_mm) || min_clearance_mm < 0.0) return error.fail(-1, "Invalid minimum clearance or missing measurement output");
    return error.fail(-4, "OCCT backend not enabled"); // Never substitute the mock bounding-box Boolean for exact geometry.
}

int32_t occt_bridge_measure_symmetric_difference(uint64_t, uint64_t,
                                                  OcctBridgeSymmetricDifference* out) {
    const BridgeError error("measure_symmetric_difference");
    if (!out) return error.fail(-1, "Missing symmetric difference output");
    return error.fail(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_fillet_all(uint64_t handle, double radius) {
    const BridgeError error("fillet_all");
    if (handle == 0 || !std::isfinite(radius) || radius <= 0.0) {
        return error.no_handle(-1, "Invalid shape handle or fillet radius");
    }
    MockSolidRecord rec{};
    if (!get_mock_solid(handle, rec)) {
        return error.no_handle(-1, "Invalid shape handle");
    }
    const double min_ext = min_bbox_extent(rec.metrics.bbox);
    if (radius >= 0.5 * min_ext) {
        return error.no_handle(-3, "Fillet radius is too large for the shape");
    }
    OcctBridgeMetrics m = rec.metrics;
    const double removed = std::min(
        0.25 * rec.metrics.volume_mm3,
        0.2146 * radius * radius * min_ext * static_cast<double>(rec.metrics.edge_count));
    m.volume_mm3 = std::max(1.0e-3, rec.metrics.volume_mm3 - removed);
    m.face_count = rec.metrics.face_count + rec.metrics.edge_count;
    m.edge_count = rec.metrics.edge_count * 2;
    return store_mock_solid(m);
}

uint64_t occt_bridge_chamfer_all(uint64_t handle, double distance) {
    const BridgeError error("chamfer_all");
    if (handle == 0 || !std::isfinite(distance) || distance <= 0.0) {
        return error.no_handle(-1, "Invalid shape handle or chamfer distance");
    }
    MockSolidRecord rec{};
    if (!get_mock_solid(handle, rec)) {
        return error.no_handle(-1, "Invalid shape handle");
    }
    const double min_ext = min_bbox_extent(rec.metrics.bbox);
    if (distance >= 0.5 * min_ext) {
        return error.no_handle(-3, "Chamfer distance is too large for the shape");
    }
    OcctBridgeMetrics m = rec.metrics;
    const double removed = std::min(
        0.25 * rec.metrics.volume_mm3,
        0.5 * distance * distance * min_ext * static_cast<double>(rec.metrics.edge_count));
    m.volume_mm3 = std::max(1.0e-3, rec.metrics.volume_mm3 - removed);
    m.face_count = rec.metrics.face_count + rec.metrics.edge_count;
    m.edge_count = rec.metrics.edge_count * 2;
    return store_mock_solid(m);
}

// Edge-indexed dress-ups need real B-Rep topology; the mock has none.
uint64_t occt_bridge_fillet_edges(uint64_t, double, const int32_t*, int32_t) {
    const BridgeError error("fillet_edges");
    return error.no_handle(-4, "Edge-indexed fillet requires the native OCCT backend");
}

uint64_t occt_bridge_chamfer_edges(uint64_t, double, const int32_t*, int32_t) {
    const BridgeError error("chamfer_edges");
    return error.no_handle(-4, "Edge-indexed chamfer requires the native OCCT backend");
}

uint64_t occt_bridge_chamfer_edges_asymmetric(uint64_t, double, double, int32_t, const int32_t*,
                                              int32_t) {
    const BridgeError error("chamfer_edges_asymmetric");
    return error.no_handle(-4, "Asymmetric chamfer requires the native OCCT backend");
}

uint64_t occt_bridge_chamfer_edges_asymmetric_on_face(
    uint64_t, double, double, int32_t, const int32_t*, int32_t, const double[3]) {
    const BridgeError error("chamfer_edges_asymmetric_on_face");
    return error.no_handle(-4, "Asymmetric chamfer requires the native OCCT backend");
}

uint64_t occt_bridge_make_cone_axis(double, double, double, const double[3], const double[3]) {
    const BridgeError error("make_cone_axis");
    return error.no_handle(-4, "Cone construction requires the native OCCT backend");
}

int32_t occt_bridge_classify_point_in_solid(uint64_t, const double[3], double) {
    const BridgeError error("classify_point_in_solid");
    return error.fail(-4, "OCCT backend not enabled");
}

static uint64_t shell_directed_mock_impl(
    const BridgeError& error,
    uint64_t handle,
    double thickness,
    double open_nx,
    double open_ny,
    double open_nz,
    int32_t outward) {
    if (handle == 0 || !std::isfinite(thickness) || thickness <= 0.0 ||
        !std::isfinite(open_nx) || !std::isfinite(open_ny) || !std::isfinite(open_nz)) {
        return error.no_handle(-1, "Invalid shape handle or shell thickness");
    }
    const double norm_sq = open_nx * open_nx + open_ny * open_ny + open_nz * open_nz;
    if (!std::isfinite(norm_sq) || norm_sq <= 1.0e-12) {
        return error.no_handle(-1, "Shell opening direction must have a finite nonzero length");
    }
    if (outward != 0) {
        return error.no_handle(-4, "Outward shell requires the native OCCT backend");
    }
    MockSolidRecord rec{};
    if (!get_mock_solid(handle, rec)) {
        return error.no_handle(-1, "Invalid shape handle");
    }
    const double min_ext = min_bbox_extent(rec.metrics.bbox);
    if (thickness >= 0.5 * min_ext) {
        return error.no_handle(-3, "Shell thickness is too large for the shape");
    }
    const double dx = rec.metrics.bbox.max[0] - rec.metrics.bbox.min[0];
    const double dy = rec.metrics.bbox.max[1] - rec.metrics.bbox.min[1];
    const double dz = rec.metrics.bbox.max[2] - rec.metrics.bbox.min[2];
    const double inner_dx = std::max(0.0, dx - 2.0 * thickness);
    const double inner_dy = std::max(0.0, dy - 2.0 * thickness);
    const double inner_dz = std::max(0.0, dz - thickness);
    const double cavity_vol = std::min(
        0.9 * rec.metrics.volume_mm3,
        inner_dx * inner_dy * inner_dz);

    OcctBridgeMetrics m = rec.metrics;
    m.volume_mm3 = std::max(1.0e-3, rec.metrics.volume_mm3 - cavity_vol);
    m.face_count = rec.metrics.face_count * 2 - 1;
    m.edge_count = rec.metrics.edge_count * 2;
    return store_mock_solid(m);
}

uint64_t occt_bridge_shell_directed(
    uint64_t handle,
    double thickness,
    double open_nx,
    double open_ny,
    double open_nz,
    int32_t outward) {
    const BridgeError error("shell_directed");
    return shell_directed_mock_impl(error, handle, thickness, open_nx, open_ny, open_nz, outward);
}

uint64_t occt_bridge_shell(
    uint64_t handle,
    double thickness,
    double open_nx,
    double open_ny,
    double open_nz) {
    const BridgeError error("shell");
    return shell_directed_mock_impl(error, handle, thickness, open_nx, open_ny, open_nz, 0);
}

uint64_t occt_bridge_extrude_polygon(
    int plane_code,
    const double* xy_pairs,
    int point_count,
    double height,
    int symmetric) {
    const BridgeError error("extrude_polygon");
    double signed_area = 0.0;
    if (!is_valid_polygon_params(plane_code, xy_pairs, point_count, height, &signed_area)) {
        return error.no_handle(-1, "Invalid extrusion plane, polygon, or height");
    }
    double u_min = xy_pairs[0];
    double u_max = xy_pairs[0];
    double v_min = xy_pairs[1];
    double v_max = xy_pairs[1];
    for (int i = 1; i < point_count; ++i) {
        const double u = xy_pairs[2 * i];
        const double v = xy_pairs[2 * i + 1];
        u_min = std::min(u_min, u);
        u_max = std::max(u_max, u);
        v_min = std::min(v_min, v);
        v_max = std::max(v_max, v);
    }

    const double w_start = (symmetric != 0) ? (-0.5 * height) : 0.0;
    const double w_end = (symmetric != 0) ? (0.5 * height) : height;
    const double w_min = std::min(w_start, w_end);
    const double w_max = std::max(w_start, w_end);

    OcctBridgeMetrics m{};
    m.watertight = 1;
    m.volume_mm3 = std::abs(signed_area * height);
    if (plane_code == 1) { // XZ
        m.bbox.min[0] = u_min;
        m.bbox.max[0] = u_max;
        m.bbox.min[1] = w_min;
        m.bbox.max[1] = w_max;
        m.bbox.min[2] = v_min;
        m.bbox.max[2] = v_max;
    } else if (plane_code == 2) { // YZ
        m.bbox.min[0] = w_min;
        m.bbox.max[0] = w_max;
        m.bbox.min[1] = u_min;
        m.bbox.max[1] = u_max;
        m.bbox.min[2] = v_min;
        m.bbox.max[2] = v_max;
    } else { // XY
        m.bbox.min[0] = u_min;
        m.bbox.max[0] = u_max;
        m.bbox.min[1] = v_min;
        m.bbox.max[1] = v_max;
        m.bbox.min[2] = w_min;
        m.bbox.max[2] = w_max;
    }
    m.face_count = point_count + 2;
    m.edge_count = point_count * 3;
    return store_mock_solid(m);
}

int32_t occt_bridge_check(uint64_t handle, OcctBridgeMetrics* out_metrics) {
    const BridgeError error("check");
    if (!out_metrics) {
        return error.fail(-1, "Missing metrics output");
    }
    MockSolidRecord rec{};
    if (!get_mock_solid(handle, rec)) {
        return error.fail(-2, "Invalid shape handle");
    }
    *out_metrics = rec.metrics;
    return 0;
}

int32_t occt_bridge_check_diagnostics(uint64_t, OcctBrepDiagnostics*) {
    return BridgeError("check_diagnostics").fail(-4, "OCCT backend not enabled");
}

int32_t occt_bridge_check_assembly_interferences(
    uint64_t handle, double min_clearance_mm, OcctAssemblyInterference* out_pairs, int32_t max_pairs) {
    const BridgeError error("check_assembly_interferences");
    if (!valid_interference_args(min_clearance_mm, out_pairs, max_pairs)) {
        return error.fail(-1, "Invalid minimum clearance or output buffer");
    }
    try {
        MockSolidRecord record{};
        if (!get_mock_solid(handle, record)) return error.fail(-2, "Invalid shape handle");
        return error.fail(-4, "OCCT backend not enabled");
    } catch (...) {
        return error.exception(-3);
    }
}

static int32_t export_step_impl(const BridgeError& error, uint64_t handle,
                                const char* path_utf8, const char* name_utf8);

int32_t occt_bridge_export_step(uint64_t handle, const char* path_utf8) {
    const BridgeError error("export_step");
    return export_step_impl(error, handle, path_utf8, nullptr);
}

int32_t occt_bridge_export_iges(uint64_t, const char*) {
    const BridgeError error("export_iges");
    return error.fail(-4, "OCCT backend not enabled");
}

int32_t occt_bridge_volume_centroid(uint64_t, double out_mm[3]) {
    const BridgeError error("volume_centroid");
    if (!out_mm) return error.fail(-1, "Missing centroid output");
    return error.fail(-2, "OCCT backend not enabled");
}

int32_t occt_bridge_export_step_named(uint64_t handle, const char* path_utf8, const char* name_utf8) {
    const BridgeError error("export_step_named");
    return export_step_impl(error, handle, path_utf8, name_utf8);
}

static int32_t export_step_impl(const BridgeError& error, uint64_t handle,
                                const char* path_utf8, const char*) {
    if (!path_utf8) {
        return error.fail(-1, "Missing STEP output path");
    }
    MockSolidRecord rec{};
    if (!get_mock_solid(handle, rec)) {
        return error.fail(-2, "Invalid shape handle");
    }
    std::ofstream out(path_utf8, std::ios::out | std::ios::trunc);
    if (!out.is_open()) {
        return error.fail(-4, "Could not open STEP output file");
    }
    out << "ISO-10303-21;\n"
        << "HEADER;\n"
        << "FILE_SCHEMA(('AP242_MANAGED_MODEL_BASED_3D_ENGINEERING_MIM_LF'));\n"
        << "ENDSEC;\n"
        << "DATA;\n"
        << "ENDSEC;\n"
        << "END-ISO-10303-21;\n";
    return out.good() ? OCCT_OK : error.fail(-4, "Could not write STEP output file");
}

int32_t occt_bridge_export_step_assembly_colored(int32_t, const uint64_t*, const char* const*,
                                                 const double*, const char*, const char*) {
    const BridgeError error("export_step_assembly_colored");
    return error.fail(-4, "OCCT backend not enabled");
}

int32_t occt_bridge_export_step_assembly(int32_t, const uint64_t*, const char* const*, const char*,
                                         const char*) {
    const BridgeError error("export_step_assembly");
    return error.fail(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_import_file(const char*, int32_t, const OcctImportOptions*,
                                 OcctImportMetadata* out_meta, char* err_buf, int32_t err_buf_len) {
    const BridgeError error("import_file");
    if (out_meta) *out_meta = {};
    report_no_occt(err_buf, err_buf_len);
    return error.no_handle(-4, "OCCT support is unavailable");
}

int32_t occt_bridge_get_components(uint64_t, OcctComponentDescriptor*, int32_t) {
    const BridgeError error("get_components");
    return error.fail(-2, "OCCT backend not enabled");
}
int32_t occt_bridge_get_component_prototypes(uint64_t, int32_t*, int32_t) {
    const BridgeError error("get_component_prototypes");
    return error.fail(-2, "OCCT backend not enabled");
}

int32_t occt_bridge_mesh_and_query_counts(uint64_t, const OcctImportOptions*, OcctTessellationCounts*) {
    const BridgeError error("mesh_and_query_counts");
    return error.fail(-2, "OCCT backend not enabled");
}

int32_t occt_bridge_extract_tessellation(uint64_t, int32_t, uint32_t, uint32_t, OcctFaceDescriptor*,
                                         double*, double*, uint32_t*) {
    const BridgeError error("extract_tessellation");
    return error.fail(-2, "OCCT backend not enabled");
}

uint64_t occt_bridge_transform(uint64_t, const double[16]) {
    const BridgeError error("transform");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_revolve_polygon(int, const double*, int, const double[3], const double[3], double) {
    const BridgeError error("revolve_polygon");
    return error.no_handle(-4, "OCCT backend not enabled");
}

void occt_bridge_free(uint64_t handle) {
    g_registry.erase(handle);
}

#endif

uint64_t occt_bridge_make_compound(const uint64_t* handles, int32_t count) {
    const BridgeError error("make_compound");
    if (!handles || count < 1) return error.no_handle(-1, "Expected at least one shape handle");
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    try {
        ActiveOcctOpGuard op_guard;
        TopoDS_Compound compound;
        BRep_Builder builder;
        builder.MakeCompound(compound);
        for (int32_t i = 0; i < count; ++i) {
            const auto record = get_record(handles[i]);
            if (!record || record->shape.IsNull()) return error.no_handle(-1, "Invalid shape handle");
            builder.Add(compound, record->shape);
        }
        return error.handle_result(store_shape(compound), "OCCT compound could not be registered");
    } catch (...) {
        return error.handle_exception();
    }
#else
    return error.no_handle(-4, "OCCT backend not enabled");
#endif
}

void occt_bridge_set_progress_callback(OcctProgressCallback callback, void* user_data) {
    g_progress_cb = callback;
    g_progress_user = user_data;
}

void occt_bridge_set_cancel_callback(OcctCancelCallback callback, void* user_data) {
    g_cancel_cb = callback;
    g_cancel_user = user_data;
}

int32_t occt_bridge_extract_topology(uint64_t handle, OcctTopologyResult* out) {
    const BridgeError error("extract_topology");
    if (!out) return error.fail(-1, "Missing topology output");
    *out = {};
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-1, "Invalid shape handle");
        occt_topology::extract(record->shape, *out);
        return OCCT_OK;
    } catch (...) {
        return error.exception(-3);
    }
#else
    return error.fail(-4, "OCCT backend not enabled");
#endif
}

void occt_bridge_free_topology(OcctTopologyResult* result) {
    if (!result) return;
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    occt_topology::release(*result);
#else
    *result = {};
#endif
}

int32_t occt_bridge_compute_hlr(uint64_t handle, const double toward_eye[3], const double view_x[3],
                                double deflection_mm, OcctHlrResult* out) {
    const BridgeError error("compute_hlr");
    if (!out) return error.fail(-1, "Missing HLR output");
    *out = {};
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-1, "Invalid shape handle");
        const auto status = occt_hlr::compute(record->shape, toward_eye, view_x, deflection_mm, *out);
        return status == OCCT_OK ? status : error.fail(status, "Invalid HLR view vectors or deflection");
    } catch (...) {
        return error.exception(-3);
    }
#else
    return error.fail(-4, "OCCT backend not enabled");
#endif
}

void occt_bridge_free_hlr(OcctHlrResult* result) {
    if (!result) return;
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    occt_hlr::release(*result);
#else
    *result = {};
#endif
}

uint32_t occt_bridge_hlr_analytic_curves(const OcctHlrResult* result,
                                         const OcctHlrAnalyticCurve** out_curves) {
    if (out_curves) *out_curves = nullptr;
    if (!result) return 0;
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    return occt_hlr::analytic_curves(*result, out_curves);
#else
    return 0;
#endif
}

int32_t occt_bridge_compute_section_hlr(
    uint64_t handle, const double plane_origin_mm[3], const double plane_normal[3],
    const double view_x[3], double deflection_mm, int32_t section_only, OcctSectionHlrResult* out) {
    const BridgeError error("compute_section_hlr");
    if (!out) return error.fail(-1, "Missing section HLR output");
    *out = {};
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-1, "Invalid shape handle");
        TopoDS_Shape shape = record->shape;
        if (record->components.size() > 1) {
            TopoDS_Compound placed;
            BRep_Builder builder;
            builder.MakeCompound(placed);
            for (const auto& component : record->components) {
                builder.Add(placed, component.local_shape.Moved(component.world, Standard_False));
            }
            shape = placed;
        }
        const auto status = occt_hlr::compute_section(
            shape, plane_origin_mm, plane_normal, view_x, deflection_mm, section_only != 0, *out);
        return status == OCCT_OK ? status : error.fail(status, "Invalid section plane or deflection");
    } catch (...) {
        return error.exception(-3);
    }
#else
    (void)handle;
    (void)plane_origin_mm;
    (void)plane_normal;
    (void)view_x;
    (void)deflection_mm;
    (void)section_only;
    return error.fail(-4, "OCCT backend not enabled");
#endif
}

void occt_bridge_free_section_hlr(OcctSectionHlrResult* result) {
    if (!result) return;
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    occt_hlr::release_section(*result);
#else
    *result = {};
#endif
}

uint32_t occt_bridge_section_hlr_analytic_curves(const OcctSectionHlrResult* result,
                                                 const OcctHlrAnalyticCurve** out_curves) {
    if (out_curves) *out_curves = nullptr;
    if (!result) return 0;
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    return occt_hlr::section_analytic_curves(*result, out_curves);
#else
    return 0;
#endif
}

} // extern "C"
