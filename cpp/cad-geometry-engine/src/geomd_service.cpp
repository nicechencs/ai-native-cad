#include "geomd_service.hpp"
#include "occt_kernel_plugin.hpp"
#include "reference_analytic_kernel.hpp"

#include <algorithm>
#include <cmath>
#include <cstdlib>
#include <exception>
#include <filesystem>
#include <iostream>

#if CAD_GEOMD_HAS_OCCT
#include <Message.hxx>
#include <Message_Messenger.hxx>
#include <Message_PrinterOStream.hxx>
#endif
#include <istream>
#include <ostream>
#include <utility>
#include <vector>

namespace cad_geomd {

namespace {

bool read_required_double(const JsonValue* params, std::string_view key, double& out) {
    if (!params) {
        return false;
    }
    const JsonValue* v = params->find(key);
    if (!v || !v->is_number()) {
        return false;
    }
    out = *v->as_number();
    return std::isfinite(out);
}

double read_optional_double(const JsonValue* params, std::string_view key, double fallback) {
    if (!params) {
        return fallback;
    }
    const JsonValue* v = params->find(key);
    if (!v || !v->is_number() || !std::isfinite(*v->as_number())) {
        return fallback;
    }
    return *v->as_number();
}

bool read_u64(const JsonValue& value, uint64_t& out) {
    const auto* number = value.as_number();
    // JSON numbers in this protocol are doubles; larger integers lose identity.
    if (!number || !std::isfinite(*number) || *number < 0.0 ||
        *number > 9007199254740991.0 || std::trunc(*number) != *number) {
        return false;
    }
    out = static_cast<uint64_t>(*number);
    return true;
}

uint64_t read_optional_u64(const JsonValue* params, std::string_view key, uint64_t fallback) {
    const auto* value = params ? params->find(key) : nullptr;
    uint64_t result = 0;
    return value && read_u64(*value, result) ? result : fallback;
}

bool read_optional_bool(const JsonValue* params, std::string_view key) {
    const auto* value = params ? params->find(key) : nullptr;
    return value && value->is_bool() && *value->as_bool();
}

std::string read_optional_string(const JsonValue* params, std::string_view key, std::string fallback) {
    if (!params) {
        return fallback;
    }
    const JsonValue* v = params->find(key);
    if (!v || !v->is_string()) {
        return fallback;
    }
    return *v->as_string();
}

JsonValue vec3_to_json(const Vec3d& v) {
    JsonValue::Array arr;
    arr.emplace_back(v.x);
    arr.emplace_back(v.y);
    arr.emplace_back(v.z);
    return JsonValue(std::move(arr));
}

TessellationParams tessellation_params(const JsonValue* params) {
    TessellationParams result;
    const auto lod = read_optional_u64(params, "lod_level", result.lod_level);
    const auto segments = read_optional_u64(params, "cylinder_segments", result.cylinder_segments);
    if (lod <= UINT8_MAX) result.lod_level = static_cast<uint8_t>(lod);
    if (segments <= UINT32_MAX) result.cylinder_segments = static_cast<uint32_t>(segments);
    result.linear_deflection_mm = read_optional_double(params, "linear_deflection_mm", result.linear_deflection_mm);
    result.angular_deflection_rad = read_optional_double(params, "angular_deflection_rad", result.angular_deflection_rad);
    return result;
}

std::string file_path_param(const JsonValue* params, std::string_view alternate = "path") {
    return read_optional_string(params, "file_path",
        read_optional_string(params, alternate, read_optional_string(params, "path", "")));
}

constexpr std::size_t kMaxNativeBrepBytes = (CAD_GEOMD_MAX_FRAME_BYTES - 1024u) / 2u;

std::string encode_hex(std::span<const uint8_t> bytes) {
    constexpr std::string_view digits = "0123456789abcdef";
    std::string result;
    result.reserve(bytes.size() * 2u);
    for (const uint8_t byte : bytes) {
        result.push_back(digits[byte >> 4u]);
        result.push_back(digits[byte & 15u]);
    }
    return result;
}

bool decode_hex(std::string_view hex, std::vector<uint8_t>& out) {
    if (hex.empty() || hex.size() % 2u != 0u || hex.size() / 2u > kMaxNativeBrepBytes) {
        return false;
    }
    const auto nibble = [](char c) -> int {
        if (c >= '0' && c <= '9') return c - '0';
        if (c >= 'a' && c <= 'f') return c - 'a' + 10;
        if (c >= 'A' && c <= 'F') return c - 'A' + 10;
        return -1;
    };
    out.reserve(hex.size() / 2u);
    for (std::size_t i = 0; i < hex.size(); i += 2u) {
        const int hi = nibble(hex[i]);
        const int lo = nibble(hex[i + 1u]);
        if (hi < 0 || lo < 0) return false;
        out.push_back(static_cast<uint8_t>(hi * 16 + lo));
    }
    return true;
}

bool is_valid_trace_id(std::string_view id) {
    if (id.size() < 8u || id.size() > 64u) {
        return false;
    }
    return std::all_of(id.begin(), id.end(), [](char ch) {
        const auto uch = static_cast<unsigned char>(ch);
        return (uch >= '0' && uch <= '9') ||
               (uch >= 'A' && uch <= 'Z') ||
               (uch >= 'a' && uch <= 'z') ||
               uch == '_' || uch == '-';
    });
}

std::string env_trace_id() {
    const char* raw = std::getenv("AICAD_TRACE_ID");
    if (!raw) {
        return {};
    }
    const std::string_view candidate(raw);
    return is_valid_trace_id(candidate) ? std::string(candidate) : std::string{};
}

std::string resolve_request_trace_id(const JsonValue& req) {
    if (const JsonValue* tid = req.find("trace_id"); tid && tid->is_string()) {
        if (is_valid_trace_id(*tid->as_string())) {
            return *tid->as_string();
        }
    }
    return env_trace_id();
}

std::string sanitize_diag_message(
    std::string_view raw,
    std::string_view fallback = "geometry request failed") {
    std::string clean;
    clean.reserve(std::min<std::size_t>(raw.size(), 256u));
    for (const char ch : raw) {
        const auto uch = static_cast<unsigned char>(ch);
        if (ch == '\r' || ch == '\n' || ch == '\t' || uch < 0x20u || uch == 0x7fu) {
            if (!clean.empty() && clean.back() != ' ') {
                clean.push_back(' ');
            }
        } else {
            clean.push_back(ch);
        }
    }
    while (!clean.empty() && clean.front() == ' ') {
        clean.erase(clean.begin());
    }
    while (!clean.empty() && clean.back() == ' ') {
        clean.pop_back();
    }
    constexpr std::size_t kMaxDiagBytes = 256u;
    if (clean.size() > kMaxDiagBytes) {
        std::size_t cut = kMaxDiagBytes;
        while (cut > 0u && (static_cast<unsigned char>(clean[cut]) & 0xC0u) == 0x80u) {
            --cut;
        }
        clean.resize(cut);
        while (!clean.empty() && clean.back() == ' ') {
            clean.pop_back();
        }
    }
    if (clean.empty()) {
        return std::string(fallback);
    }
    return clean;
}

void emit_geomd_diag(
    std::string_view code,
    std::string_view operation,
    std::string_view trace_id,
    std::string_view message) {
    JsonValue::Object obj;
    obj["component"] = JsonValue("cad-geomd");
    obj["code"] = JsonValue(code);
    if (!operation.empty()) {
        obj["operation"] = JsonValue(operation);
    }
    if (!trace_id.empty()) {
        obj["trace_id"] = JsonValue(trace_id);
    }
    obj["message"] = JsonValue(sanitize_diag_message(message, "geometry diagnostic"));
    std::string line = serialize_json(JsonValue(std::move(obj)));
    line.push_back('\n');
    std::cerr.write(line.data(), static_cast<std::streamsize>(line.size()));
    std::cerr.flush();
}

} // namespace

struct GeomdService::AssemblySession {
    AssemblySession(IBRepKernel& kernel, LazyBRepHydrator& hydrator)
        : kernel_(kernel), hydrator_(hydrator) {}

    ~AssemblySession() {
        for (const auto key : keys) {
            if (key != 0u) hydrator_.erase(key);
        }
        for (const auto& prototype : graph.prototypes) {
            if (prototype.shape_handle != kInvalidShapeHandle) {
                (void)kernel_.release_shape(prototype.shape_handle);
            }
        }
    }

    Status register_prototypes() {
        keys.resize(graph.prototypes.size());
        for (std::size_t i = 0; i < graph.prototypes.size(); ++i) {
            auto& prototype = graph.prototypes[i];
            if (prototype.shape_handle != kInvalidShapeHandle) {
                const Status status = hydrator_.adopt(prototype.shape_handle, keys[i]);
                if (!status.ok()) return status;
                prototype.shape_handle = kInvalidShapeHandle;
            } else if (!prototype.native_brep.empty()) {
                const Status status = hydrator_.store(std::move(prototype.native_brep), keys[i]);
                if (!status.ok()) return status;
            } else if (prototype.mesh.indices.empty()) {
                return Status::Error(ErrorCode::GeometryFailure, "prototype has no geometry");
            }
        }
        return Status::Ok();
    }

    Stage1AssemblyGraph graph;
    std::vector<uint64_t> keys;
    std::mutex tessellation_mutex;
    IBRepKernel& kernel_;
    LazyBRepHydrator& hydrator_;
};

GeomdService::GeomdService(
    std::unique_ptr<IBRepKernel> kernel,
    uint32_t worker_threads)
    : kernel_(kernel ? std::move(kernel) : std::make_unique<ReferenceAnalyticKernel>(worker_threads)),
      pool_(worker_threads), hydrator_(*kernel_) {
    plugins_.register_builtin_defaults();
}

std::string GeomdService::handle_request_json(
    std::string_view request_json,
    bool& out_should_shutdown) {
    out_should_shutdown = false;

    JsonValue req;
    const Status parse_status = parse_json(request_json, req);
    if (!parse_status.ok()) {
        emit_geomd_diag("E_PROTOCOL", "parse_request", env_trace_id(), parse_status.message);
        return serialize_json(make_error_response(JsonValue(nullptr), parse_status));
    }
    if (!req.is_object()) {
        emit_geomd_diag(
            "E_PROTOCOL", "validate_request", env_trace_id(), "request root must be a JSON object");
        return serialize_json(make_error_response(
            JsonValue(nullptr),
            Status::Error(ErrorCode::ProtocolError, "request root must be a JSON object")));
    }

    const std::string trace_id = resolve_request_trace_id(req);
    const JsonValue* id_ptr = req.find("id");
    const JsonValue id = id_ptr ? *id_ptr : JsonValue(nullptr);

    const JsonValue* method_ptr = req.find("method");
    if (!method_ptr || !method_ptr->is_string() || method_ptr->as_string()->empty()) {
        emit_geomd_diag(
            "E_PROTOCOL", "validate_request", trace_id, "request missing string 'method' field");
        return serialize_json(make_error_response(
            id,
            Status::Error(ErrorCode::ProtocolError, "request missing string 'method' field")));
    }

    const JsonValue* params = req.find("params");
    if (params != nullptr && !params->is_object() && !params->is_null()) {
        emit_geomd_diag(
            "E_PROTOCOL",
            *method_ptr->as_string(),
            trace_id,
            "'params' must be a JSON object when provided");
        return serialize_json(make_error_response(
            id,
            Status::Error(ErrorCode::ProtocolError, "'params' must be a JSON object when provided")));
    }

    try {
        JsonValue response =
            dispatch_method(*method_ptr->as_string(), id, params, out_should_shutdown);
        if (const JsonValue* err = response.find("error")) {
            const JsonValue* name_val = err->find("name");
            const JsonValue* msg_val = err->find("message");
            const std::string_view err_name = (name_val && name_val->is_string())
                ? std::string_view(*name_val->as_string())
                : std::string_view("KERNEL_ERROR");
            const std::string_view err_msg = (msg_val && msg_val->is_string())
                ? std::string_view(*msg_val->as_string())
                : std::string_view("geometry operation failed");
            emit_geomd_diag(err_name, *method_ptr->as_string(), trace_id, err_msg);
        }
        return serialize_json(response);
    } catch (const std::exception& exc) {
        const std::string sanitized = sanitize_diag_message(exc.what());
        emit_geomd_diag("E_INTERNAL", *method_ptr->as_string(), trace_id, sanitized);
        return serialize_json(make_error_response(
            id, Status::Error(ErrorCode::InternalError, sanitized)));
    } catch (...) {
        emit_geomd_diag(
            "E_INTERNAL",
            *method_ptr->as_string(),
            trace_id,
            "geometry request failed (unknown exception)");
        return serialize_json(make_error_response(
            id, Status::Error(ErrorCode::InternalError, "geometry request failed (unknown exception)")));
    }
}

JsonValue GeomdService::dispatch_method(
    const std::string& method,
    const JsonValue& id,
    const JsonValue* params,
    bool& out_should_shutdown) {
    if (method == "ping") {
        JsonValue::Object res;
        res["pong"] = JsonValue(true);
        res["abi_major"] = JsonValue(CAD_GEOMD_ABI_MAJOR);
        res["abi_minor"] = JsonValue(CAD_GEOMD_ABI_MINOR);
        return make_success_response(id, JsonValue(std::move(res)));
    }

    if (method == "capabilities") {
        const KernelCapabilities caps = kernel_->capabilities();
        JsonValue::Array available_kernels;
        available_kernels.emplace_back("analytic");
        if (is_occt_plugin_compiled()) {
            available_kernels.emplace_back("occt");
        }
        JsonValue::Object res;
        res["kernel_name"] = JsonValue(caps.kernel_name);
        res["kernel_version"] = JsonValue(caps.kernel_version);
        res["abi_major"] = JsonValue(caps.abi_major);
        res["abi_minor"] = JsonValue(caps.abi_minor);
        res["authoritative_brep"] = JsonValue(caps.authoritative_brep);
        res["supports_parallel_tessellation"] = JsonValue(caps.supports_parallel_tessellation);
        res["supports_step_ap242"] = JsonValue(caps.supports_step_ap242);
        res["supports_exact_booleans"] = JsonValue(caps.supports_exact_booleans);
        res["supports_two_stage_assembly"] = JsonValue(caps.supports_two_stage_assembly);
        res["worker_threads"] = JsonValue(pool_.thread_count());
        res["occt_compiled"] = JsonValue(is_occt_plugin_compiled());
        res["available_kernels"] = JsonValue(std::move(available_kernels));
        return make_success_response(id, JsonValue(std::move(res)));
    }

    if (method == "list_adapters") {
        std::vector<FormatAdapterDescriptor> list;
        if (params && params->find("tier") && params->find("tier")->is_number()) {
            const uint64_t tier_num = read_optional_u64(params, "tier", 3u);
            if (tier_num > 2u) {
                return make_error_response(
                    id,
                    Status::Error(ErrorCode::InvalidArgument, "tier must be 0, 1, or 2"));
            }
            list = plugins_.list_by_tier(static_cast<AdapterTier>(tier_num));
        } else {
            list = plugins_.list_all();
        }

        JsonValue::Array arr;
        arr.reserve(list.size());
        for (const auto& desc : list) {
            JsonValue::Array exts;
            for (const auto& e : desc.extensions) {
                exts.emplace_back(e);
            }
            JsonValue::Object item;
            item["adapter_id"] = JsonValue(desc.adapter_id);
            item["display_name"] = JsonValue(desc.display_name);
            item["tier"] = JsonValue(static_cast<uint32_t>(desc.tier));
            item["tier_name"] = JsonValue(adapter_tier_name(desc.tier));
            item["extensions"] = JsonValue(std::move(exts));
            item["supports_import"] = JsonValue(desc.supports_import);
            item["supports_export"] = JsonValue(desc.supports_export);
            item["supports_stage1_bom"] = JsonValue(desc.supports_stage1_bom);
            item["is_exact_brep"] = JsonValue(desc.is_exact_brep);
            item["available"] = JsonValue(desc.available);
            arr.emplace_back(std::move(item));
        }

        JsonValue::Object res;
        res["adapters"] = JsonValue(std::move(arr));
        return make_success_response(id, JsonValue(std::move(res)));
    }

    if (method == "create_box") {
        double dx = 0.0;
        double dy = 0.0;
        double dz = 0.0;
        if (!read_required_double(params, "dx", dx) ||
            !read_required_double(params, "dy", dy) ||
            !read_required_double(params, "dz", dz)) {
            return make_error_response(
                id,
                Status::Error(ErrorCode::InvalidArgument, "create_box requires numeric dx, dy, dz"));
        }
        const Vec3d origin{
            read_optional_double(params, "ox", 0.0),
            read_optional_double(params, "oy", 0.0),
            read_optional_double(params, "oz", 0.0),
        };
        ShapeHandle handle = kInvalidShapeHandle;
        const Status s = kernel_->make_box(dx, dy, dz, origin, handle);
        if (!s.ok()) {
            return make_error_response(id, s);
        }
        MassProperties props{};
        (void)kernel_->compute_mass_properties(handle, props);
        JsonValue::Object res;
        res["handle"] = JsonValue(handle);
        res["volume_mm3"] = JsonValue(props.volume_mm3);
        res["face_count"] = JsonValue(props.face_count);
        return make_success_response(id, JsonValue(std::move(res)));
    }

    if (method == "create_cylinder") {
        double diameter = 0.0;
        double height = 0.0;
        if (!read_required_double(params, "diameter", diameter) ||
            !read_required_double(params, "height", height)) {
            return make_error_response(
                id,
                Status::Error(
                    ErrorCode::InvalidArgument,
                    "create_cylinder requires numeric diameter and height"));
        }
        const Vec3d origin{
            read_optional_double(params, "ox", 0.0),
            read_optional_double(params, "oy", 0.0),
            read_optional_double(params, "oz", 0.0),
        };
        ShapeHandle handle = kInvalidShapeHandle;
        const Status s = kernel_->make_cylinder(diameter, height, origin, handle);
        if (!s.ok()) {
            return make_error_response(id, s);
        }
        MassProperties props{};
        (void)kernel_->compute_mass_properties(handle, props);
        JsonValue::Object res;
        res["handle"] = JsonValue(handle);
        res["volume_mm3"] = JsonValue(props.volume_mm3);
        res["face_count"] = JsonValue(props.face_count);
        return make_success_response(id, JsonValue(std::move(res)));
    }

    if (method == "boolean") {
        const uint64_t base_handle = read_optional_u64(params, "base_handle", 0u);
        const uint64_t tool_handle = read_optional_u64(params, "tool_handle", 0u);
        const std::string op_str = read_optional_string(params, "op", "");
        if (base_handle == 0u || tool_handle == 0u || op_str.empty()) {
            return make_error_response(
                id,
                Status::Error(
                    ErrorCode::InvalidArgument,
                    "boolean requires positive base_handle, tool_handle, and string 'op' (union|cut|intersect)"));
        }
        BooleanOpKind op_kind = BooleanOpKind::Union;
        if (op_str == "union") {
            op_kind = BooleanOpKind::Union;
        } else if (op_str == "cut" || op_str == "subtract") {
            op_kind = BooleanOpKind::Cut;
        } else if (op_str == "intersect" || op_str == "common") {
            op_kind = BooleanOpKind::Intersect;
        } else {
            return make_error_response(
                id,
                Status::Error(
                    ErrorCode::InvalidArgument,
                    "boolean 'op' must be 'union', 'cut', or 'intersect'"));
        }
        ShapeHandle handle = kInvalidShapeHandle;
        const Status s = kernel_->boolean_op(base_handle, tool_handle, op_kind, handle);
        if (!s.ok()) {
            return make_error_response(id, s);
        }
        MassProperties props{};
        (void)kernel_->compute_mass_properties(handle, props);
        JsonValue::Object res;
        res["handle"] = JsonValue(handle);
        res["volume_mm3"] = JsonValue(props.volume_mm3);
        res["face_count"] = JsonValue(props.face_count);
        return make_success_response(id, JsonValue(std::move(res)));
    }

    if (method == "release_shape") {
        const uint64_t handle = read_optional_u64(params, "handle", 0u);
        if (handle == 0u) {
            return make_error_response(
                id,
                Status::Error(ErrorCode::InvalidArgument, "release_shape requires positive 'handle'"));
        }
        const Status s = kernel_->release_shape(handle);
        if (!s.ok()) {
            return make_error_response(id, s);
        }
        JsonValue::Object res;
        res["released"] = JsonValue(true);
        return make_success_response(id, JsonValue(std::move(res)));
    }

    if (method == "tessellate") {
        const uint64_t handle = read_optional_u64(params, "handle", 0u);
        if (handle == 0u) {
            return make_error_response(
                id,
                Status::Error(ErrorCode::InvalidArgument, "tessellate requires positive 'handle'"));
        }
        const auto tparams = tessellation_params(params);

        TriangleMesh mesh{};
        const Status s = kernel_->tessellate(handle, tparams, mesh);
        if (!s.ok()) {
            return make_error_response(id, s);
        }

        JsonValue::Array positions;
        positions.reserve(mesh.positions_mm.size());
        for (const double v : mesh.positions_mm) {
            positions.emplace_back(v);
        }
        JsonValue::Array normals;
        normals.reserve(mesh.normals.size());
        for (const double v : mesh.normals) {
            normals.emplace_back(v);
        }
        JsonValue::Array indices;
        indices.reserve(mesh.indices.size());
        for (const uint32_t idx : mesh.indices) {
            indices.emplace_back(idx);
        }

        JsonValue::Object res;
        res["handle"] = JsonValue(mesh.source_handle);
        res["vertex_count"] = JsonValue(mesh.vertex_count());
        res["triangle_count"] = JsonValue(mesh.triangle_count());
        res["face_count"] = JsonValue(mesh.face_count);
        res["positions_mm"] = JsonValue(std::move(positions));
        res["normals"] = JsonValue(std::move(normals));
        res["indices"] = JsonValue(std::move(indices));
        return make_success_response(id, JsonValue(std::move(res)));
    }

    if (method == "tessellate_batch") {
        if (!params || !params->find("handles") || !params->find("handles")->is_array()) {
            return make_error_response(
                id,
                Status::Error(ErrorCode::InvalidArgument, "tessellate_batch requires 'handles' array"));
        }
        const auto& handle_arr = *params->find("handles")->as_array();
        std::vector<ShapeHandle> handles;
        handles.reserve(handle_arr.size());
        for (const auto& item : handle_arr) {
            uint64_t handle = 0;
            if (!read_u64(item, handle)) {
                return make_error_response(
                    id,
                    Status::Error(ErrorCode::InvalidArgument, "all handles must be non-negative integers"));
            }
            handles.push_back(handle);
        }

        const auto tparams = tessellation_params(params);

        std::vector<TriangleMesh> meshes;
        const Status s = kernel_->tessellate_parallel(handles, tparams, pool_, meshes);
        if (!s.ok()) {
            return make_error_response(id, s);
        }

        JsonValue::Array mesh_arr;
        mesh_arr.reserve(meshes.size());
        uint32_t total_triangles = 0;
        for (const auto& mesh : meshes) {
            total_triangles += mesh.triangle_count();
            JsonValue::Object m;
            m["handle"] = JsonValue(mesh.source_handle);
            m["vertex_count"] = JsonValue(mesh.vertex_count());
            m["triangle_count"] = JsonValue(mesh.triangle_count());
            m["face_count"] = JsonValue(mesh.face_count);
            mesh_arr.emplace_back(std::move(m));
        }

        JsonValue::Object res;
        res["meshes"] = JsonValue(std::move(mesh_arr));
        res["total_triangles"] = JsonValue(total_triangles);
        return make_success_response(id, JsonValue(std::move(res)));
    }

    if (method == "probe_file" || method == "import_step") {
        const std::string path = file_path_param(params);
        std::shared_ptr<IFormatAdapter> adapter;
        Status status = plugins_.find_for_file(path, adapter);
        if (!status.ok()) return make_error_response(id, status);

        if (method == "import_step") {
            if (adapter->descriptor().adapter_id != "t0-step") {
                return make_error_response(id, Status::Error(ErrorCode::UnsupportedFormat, "expected a STEP file"));
            }
            ShapeHandle handle = kInvalidShapeHandle;
            status = import_step_shape(path, *kernel_, handle);
            if (!status.ok()) return make_error_response(id, status);
            return make_success_response(id, JsonValue::Object{{"handle", handle}});
        }

        FormatProbeResult probe;
        status = adapter->probe_stream(path, probe);
        if (!status.ok()) return make_error_response(id, status);
        JsonValue::Object result{
            {"adapter_id", adapter->descriptor().adapter_id},
            {"format_id", probe.format_id},
            {"unit_detected", probe.unit_detected},
            {"estimated_instances", probe.estimated_instances},
            {"supports_stage1_bom_stream", probe.supports_stage1_bom_stream},
            {"is_exact_brep", probe.is_exact_brep},
        };
        if (!probe.schema.empty()) result["schema"] = std::move(probe.schema);
        if (probe.format_id == "t0-stl") {
            result["facet_count"] = probe.facet_count;
        }
        if (probe.format_id == "t0-iges") {
            JsonValue::Array types;
            for (const auto type : probe.iges_entity_types) types.emplace_back(type);
            result["entity_count"] = probe.entity_count;
            result["iges_unit_flag"] = probe.iges_unit_flag;
            result["iges_entity_types"] = std::move(types);
        }
        return make_success_response(id, std::move(result));
    }

    if (method == "export_step" || method == "export_shape") {
        const auto handle = read_optional_u64(params, "handle", 0u);
        const auto path = file_path_param(params, "out_path");
        if (handle == 0u || path.empty() || path.find('\0') != std::string::npos) {
            return make_error_response(id, Status::Error(
                ErrorCode::InvalidArgument, "export requires a positive handle and file_path"));
        }
        auto format = read_optional_string(params, "format", read_optional_string(params, "format_id", ""));
        if (method == "export_step") format = "step";
        if (format.empty()) {
            const auto utf8 = std::u8string_view(reinterpret_cast<const char8_t*>(path.data()), path.size());
            const auto ext = std::filesystem::path(utf8).extension().u8string();
            format.assign(ext.begin(), ext.end());
        }
        auto adapter = plugins_.find_by_id(format);
        if (!adapter) adapter = plugins_.find_by_extension(format);
        if (!adapter || !adapter->descriptor().supports_export) {
            return make_error_response(id, Status::Error(ErrorCode::UnsupportedFormat, "format does not support export"));
        }
        FormatExportOptions options;
        options.product_name = read_optional_string(params, "product_name", options.product_name);
        options.tessellation = tessellation_params(params);
        const auto* binary = params ? params->find("binary") : nullptr;
        options.stl_binary = binary && binary->is_bool() ? *binary->as_bool()
                                                        : !read_optional_bool(params, "ascii");
        const Status status = adapter->export_shape(handle, *kernel_, path, options);
        if (!status.ok()) return make_error_response(id, status);
        return make_success_response(id, JsonValue::Object{{"exported", true}});
    }

    if (method == "mass_properties") {
        const auto handle = read_optional_u64(params, "handle", 0u);
        if (handle == 0u) {
            return make_error_response(id, Status::Error(ErrorCode::InvalidArgument, "expected a positive handle"));
        }
        MassProperties props;
        const Status status = kernel_->compute_mass_properties(handle, props);
        if (!status.ok()) return make_error_response(id, status);
        JsonValue::Array inertia;
        for (const auto value : props.inertia_tensor_unit_density) inertia.emplace_back(value);
        return make_success_response(id, JsonValue::Object{
            {"volume_mm3", props.volume_mm3},
            {"surface_area_mm2", props.surface_area_mm2},
            {"centroid_mm", vec3_to_json(props.centroid_mm)},
            {"inertia_tensor_unit_density", std::move(inertia)},
            {"bbox_min", vec3_to_json(props.bbox.min_mm)},
            {"bbox_max", vec3_to_json(props.bbox.max_mm)},
            {"watertight", props.watertight},
            {"face_count", props.face_count},
            {"edge_count", props.edge_count},
        });
    }

    if (method == "serialize_brep") {
        const auto handle = read_optional_u64(params, "handle", 0u);
        if (handle == 0u) {
            return make_error_response(id, Status::Error(ErrorCode::InvalidArgument, "expected a positive handle"));
        }
        std::vector<uint8_t> payload;
        if (!kernel_->serialize_native_brep(handle, payload) || payload.empty()) {
            return make_error_response(id, Status::Error(ErrorCode::InvalidHandle, "could not serialize native B-Rep"));
        }
        if (payload.size() > kMaxNativeBrepBytes) {
            return make_error_response(id, Status::Error(ErrorCode::ProtocolError, "native B-Rep exceeds RPC size limit"));
        }
        return make_success_response(id, JsonValue::Object{{"brep_hex", encode_hex(payload)}});
    }

    if (method == "deserialize_brep") {
        const auto* hex = params ? params->find("brep_hex") : nullptr;
        std::vector<uint8_t> payload;
        if (!hex || !hex->is_string() || !decode_hex(*hex->as_string(), payload)) {
            return make_error_response(id, Status::Error(ErrorCode::InvalidArgument, "expected non-empty brep_hex"));
        }
        ShapeHandle handle = kInvalidShapeHandle;
        const Status status = kernel_->deserialize_native_brep(payload, handle);
        if (!status.ok()) return make_error_response(id, status);
        return make_success_response(id, JsonValue::Object{{"handle", handle}});
    }

    if (method == "hydrator_stats") {
        const auto stats = hydrator_.stats();
        return make_success_response(id, JsonValue::Object{
            {"hits", stats.hits}, {"misses", stats.misses}, {"evictions", stats.evictions},
            {"resident_bytes", static_cast<uint64_t>(stats.resident_bytes)},
        });
    }

    if (method == "release_session") {
        const auto session_id = read_optional_u64(params, "session_id", 0u);
        if (session_id == 0u) {
            return make_error_response(id, Status::Error(ErrorCode::InvalidArgument, "expected a positive session_id"));
        }
        decltype(assembly_sessions_)::node_type session;
        {
            std::lock_guard<std::mutex> lock(sessions_mutex_);
            session = assembly_sessions_.extract(session_id);
        }
        if (session.empty()) {
            return make_error_response(id, Status::Error(ErrorCode::NotFound, "unknown assembly session_id"));
        }
        return make_success_response(id, JsonValue::Object{{"released", true}});
    }

    if (method == "import_assembly_stage1") {
        auto session = std::make_shared<AssemblySession>(*kernel_, hydrator_);
        auto& graph = session->graph;
        const auto* explicit_path = params ? params->find("file_path") : nullptr;
        const std::string source_path = read_optional_string(params, "source_path", "");
        const std::string path = explicit_path ? file_path_param(params) : source_path;
        const auto instance_count = read_optional_u64(params, "instance_count", 0u);
        const auto prototype_count = read_optional_u64(params, "prototype_count", 0u);
        if (explicit_path && (!explicit_path->is_string() || path.empty())) {
            return make_error_response(id, Status::Error(ErrorCode::InvalidArgument, "expected a non-empty file_path"));
        }

        std::shared_ptr<IFormatAdapter> adapter;
        Status status = path == "synthetic" || path.empty()
            ? Status::Error(ErrorCode::InvalidArgument, "expected a real file_path")
            : plugins_.find_for_file(path, adapter);
        if (status.ok()) {
            status = adapter->import_stage1_bom(path, *kernel_, graph);
        } else if (path == "synthetic" || read_optional_bool(params, "test_mode") ||
                   (!explicit_path && instance_count > 0u &&
                    (path.empty() || status.code == ErrorCode::IoError))) {
            // The legacy count-based request without file_path is a synthetic test fixture.
            if (instance_count == 0u || instance_count > UINT32_MAX || prototype_count > UINT32_MAX) {
                return make_error_response(id, Status::Error(ErrorCode::InvalidArgument, "invalid synthetic assembly counts"));
            }
            Stage1AssemblySpec spec{};
            spec.source_path = path.empty() ? "memory://assembly.step" : path;
            spec.format_id = read_optional_string(params, "format_id", "step");
            spec.instance_count = static_cast<uint32_t>(instance_count);
            spec.prototype_count = static_cast<uint32_t>(prototype_count);
            status = pool_.ingest_assembly_stage1(spec, *kernel_, graph, nullptr);
        }
        if (status.ok()) status = session->register_prototypes();
        if (!status.ok()) return make_error_response(id, status);

        const uint64_t session_id = next_session_id_.fetch_add(1u, std::memory_order_relaxed);
        const uint32_t inst_count = static_cast<uint32_t>(graph.instances.size());
        const uint32_t proto_count = static_cast<uint32_t>(graph.prototypes.size());
        const double elapsed_ms = graph.elapsed_ms;
        const BoundingBox3d bbox = graph.global_aabb;
        const auto format_id = graph.format_id;
        const auto unit = graph.unit_detected;

        {
            std::lock_guard<std::mutex> lock(sessions_mutex_);
            assembly_sessions_.emplace(session_id, std::move(session));
        }

        JsonValue::Object res;
        res["session_id"] = JsonValue(session_id);
        res["instance_count"] = JsonValue(inst_count);
        res["format_id"] = JsonValue(format_id);
        res["unit_detected"] = JsonValue(unit);
        res["prototype_count"] = JsonValue(proto_count);
        res["elapsed_ms"] = JsonValue(elapsed_ms);
        res["bbox_min"] = vec3_to_json(bbox.min_mm);
        res["bbox_max"] = vec3_to_json(bbox.max_mm);
        return make_success_response(id, JsonValue(std::move(res)));
    }

    if (method == "import_assembly_stage2") {
        const uint64_t session_id = read_optional_u64(params, "session_id", 0u);
        if (session_id == 0u) {
            return make_error_response(
                id,
                Status::Error(ErrorCode::InvalidArgument, "import_assembly_stage2 requires 'session_id'"));
        }

        std::shared_ptr<AssemblySession> session;
        {
            std::lock_guard<std::mutex> lock(sessions_mutex_);
            const auto it = assembly_sessions_.find(session_id);
            if (it == assembly_sessions_.end()) {
                return make_error_response(
                    id,
                    Status::Error(ErrorCode::NotFound, "unknown assembly session_id"));
            }
            session = it->second;
        }

        const auto tparams = tessellation_params(params);

        // OCCT tessellation updates triangulations on the underlying shape.
        std::lock_guard<std::mutex> tessellation_lock(session->tessellation_mutex);
        Stage2AssemblyResult stage2{};
        const Status s = pool_.ingest_assembly_stage2(
            session->graph, *kernel_, tparams, stage2, nullptr,
            [&](std::size_t i, TriangleMesh& mesh) {
                LazyBRepHydrator::Lease lease;
                const Status status = hydrator_.acquire(session->keys[i], lease, true);
                return status.ok() ? kernel_->tessellate(lease.handle(), tparams, mesh) : status;
            });
        if (!s.ok()) {
            return make_error_response(id, s);
        }

        JsonValue::Object res;
        res["session_id"] = JsonValue(session_id);
        res["tessellated_count"] = JsonValue(stage2.tessellated_count);
        res["total_triangles"] = JsonValue(stage2.total_triangles);
        res["elapsed_ms"] = JsonValue(stage2.elapsed_ms);
        return make_success_response(id, JsonValue(std::move(res)));
    }

    if (method == "shutdown") {
        out_should_shutdown = true;
        JsonValue::Object res;
        res["shutting_down"] = JsonValue(true);
        return make_success_response(id, JsonValue(std::move(res)));
    }

    return make_error_response(
        id,
        Status::Error(ErrorCode::UnsupportedOperation, "unknown RPC method: " + method));
}

int GeomdService::run_framed_loop(std::istream& in, std::ostream& out) {
#if CAD_GEOMD_HAS_OCCT
    if (&out == &std::cout) {
        // The daemon owns stdout as a binary stream. Route OCCT diagnostics elsewhere.
        static std::once_flag redirect_occt_output;
        std::call_once(redirect_occt_output, [] {
            auto messenger = Message::DefaultMessenger();
            messenger->RemovePrinters(STANDARD_TYPE(Message_PrinterOStream));
            messenger->AddPrinter(new Message_PrinterOStream("cerr", false, Message_Warning));
        });
    }
#endif
    while (true) {
        std::string payload;
        bool eof = false;
        const Status rs = read_frame(in, payload, eof);
        if (eof) {
            return 0;
        }
        if (!rs.ok()) {
            emit_geomd_diag("R011_IPC_FAILED", "read_frame", env_trace_id(), rs.message);
            const std::string err_json = serialize_json(make_error_response(JsonValue(nullptr), rs));
            (void)write_frame(out, err_json);
            return 1;
        }

        bool should_shutdown = false;
        const std::string resp_json = handle_request_json(payload, should_shutdown);
        const Status ws = write_frame(out, resp_json);
        if (!ws.ok()) {
            emit_geomd_diag("R011_IPC_FAILED", "write_frame", env_trace_id(), ws.message);
            return 1;
        }
        if (should_shutdown) {
            return 0;
        }
    }
}

} // namespace cad_geomd
