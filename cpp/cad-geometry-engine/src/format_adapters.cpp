#include "iformat_adapter.hpp"

#include <algorithm>
#include <array>
#include <bit>
#include <cctype>
#include <charconv>
#include <chrono>
#include <cmath>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <locale>
#include <mutex>
#include <sstream>
#include <stdexcept>
#include <type_traits>
#include <utility>

#if CAD_GEOMD_HAS_OCCT
#include <BRepBndLib.hxx>
#include <BRepTools.hxx>
#include <BRep_Builder.hxx>
#include <Bnd_Box.hxx>
#include <DESTEP_Parameters.hxx>
#include <IGESControl_Reader.hxx>
#include <IGESData_IGESModel.hxx>
#include <STEPCAFControl_Reader.hxx>
#include <STEPCAFControl_Writer.hxx>
#include <STEPConstruct_ExternRefs.hxx>
#include <Standard_Failure.hxx>
#include <TCollection_HAsciiString.hxx>
#include <NCollection_Sequence.hxx>
#include <TDF_Label.hxx>
#include <TDF_Tool.hxx>
#include <TDataStd_Name.hxx>
#include <TDocStd_Document.hxx>
#include <TopLoc_Location.hxx>
#include <TopoDS_Shape.hxx>
#include <XCAFApp_Application.hxx>
#include <XCAFDoc_DocumentTool.hxx>
#include <XCAFDoc_ShapeTool.hxx>
#include <gp_Quaternion.hxx>
#endif

#if defined(CAD_GEOMD_HAS_3MF) && CAD_GEOMD_HAS_3MF
#include <boost/property_tree/xml_parser.hpp>
#include <zlib.h>
#endif

namespace cad_geomd {

namespace {

std::string to_lower_ascii(std::string_view input) {
    std::string out;
    out.reserve(input.size());
    for (const char ch : input) {
        out.push_back(static_cast<char>(std::tolower(static_cast<unsigned char>(ch))));
    }
    return out;
}

std::vector<std::string> split_csv_extensions(std::string_view csv) {
    std::vector<std::string> exts;
    std::size_t start = 0;
    while (start <= csv.size()) {
        const std::size_t comma = csv.find(',', start);
        const std::string_view token =
            (comma == std::string_view::npos) ? csv.substr(start) : csv.substr(start, comma - start);
        std::size_t b = 0;
        while (b < token.size() && std::isspace(static_cast<unsigned char>(token[b]))) {
            ++b;
        }
        std::size_t e = token.size();
        while (e > b && std::isspace(static_cast<unsigned char>(token[e - 1]))) {
            --e;
        }
        const std::string norm = PluginRegistry::normalize_extension(token.substr(b, e - b));
        if (!norm.empty()) {
            exts.push_back(norm);
        }
        if (comma == std::string_view::npos) {
            break;
        }
        start = comma + 1;
    }
    return exts;
}

constexpr uint32_t kNoIndex = std::numeric_limits<uint32_t>::max();
constexpr std::size_t kProbeBytes = 8192;

std::filesystem::path utf8_path(std::string_view path) {
    return std::filesystem::path(std::u8string_view(reinterpret_cast<const char8_t*>(path.data()), path.size()));
}

bool valid_path(std::string_view path) {
    return !path.empty() && path.find('\0') == std::string_view::npos;
}

std::string_view header_text(std::span<const uint8_t> header) {
    if (header.empty()) return {};
    return {reinterpret_cast<const char*>(header.data()), header.size()};
}

std::string_view skip_text_prefix(std::string_view text) {
    if (text.starts_with("\xef\xbb\xbf")) text.remove_prefix(3);
    const auto start = text.find_first_not_of(" \t\r\n");
    return start == text.npos ? std::string_view{} : text.substr(start);
}

uint32_t read_le(std::span<const uint8_t> bytes) {
    uint32_t value = 0;
    for (std::size_t i = 0; i < bytes.size(); ++i) {
        value |= static_cast<uint32_t>(bytes[i]) << (8 * i);
    }
    return value;
}

Status read_prefix(std::ifstream& file, std::array<uint8_t, kProbeBytes>& bytes,
                   std::span<const uint8_t>& header, uint64_t& size) {
    if (!file) return Status::Error(ErrorCode::IoError, "could not open input file");
    file.seekg(0, std::ios::end);
    const auto end = file.tellg();
    if (end < 0) return Status::Error(ErrorCode::IoError, "could not determine input file size");
    size = static_cast<uint64_t>(end);
    const auto count = static_cast<std::size_t>(std::min<uint64_t>(size, bytes.size()));
    file.seekg(0);
    if (!file.read(reinterpret_cast<char*>(bytes.data()), static_cast<std::streamsize>(count))) {
        return Status::Error(ErrorCode::IoError, "could not read input file header");
    }
    file.seekg(0);
    header = std::span<const uint8_t>(bytes).first(count);
    return Status::Ok();
}

bool stl_binary_layout(std::span<const uint8_t> header, uint64_t size) {
    return header.size() >= 84 && size == 84u + 50ull * read_le(header.subspan(80, 4));
}

bool ascii_stl_header(std::string_view text) {
    return text.starts_with("solid ") || text.starts_with("solid\r") ||
           text.starts_with("solid\n") || text.starts_with("solid\t");
}

bool iges_header(std::string_view text) {
    const auto line_end = text.find_first_of("\r\n");
    return text.size() >= 80 && (line_end == text.npos || line_end >= 80) &&
           (text[72] == 'S' || text[72] == 'G') &&
           text.substr(73, 7).find_first_not_of(" 0123456789") == text.npos &&
           std::isdigit(static_cast<unsigned char>(text[79]));
}

bool xml_root_is(std::string_view text, std::string_view name) {
    text = skip_text_prefix(text);
    for (;;) {
        std::string_view terminator;
        if (text.starts_with("<?")) terminator = "?>";
        else if (text.starts_with("<!--")) terminator = "-->";
        else break;
        const auto end = text.find(terminator);
        if (end == text.npos) return false;
        text = skip_text_prefix(text.substr(end + terminator.size()));
    }
    if (text.empty() || text.front() != '<') return false;
    text.remove_prefix(1);
    const auto end = text.find_first_of(" \t\r\n/>");
    return end != text.npos && text.substr(0, end) == name;
}

bool usdz_header(std::span<const uint8_t> header) {
    if (header.size() < 30 || read_le(header.first(4)) != 0x04034b50u ||
        read_le(header.subspan(8, 2)) != 0) return false;
    const auto name_size = read_le(header.subspan(26, 2));
    const auto data_offset = 30u + name_size + read_le(header.subspan(28, 2));
    if (data_offset >= header.size()) return false;
    const auto text = header_text(header.subspan(data_offset));
    return text.starts_with("#usda ") || text.starts_with("PXR-USDC");
}

bool has_signature(std::string_view id, std::span<const uint8_t> header, uint64_t size) {
    const std::string_view raw = header_text(header);
    const std::string_view text = skip_text_prefix(raw);
    if (id == "t0-step") return text.starts_with("ISO-10303-21;");
    if (id == "t0-brep") {
        return text.starts_with("DBRep_DrawableShape") || text.starts_with("CASCADE Topology V");
    }
    if (id == "t0-iges") return iges_header(raw);
    if (id == "t0-stl") return stl_binary_layout(header, size) || ascii_stl_header(text);
    if (id == "t0-3mf") return raw.starts_with("PK\x03\x04");
    if (id == "t1-openusd") {
        return text.starts_with("#usda ") || raw.starts_with("PXR-USDC") || usdz_header(header);
    }
    if (id == "t1-urdf") return xml_root_is(text, "robot");
    return !header.empty();
}

void include_point(BoundingBox3d& box, const Vec3d& point) {
    box.min_mm.x = std::min(box.min_mm.x, point.x);
    box.min_mm.y = std::min(box.min_mm.y, point.y);
    box.min_mm.z = std::min(box.min_mm.z, point.z);
    box.max_mm.x = std::max(box.max_mm.x, point.x);
    box.max_mm.y = std::max(box.max_mm.y, point.y);
    box.max_mm.z = std::max(box.max_mm.z, point.z);
}

#if CAD_GEOMD_HAS_OCCT
void include_box(BoundingBox3d& box, const BoundingBox3d& other) {
    include_point(box, other.min_mm);
    include_point(box, other.max_mm);
}
#endif

BoundingBox3d mesh_bounds(const TriangleMesh& mesh) {
    const Vec3d first{mesh.positions_mm[0], mesh.positions_mm[1], mesh.positions_mm[2]};
    BoundingBox3d box{first, first};
    for (std::size_t i = 3; i < mesh.positions_mm.size(); i += 3) {
        include_point(box, {mesh.positions_mm[i], mesh.positions_mm[i + 1], mesh.positions_mm[i + 2]});
    }
    return box;
}

bool finite_point(const Vec3d& v) {
    return std::isfinite(v.x) && std::isfinite(v.y) && std::isfinite(v.z);
}

Vec3d facet_normal(const Vec3d& a, const Vec3d& b, const Vec3d& c) {
    const Vec3d u{b.x - a.x, b.y - a.y, b.z - a.z};
    const Vec3d v{c.x - a.x, c.y - a.y, c.z - a.z};
    const Vec3d n{u.y * v.z - u.z * v.y, u.z * v.x - u.x * v.z, u.x * v.y - u.y * v.x};
    const double length = std::hypot(n.x, n.y, n.z);
    return length > 0 && std::isfinite(length) ? Vec3d{n.x / length, n.y / length, n.z / length} : Vec3d{};
}

bool add_stl_facet(TriangleMesh& mesh, const std::array<Vec3d, 3>& vertices) {
    if (!std::all_of(vertices.begin(), vertices.end(), finite_point) ||
        mesh.vertex_count() > kNoIndex - 3) return false;
    const Vec3d n = facet_normal(vertices[0], vertices[1], vertices[2]);
    for (const auto& v : vertices) {
        mesh.indices.push_back(mesh.vertex_count());
        mesh.positions_mm.insert(mesh.positions_mm.end(), {v.x, v.y, v.z});
        mesh.normals.insert(mesh.normals.end(), {n.x, n.y, n.z});
    }
    return true;
}

Status invalid_format(std::string_view format) {
    return Status::Error(ErrorCode::UnsupportedFormat, "invalid or unsupported " + std::string(format) + " file");
}

Status read_stl(std::ifstream& file, std::span<const uint8_t> header, uint64_t size,
                uint64_t& facet_count, TriangleMesh* mesh) {
    if (stl_binary_layout(header, size)) {
        const uint32_t count = read_le(header.subspan(80, 4));
        if (count == 0) return invalid_format("STL");
        facet_count = count;
        if (!mesh) return Status::Ok();
        if (count > kNoIndex / 3) return invalid_format("STL");
        file.seekg(84);
        std::array<uint8_t, 50> facet{};
        for (uint32_t i = 0; i < count; ++i) {
            if (!file.read(reinterpret_cast<char*>(facet.data()), facet.size())) return invalid_format("STL");
            const auto coordinate = [&facet](std::size_t offset) {
                return static_cast<double>(std::bit_cast<float>(read_le(std::span(facet).subspan(offset, 4))));
            };
            std::array<Vec3d, 3> vertices{};
            for (std::size_t j = 0; j < vertices.size(); ++j) {
                const auto offset = 12 + j * 12;
                vertices[j] = {coordinate(offset), coordinate(offset + 4), coordinate(offset + 8)};
            }
            if (!add_stl_facet(*mesh, vertices)) return invalid_format("STL");
        }
    } else {
        file.imbue(std::locale::classic());
        if (header_text(header).starts_with("\xef\xbb\xbf")) file.seekg(3);
        std::string token;
        bool in_solid = false;
        const auto expect = [&file, &token](std::string_view expected) {
            return (file >> token) && token == expected;
        };
        while (file >> token) {
            if (token == "solid" && !in_solid) {
                in_solid = true;
                std::getline(file, token);
            } else if (token == "endsolid" && in_solid) {
                in_solid = false;
                std::getline(file, token);
            } else if (token == "facet" && in_solid) {
                Vec3d normal;
                if (!expect("normal") || !(file >> normal.x >> normal.y >> normal.z) ||
                    !expect("outer") || !expect("loop")) return invalid_format("STL");
                std::array<Vec3d, 3> vertices{};
                for (auto& v : vertices) {
                    if (!expect("vertex") || !(file >> v.x >> v.y >> v.z)) return invalid_format("STL");
                }
                if (!expect("endloop") || !expect("endfacet") ||
                    !std::all_of(vertices.begin(), vertices.end(), finite_point) ||
                    (mesh && !add_stl_facet(*mesh, vertices))) {
                    return invalid_format("STL");
                }
                ++facet_count;
            } else {
                return invalid_format("STL");
            }
        }
        if (in_solid || !file.eof()) return invalid_format("STL");
    }
    if (mesh) mesh->face_count = mesh->triangle_count();
    return facet_count != 0 ? Status::Ok() : invalid_format("STL");
}

void add_single_prototype(Stage1AssemblyGraph& graph, Stage1PrototypeEntry entry) {
    Stage1InstanceNode instance;
    instance.prototype_index = 0;
    instance.name = entry.prototype_name;
    instance.world_aabb = entry.local_aabb;
    graph.global_aabb = entry.local_aabb;
    graph.prototypes.push_back(std::move(entry));
    graph.instances.push_back(std::move(instance));
}

Status write_stl(std::string_view path, const TriangleMesh& mesh, bool binary) {
    if (mesh.positions_mm.size() % 3 != 0 || mesh.indices.size() % 3 != 0 ||
        mesh.positions_mm.size() / 3 > kNoIndex || mesh.indices.size() / 3 > kNoIndex ||
        mesh.indices.empty() || std::any_of(mesh.indices.begin(), mesh.indices.end(),
            [&mesh](uint32_t i) { return i >= mesh.vertex_count(); }) ||
        std::any_of(mesh.positions_mm.begin(), mesh.positions_mm.end(), [binary](double value) {
            return !std::isfinite(value) || (binary && std::abs(value) > std::numeric_limits<float>::max());
        })) {
        return Status::Error(ErrorCode::GeometryFailure, "kernel returned an invalid STL mesh");
    }
    std::ofstream file(utf8_path(path), std::ios::binary | std::ios::trunc);
    if (!file) return Status::Error(ErrorCode::IoError, "could not open STL output file");
    const auto write_u32 = [&file](uint32_t n) {
        for (int shift = 0; shift < 32; shift += 8) file.put(static_cast<char>((n >> shift) & 0xff));
    };
    const auto write_point = [&](const Vec3d& v) {
        if (binary) {
            for (double c : {v.x, v.y, v.z}) write_u32(std::bit_cast<uint32_t>(static_cast<float>(c)));
        } else {
            file << v.x << ' ' << v.y << ' ' << v.z << '\n';
        }
    };
    if (binary) {
        std::array<char, 80> header{};
        constexpr std::string_view name = "cad-geomd STL";
        std::copy(name.begin(), name.end(), header.begin());
        file.write(header.data(), header.size());
        write_u32(mesh.triangle_count());
    } else {
        file.imbue(std::locale::classic());
        file << std::setprecision(std::numeric_limits<double>::max_digits10) << "solid cad_geomd\n";
    }
    for (std::size_t i = 0; i < mesh.indices.size() && file; i += 3) {
        std::array<Vec3d, 3> vertices{};
        for (std::size_t j = 0; j < vertices.size(); ++j) {
            const auto index = static_cast<std::size_t>(mesh.indices[i + j]) * 3;
            vertices[j] = {mesh.positions_mm[index], mesh.positions_mm[index + 1], mesh.positions_mm[index + 2]};
        }
        if (!binary) file << "  facet normal ";
        write_point(facet_normal(vertices[0], vertices[1], vertices[2]));
        if (!binary) file << "    outer loop\n";
        for (const auto& v : vertices) {
            if (!binary) file << "      vertex ";
            write_point(v);
        }
        if (binary) file.put('\0').put('\0');
        else file << "    endloop\n  endfacet\n";
    }
    if (!binary) file << "endsolid cad_geomd\n";
    file.close();
    return file ? Status::Ok() : Status::Error(ErrorCode::IoError, "could not write STL output file");
}

#if defined(CAD_GEOMD_HAS_3MF) && CAD_GEOMD_HAS_3MF
constexpr uint64_t kMaxModelBytes = 64u * 1024u * 1024u;
constexpr std::string_view kModelRelationship =
    "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel";

void require_3mf(bool condition, const char* message) {
    if (!condition) throw std::runtime_error(message);
}

void read_zip_at(std::ifstream& file, uint64_t offset, std::span<uint8_t> bytes) {
    file.seekg(static_cast<std::streamoff>(offset));
    require_3mf(static_cast<bool>(file.read(reinterpret_cast<char*>(bytes.data()),
        static_cast<std::streamsize>(bytes.size()))), "truncated ZIP entry");
}

std::string zip_entry(std::ifstream& file, uint64_t size, std::string_view name) {
    // ZIP offsets come from the central directory, including for entries with data descriptors.
    std::vector<uint8_t> tail(static_cast<std::size_t>(std::min<uint64_t>(size, 65535u + 22u)));
    require_3mf(tail.size() >= 22, "missing ZIP directory");
    read_zip_at(file, size - tail.size(), tail);
    auto end = tail.size() - 22;
    const auto bytes = std::span<const uint8_t>(tail);
    while (read_le(bytes.subspan(end, 4)) != 0x06054b50u ||
           end + 22 + read_le(bytes.subspan(end + 20, 2)) != tail.size()) {
        require_3mf(end != 0, "missing ZIP directory");
        --end;
    }
    require_3mf(read_le(bytes.subspan(end + 4, 4)) == 0, "multi-disk ZIP is unsupported");
    const auto count = read_le(bytes.subspan(end + 10, 2));
    uint64_t offset = read_le(bytes.subspan(end + 16, 4));
    const uint64_t directory_end = offset + read_le(bytes.subspan(end + 12, 4));
    require_3mf(directory_end <= size - tail.size() + end, "invalid ZIP directory range");
    for (uint32_t i = 0; i < count; ++i) {
        std::array<uint8_t, 46> central{};
        require_3mf(offset + central.size() <= directory_end, "truncated ZIP directory");
        read_zip_at(file, offset, central);
        const auto field = [&central](std::size_t pos, std::size_t len) {
            return read_le(std::span(central).subspan(pos, len));
        };
        require_3mf(field(0, 4) == 0x02014b50u, "invalid ZIP directory entry");
        const auto name_size = field(28, 2);
        const auto name_offset = offset + central.size();
        offset = name_offset + name_size + field(30, 2) + field(32, 2);
        require_3mf(offset <= directory_end, "invalid ZIP entry range");
        if (name_size != name.size()) continue;
        std::vector<uint8_t> entry_name(name_size);
        read_zip_at(file, name_offset, entry_name);
        if (header_text(entry_name) != name) continue;

        const uint32_t method = field(10, 2);
        const uint32_t compressed_size = field(20, 4);
        const uint32_t decoded_size = field(24, 4);
        const uint64_t local_offset = field(42, 4);
        require_3mf((field(8, 2) & 1u) == 0 && (method == 0 || method == 8) &&
                    compressed_size <= kMaxModelBytes && decoded_size > 0 && decoded_size <= kMaxModelBytes,
                    "unsupported ZIP compression, encryption or part size");
        std::array<uint8_t, 30> local{};
        require_3mf(local_offset + local.size() <= directory_end, "invalid ZIP local header offset");
        read_zip_at(file, local_offset, local);
        const auto local_bytes = std::span(local);
        require_3mf(read_le(local_bytes.first(4)) == 0x04034b50u, "invalid ZIP local header");
        const uint64_t data_offset = local_offset + local.size() +
            read_le(local_bytes.subspan(26, 2)) + read_le(local_bytes.subspan(28, 2));
        require_3mf(data_offset + compressed_size <= directory_end, "invalid ZIP data range");
        std::vector<uint8_t> compressed(compressed_size);
        read_zip_at(file, data_offset, compressed);
        std::string result;
        if (method == 0) {
            require_3mf(compressed_size == decoded_size, "invalid stored ZIP part size");
            result.assign(reinterpret_cast<const char*>(compressed.data()), compressed.size());
        } else {
            result.resize(decoded_size);
            z_stream stream{};
            stream.next_in = compressed.data();
            stream.avail_in = static_cast<uInt>(compressed.size());
            stream.next_out = reinterpret_cast<Bytef*>(result.data());
            stream.avail_out = static_cast<uInt>(result.size());
            require_3mf(inflateInit2(&stream, -MAX_WBITS) == Z_OK, "could not initialize ZIP inflater");
            const auto rc = inflate(&stream, Z_FINISH);
            inflateEnd(&stream);
            require_3mf(rc == Z_STREAM_END && stream.total_out == decoded_size &&
                        stream.total_in == compressed_size, "invalid deflated ZIP part");
        }
        require_3mf(crc32(0, reinterpret_cast<const Bytef*>(result.data()), decoded_size) == field(16, 4),
                    "invalid ZIP part checksum");
        return result;
    }
    throw std::runtime_error("required ZIP part is missing");
}

using XmlNode = boost::property_tree::ptree;

std::string_view xml_local_name(std::string_view name) {
    const auto prefix = name.rfind(':');
    return prefix == name.npos ? name : name.substr(prefix + 1);
}

const XmlNode* xml_child(const XmlNode& node, std::string_view name) {
    for (const auto& [key, child] : node) {
        if (xml_local_name(key) == name) return &child;
    }
    return nullptr;
}

const XmlNode& required_child(const XmlNode& node, std::string_view name) {
    const auto* child = xml_child(node, name);
    require_3mf(child != nullptr, "missing required XML element");
    return *child;
}

std::string attribute(const XmlNode& node, const char* name) {
    return node.get<std::string>(std::string("<xmlattr>.") + name, "");
}

XmlNode parse_part(std::string text) {
    require_3mf(text.find("<!DOCTYPE") == text.npos, "XML document types are unsupported");
    std::istringstream input(std::move(text));
    XmlNode tree;
    boost::property_tree::read_xml(input, tree, boost::property_tree::xml_parser::no_comments);
    return tree;
}

std::string model_part_name(const XmlNode& relationships) {
    std::string result;
    for (const auto& [name, relation] : relationships) {
        if (xml_local_name(name) != "Relationship" || attribute(relation, "Type") != kModelRelationship) continue;
        require_3mf(result.empty() && attribute(relation, "TargetMode") != "External",
                    "ambiguous or external 3MF model reference");
        const auto target = attribute(relation, "Target");
        for (std::size_t i = target.starts_with('/') ? 1u : 0u; i < target.size(); ++i) {
            if (target[i] != '%') {
                result += target[i];
                continue;
            }
            unsigned value = 0;
            require_3mf(i + 2 < target.size(), "invalid escaped 3MF model path");
            const auto decoded = std::from_chars(target.data() + i + 1, target.data() + i + 3, value, 16);
            require_3mf(decoded.ec == std::errc{} && decoded.ptr == target.data() + i + 3,
                        "invalid escaped 3MF model path");
            result += static_cast<char>(value);
            i += 2;
        }
        require_3mf(!result.empty() && !result.starts_with('/') &&
                    result.find_first_of("\\:?#") == result.npos && result.find('\0') == result.npos,
                    "invalid 3MF model path");
    }
    require_3mf(!result.empty(), "missing 3MF model relationship");
    return result;
}

struct Affine3mf {
    // 3MF uses row vectors and places translation in the fourth row.
    std::array<double, 12> values{1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0};

    Vec3d apply(Vec3d point) const {
        const auto& m = values;
        return {point.x * m[0] + point.y * m[3] + point.z * m[6] + m[9],
                point.x * m[1] + point.y * m[4] + point.z * m[7] + m[10],
                point.x * m[2] + point.y * m[5] + point.z * m[8] + m[11]};
    }

    bool mirrored() const {
        const auto& m = values;
        return m[0] * (m[4] * m[8] - m[5] * m[7]) -
               m[1] * (m[3] * m[8] - m[5] * m[6]) +
               m[2] * (m[3] * m[7] - m[4] * m[6]) < 0;
    }
};

Affine3mf transform_3mf(const XmlNode& node, const Affine3mf& parent) {
    const auto text = attribute(node, "transform");
    if (text.empty()) return parent;
    std::istringstream input(text);
    input.imbue(std::locale::classic());
    Affine3mf transform;
    for (auto& x : transform.values) {
        require_3mf(static_cast<bool>(input >> x) && std::isfinite(x), "invalid 3MF transform");
    }
    input >> std::ws;
    require_3mf(input.eof(), "invalid 3MF transform");
    const Vec3d origin = parent.apply({0, 0, 0});
    for (std::size_t i = 0; i < transform.values.size(); i += 3) {
        const auto p = parent.apply({transform.values[i], transform.values[i + 1], transform.values[i + 2]});
        const auto base = i == 9 ? Vec3d{} : origin;
        transform.values[i] = p.x - base.x;
        transform.values[i + 1] = p.y - base.y;
        transform.values[i + 2] = p.z - base.z;
    }
    return transform;
}

bool parse_strict_decimal(std::string_view token, double& value) {
    if (token.empty()) return false;
    std::size_t i = 0;
    if (token[i] == '-') ++i;
    bool has_digits = false;
    while (i < token.size() && token[i] >= '0' && token[i] <= '9') {
        has_digits = true;
        ++i;
    }
    if (i < token.size() && token[i] == '.') {
        ++i;
        while (i < token.size() && token[i] >= '0' && token[i] <= '9') {
            has_digits = true;
            ++i;
        }
    }
    if (!has_digits) return false;
    if (i < token.size() && (token[i] == 'e' || token[i] == 'E')) {
        ++i;
        if (i < token.size() && (token[i] == '+' || token[i] == '-')) ++i;
        const std::size_t exp_start = i;
        while (i < token.size() && token[i] >= '0' && token[i] <= '9') ++i;
        if (i == exp_start) return false;
    }
    if (i != token.size()) return false;
    std::istringstream input{std::string(token)};
    input.imbue(std::locale::classic());
    double parsed = 0.0;
    if (!(input >> std::noskipws >> parsed) ||
        input.peek() != std::char_traits<char>::eof() ||
        !std::isfinite(parsed)) {
        return false;
    }
    value = parsed;
    return true;
}

template <typename T>
T number_attribute(const XmlNode& node, const char* name) {
    const auto text = attribute(node, name);
    const auto value_text = (text.starts_with('+') && text.size() > 1 && text[1] != '-')
        ? std::string_view(text).substr(1)
        : std::string_view(text);
    T value{};
    if constexpr (std::is_floating_point_v<T>) {
        double parsed = 0.0;
        require_3mf(parse_strict_decimal(value_text, parsed), "invalid numeric 3MF attribute");
        value = static_cast<T>(parsed);
    } else {
        const auto result = std::from_chars(value_text.data(), value_text.data() + value_text.size(), value);
        require_3mf(result.ec == std::errc{} && result.ptr == value_text.data() + value_text.size(),
                    "invalid numeric 3MF attribute");
    }
    return value;
}

void append_3mf_object(const XmlNode& reference, const std::unordered_map<uint32_t, const XmlNode*>& objects,
                       const Affine3mf& parent, double scale, unsigned depth, TriangleMesh& mesh) {
    require_3mf(depth < 64, "excessively nested or cyclic 3MF components");
    for (const auto& [key, value] : required_child(reference, "<xmlattr>")) {
        (void)value;
        require_3mf(xml_local_name(key) != "path", "external 3MF component parts are unsupported");
    }
    const auto found = objects.find(number_attribute<uint32_t>(reference, "objectid"));
    require_3mf(found != objects.end(), "3MF references an unknown object");
    const auto& object = *found->second;
    const auto transform = transform_3mf(reference, parent);
    if (const auto* components = xml_child(object, "components")) {
        bool has_components = false;
        for (const auto& [name, component] : *components) {
            if (xml_local_name(name) != "component") continue;
            has_components = true;
            append_3mf_object(component, objects, transform, scale, depth + 1, mesh);
        }
        require_3mf(has_components, "empty 3MF components object");
        return;
    }
    const auto& object_mesh = required_child(object, "mesh");
    const auto first = mesh.vertex_count();
    const auto first_index = mesh.indices.size();
    constexpr std::size_t max_values = kMaxModelBytes / sizeof(double);
    for (const auto& [name, vertex] : required_child(object_mesh, "vertices")) {
        if (xml_local_name(name) != "vertex") continue;
        require_3mf(mesh.positions_mm.size() < max_values, "3MF mesh exceeds the vertex limit");
        const auto p = transform.apply({number_attribute<double>(vertex, "x"),
                                        number_attribute<double>(vertex, "y"),
                                        number_attribute<double>(vertex, "z")});
        const Vec3d mm{p.x * scale, p.y * scale, p.z * scale};
        require_3mf(finite_point(mm), "non-finite 3MF vertex");
        mesh.positions_mm.insert(mesh.positions_mm.end(), {mm.x, mm.y, mm.z});
    }
    for (const auto& [name, triangle] : required_child(object_mesh, "triangles")) {
        if (xml_local_name(name) != "triangle") continue;
        require_3mf(mesh.indices.size() < max_values, "3MF mesh exceeds the index limit");
        std::array ids{number_attribute<uint32_t>(triangle, "v1"),
                       number_attribute<uint32_t>(triangle, "v2"),
                       number_attribute<uint32_t>(triangle, "v3")};
        if (transform.mirrored()) std::swap(ids[1], ids[2]);
        for (uint32_t index : ids) {
            require_3mf(index < mesh.vertex_count() - first, "3MF triangle index is out of range");
            mesh.indices.push_back(first + index);
        }
    }
    require_3mf(mesh.indices.size() > first_index, "empty 3MF mesh object");
}

void fill_mesh_normals(TriangleMesh& mesh) {
    mesh.normals.resize(mesh.positions_mm.size());
    for (std::size_t i = 0; i < mesh.indices.size(); i += 3) {
        std::array<Vec3d, 3> vertices{};
        std::array<std::size_t, 3> offsets{};
        for (std::size_t j = 0; j < vertices.size(); ++j) {
            const auto offset = static_cast<std::size_t>(mesh.indices[i + j]) * 3;
            offsets[j] = offset;
            vertices[j] = {mesh.positions_mm[offset], mesh.positions_mm[offset + 1], mesh.positions_mm[offset + 2]};
        }
        const auto normal = facet_normal(vertices[0], vertices[1], vertices[2]);
        for (const auto offset : offsets) {
            mesh.normals[offset] += normal.x;
            mesh.normals[offset + 1] += normal.y;
            mesh.normals[offset + 2] += normal.z;
        }
    }
    for (std::size_t i = 0; i < mesh.normals.size(); i += 3) {
        const double length = std::hypot(mesh.normals[i], mesh.normals[i + 1], mesh.normals[i + 2]);
        if (length > 0) {
            mesh.normals[i] /= length;
            mesh.normals[i + 1] /= length;
            mesh.normals[i + 2] /= length;
        }
    }
}

Status read_3mf(std::ifstream& file, uint64_t size, FormatProbeResult& probe, TriangleMesh* mesh) {
    try {
        const auto relations = parse_part(zip_entry(file, size, "_rels/.rels"));
        const auto model_name = model_part_name(required_child(relations, "Relationships"));
        const auto document = parse_part(zip_entry(file, size, model_name));
        const auto& model = required_child(document, "model");
        const auto unit = attribute(model, "unit");
        double scale = 1.0;
        if (unit == "micron") { probe.unit_detected = "um"; scale = 0.001; }
        else if (unit == "centimeter") { probe.unit_detected = "cm"; scale = 10.0; }
        else if (unit == "meter") { probe.unit_detected = "m"; scale = 1000.0; }
        else if (unit == "inch") { probe.unit_detected = "in"; scale = 25.4; }
        else if (unit == "foot") { probe.unit_detected = "ft"; scale = 304.8; }
        else require_3mf(unit.empty() || unit == "millimeter", "unknown 3MF model unit");
        std::unordered_map<uint32_t, const XmlNode*> objects;
        for (const auto& [name, object] : required_child(model, "resources")) {
            if (xml_local_name(name) != "object") continue;
            require_3mf(objects.emplace(number_attribute<uint32_t>(object, "id"), &object).second,
                        "duplicate 3MF object identifier");
        }
        for (const auto& [name, item] : required_child(model, "build")) {
            if (xml_local_name(name) != "item") continue;
            if (mesh) append_3mf_object(item, objects, {}, scale, 0, *mesh);
            else require_3mf(objects.contains(number_attribute<uint32_t>(item, "objectid")),
                             "3MF build item references an unknown object");
            ++probe.estimated_instances;
        }
        require_3mf(probe.estimated_instances != 0, "3MF model has no build items");
        if (mesh) {
            mesh->face_count = mesh->triangle_count();
            fill_mesh_normals(*mesh);
            probe.facet_count = mesh->triangle_count();
        }
        return Status::Ok();
    } catch (const std::runtime_error& error) {
        return Status::Error(ErrorCode::UnsupportedFormat, error.what());
    }
}
#endif

std::string_view normalize_unit(std::string_view name) {
    const auto unit = to_lower_ascii(name);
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

struct StepToken {
    std::string value;
    bool quoted = false;
};

bool read_step_statement(std::istream& file, std::vector<StepToken>& statement) {
    statement.clear();
    for (int c = file.get(); c != std::char_traits<char>::eof(); c = file.get()) {
        if (std::isspace(static_cast<unsigned char>(c))) continue;
        if (c == '/' && file.peek() == '*') {
            file.get();
            while ((c = file.get()) != std::char_traits<char>::eof()) {
                if (c == '*' && file.peek() == '/') { file.get(); break; }
            }
            continue;
        }
        if (c == ';') return true;
        StepToken token;
        if (c == '\'' || c == '"') {
            token.quoted = true;
            const auto quote = c;
            while ((c = file.get()) != std::char_traits<char>::eof()) {
                if (c == quote) {
                    if (file.peek() != quote) break;
                    file.get();
                }
                if (token.value.size() < 4096) token.value.push_back(static_cast<char>(c));
            }
        } else {
            const auto word = [](int value) {
                return value != std::char_traits<char>::eof() &&
                       (std::isalnum(static_cast<unsigned char>(value)) || value == '_' || value == '-' || value == '.');
            };
            token.value.push_back(static_cast<char>(c));
            if (word(c) || c == '#') {
                while (word(file.peek())) {
                    const auto next = file.get();
                    if (token.value.size() < 4096) token.value.push_back(static_cast<char>(next));
                }
            }
        }
        if (statement.size() < 128) statement.push_back(std::move(token));
    }
    return false;
}

std::size_t step_keyword(const std::vector<StepToken>& statement, std::string_view name) {
    for (std::size_t i = 0; i < statement.size(); ++i) {
        if (!statement[i].quoted && statement[i].value == name) return i;
    }
    return statement.size();
}

std::string_view step_length_unit(const std::vector<StepToken>& record) {
    const auto conversion = step_keyword(record, "CONVERSION_BASED_UNIT");
    if (conversion + 2 < record.size() && record[conversion + 2].quoted &&
        step_keyword(record, "LENGTH_UNIT") != record.size()) {
        return normalize_unit(record[conversion + 2].value);
    }
    const auto si = step_keyword(record, "SI_UNIT");
    if (si + 4 >= record.size() || record[si + 4].value != ".METRE.") return {};
    const auto& prefix = record[si + 2].value;
    if (prefix == "$") return "m";
    if (prefix == ".KILO.") return "km";
    if (prefix == ".CENTI.") return "cm";
    if (prefix == ".MILLI.") return "mm";
    if (prefix == ".MICRO.") return "um";
    if (prefix == ".NANO.") return "nm";
    return "unknown";
}

Status probe_step_text(std::ifstream& file, FormatProbeResult& probe) {
    if (file.peek() == 0xef) file.seekg(3);
    std::vector<StepToken> record;
    if (!read_step_statement(file, record) || record.empty() || record.front().value != "ISO-10303-21") {
        return invalid_format("STEP");
    }
    std::unordered_map<std::string, std::string_view> units;
    std::vector<std::string> context_units;
    uint64_t occurrences = 0;
    uint64_t products = 0;
    bool data = false;
    bool has_data = false;
    bool ended = false;
    while (read_step_statement(file, record)) {
        if (record.empty()) continue;
        const auto& first = record.front().value;
        if (first == "FILE_SCHEMA" && !data) {
            for (const auto& token : record) {
                if (token.quoted) {
                    if (!probe.schema.empty()) probe.schema += ", ";
                    probe.schema += token.value;
                }
            }
        } else if (first == "DATA") {
            data = has_data = true;
        } else if (first == "ENDSEC") {
            data = false;
        } else if (first == "END-ISO-10303-21") {
            ended = true;
            break;
        } else if (data && first.starts_with('#') && record.size() >= 3 && record[1].value == "=") {
            ++probe.entity_count;
            if (step_keyword(record, "PRODUCT") != record.size()) ++products;
            if (step_keyword(record, "NEXT_ASSEMBLY_USAGE_OCCURRENCE") != record.size()) ++occurrences;
            const auto unit = step_length_unit(record);
            if (!unit.empty()) units.emplace(first, unit);
            const auto context = step_keyword(record, "GLOBAL_UNIT_ASSIGNED_CONTEXT");
            if (context != record.size()) {
                for (std::size_t i = context + 3; i < record.size() && record[i].value.starts_with('#'); i += 2) {
                    context_units.push_back(record[i].value);
                }
            }
        }
    }
    if (probe.schema.empty() || !has_data || !ended || data) return invalid_format("STEP");
    std::string_view detected;
    const auto merge_unit = [&detected](std::string_view unit) {
        if (detected.empty()) detected = unit;
        else if (detected != unit) detected = "unknown";
    };
    for (const auto& key : context_units) {
        const auto unit = units.find(key);
        if (unit != units.end()) merge_unit(unit->second);
    }
    if (detected.empty()) {
        for (const auto& [key, unit] : units) { (void)key; merge_unit(unit); }
    }
    probe.unit_detected = detected.empty() ? "unknown" : detected;
    probe.estimated_instances = occurrences == 0 ? products : occurrences + 1;
    return Status::Ok();
}

std::string_view trim_iges(std::string_view text) {
    const auto start = text.find_first_not_of(' ');
    if (start == text.npos) return {};
    return text.substr(start, text.find_last_not_of(' ') - start + 1);
}

uint32_t iges_integer(std::string_view text) {
    text = trim_iges(text);
    if (text.empty()) return 0;
    uint32_t result = 0;
    const auto parsed = std::from_chars(text.data(), text.data() + text.size(), result);
    return parsed.ec == std::errc{} && parsed.ptr == text.data() + text.size() ? result : 0;
}

std::string_view iges_unit_name(uint32_t flag, std::string_view name) {
    constexpr std::array<std::string_view, 12> units{
        "unknown", "in", "mm", "unknown", "ft", "mi", "m", "km", "mil", "um", "cm", "uin"};
    if (flag == 3) return normalize_unit(name);
    return flag < units.size() ? units[flag] : "unknown";
}

std::string_view iges_parameter(std::string_view& global, char delimiter, char end) {
    while (!global.empty() && global.front() == ' ') global.remove_prefix(1);
    const std::array separators{delimiter, end};
    const std::string_view terminators(separators.data(), separators.size());
    const auto marker = global.find_first_not_of("0123456789");
    if (marker != global.npos && marker != 0 && (global[marker] == 'H' || global[marker] == 'h')) {
        const auto length = iges_integer(global.substr(0, marker));
        if (length > 0 && length < global.size() - marker) {
            const auto result = global.substr(marker + 1, length);
            const auto separator = global.find_first_of(terminators, marker + 1 + length);
            global = separator == global.npos ? std::string_view{} : global.substr(separator + 1);
            return result;
        }
    }
    const auto separator = global.find_first_of(terminators);
    const auto result = trim_iges(global.substr(0, separator));
    global = separator == global.npos ? std::string_view{} : global.substr(separator + 1);
    return result;
}

Status probe_iges_text(std::ifstream& file, FormatProbeResult& probe) {
    std::array<char, 80> record{};
    std::string global;
    bool first_directory_line = true;
    bool terminated = false;
    while (file.read(record.data(), static_cast<std::streamsize>(record.size()))) {
        const std::string_view line(record.data(), record.size());
        if (line.find_first_of("\r\n") != line.npos) return invalid_format("IGES");
        if (file.peek() == '\r') file.get();
        if (file.peek() == '\n') file.get();
        const char section = line[72];
        if (section == 'G') {
            if (global.size() >= 1024u * 1024u) return invalid_format("IGES");
            global.append(line.substr(0, 72));
        } else if (section == 'D') {
            if (first_directory_line) {
                const auto entity_type = iges_integer(std::string_view(line).substr(0, 8));
                if (entity_type == 0) return invalid_format("IGES");
                probe.iges_entity_types.push_back(entity_type);
                ++probe.entity_count;
            }
            first_directory_line = !first_directory_line;
        } else if (section == 'T') {
            terminated = true;
            break;
        } else if (section != 'S' && section != 'P') {
            return invalid_format("IGES");
        }
    }
    if (global.empty() || !terminated || !first_directory_line) return invalid_format("IGES");
    auto fields = trim_iges(global);
    char delimiter = ',';
    if (fields.starts_with("1H") || fields.starts_with("1h")) {
        if (fields.size() < 3) return invalid_format("IGES");
        delimiter = fields[2];
    }
    (void)iges_parameter(fields, delimiter, ';');
    char end = ';';
    if ((fields.starts_with("1H") || fields.starts_with("1h")) && fields.size() >= 3) end = fields[2];
    for (int i = 2; i <= 13; ++i) (void)iges_parameter(fields, delimiter, end);
    probe.iges_unit_flag = iges_integer(iges_parameter(fields, delimiter, end));
    probe.unit_detected = iges_unit_name(probe.iges_unit_flag, iges_parameter(fields, delimiter, end));
    probe.estimated_instances = probe.entity_count > 0 ? 1 : 0;
    auto& types = probe.iges_entity_types;
    std::sort(types.begin(), types.end());
    types.erase(std::unique(types.begin(), types.end()), types.end());
    return Status::Ok();
}

#if CAD_GEOMD_HAS_OCCT
std::mutex exchange_mutex;

std::string_view step_unit(STEPControl_Reader& reader) {
    NCollection_Sequence<TCollection_AsciiString> length, angle, solid_angle;
    reader.FileUnits(length, angle, solid_angle);
    if (length.IsEmpty()) return "unknown";
    const auto unit = normalize_unit(length.First().ToCString());
    for (int i = 2; i <= length.Length(); ++i) {
        if (normalize_unit(length.Value(i).ToCString()) != unit) return "unknown";
    }
    return unit;
}

std::string_view iges_unit(IGESControl_Reader& reader) {
    const auto model = reader.IGESModel();
    if (model.IsNull()) return "unknown";
    const auto& global = model->GlobalSection();
    const auto name = global.UnitName();
    return iges_unit_name(static_cast<uint32_t>(global.UnitFlag()), name.IsNull() ? "" : name->ToCString());
}

Handle(TDocStd_Document) new_xcaf_document() {
    Handle(TDocStd_Document) doc = new TDocStd_Document("MDTV-XCAF");
    XCAFApp_Application::GetApplication()->InitDocument(doc);
    XCAFDoc_DocumentTool::SetLengthUnit(doc, 0.001);
    return doc;
}

Status read_step(STEPCAFControl_Reader& reader, std::ifstream& file) {
    // Use a logical stream name. External file references are rejected before Transfer.
    if (reader.ReadStream("input.step", file) != IFSelect_RetDone) return invalid_format("STEP");
    STEPConstruct_ExternRefs external(reader.ChangeReader().WS());
    external.LoadExternRefs();
    if (external.NbExternRefs() != 0) {
        return Status::Error(ErrorCode::UnsupportedFormat, "external STEP references are unsupported");
    }
    return Status::Ok();
}

bool shape_bounds(const TopoDS_Shape& shape, BoundingBox3d& box) {
    if (shape.IsNull()) return false;
    Bnd_Box bounds;
    BRepBndLib::AddOptimal(shape, bounds, false, false);
    if (bounds.IsVoid() || bounds.IsOpen()) return false;
    bounds.Get(box.min_mm.x, box.min_mm.y, box.min_mm.z, box.max_mm.x, box.max_mm.y, box.max_mm.z);
    return finite_point(box.min_mm) && finite_point(box.max_mm);
}

Status capture_brep(const TopoDS_Shape& shape, Stage1PrototypeEntry& entry) {
    if (!shape_bounds(shape, entry.local_aabb)) {
        return Status::Error(ErrorCode::GeometryFailure, "B-Rep shape has no finite geometry bounds");
    }
    std::ostringstream output(std::ios::binary);
    BRepTools::Write(shape, output);
    auto data = std::move(output).str();
    if (!output || data.empty()) return Status::Error(ErrorCode::GeometryFailure, "could not serialize B-Rep shape");
    entry.native_brep.assign(data.begin(), data.end());
    return Status::Ok();
}

std::string label_name(const TDF_Label& label) {
    Handle(TDataStd_Name) name;
    if (!label.FindAttribute(TDataStd_Name::GetID(), name)) return {};
    const auto& text = name->Get();
    std::string result(static_cast<std::size_t>(text.LengthOfCString()) + 1, '\0');
    auto* data = result.data();
    result.resize(static_cast<std::size_t>(text.ToUTF8CString(data)));
    return result;
}

Status append_step_instance(const TDF_Label& occurrence, uint32_t parent, const TopLoc_Location& parent_location,
                            unsigned depth, std::unordered_map<std::string, uint32_t>& prototypes,
                            Stage1AssemblyGraph& graph) {
    if (depth >= 256 || graph.instances.size() >= kNoIndex) {
        return Status::Error(ErrorCode::GeometryFailure, "STEP assembly exceeds the supported depth or instance count");
    }
    TDF_Label definition;
    const bool reference = XCAFDoc_ShapeTool::GetReferredShape(occurrence, definition);
    if (!reference) definition = occurrence;
    TopoDS_Shape shape = XCAFDoc_ShapeTool::GetShape(definition);
    if (shape.IsNull()) return Status::Error(ErrorCode::GeometryFailure, "STEP assembly contains a null shape");
    const TopLoc_Location local = reference ? XCAFDoc_ShapeTool::GetLocation(occurrence) * shape.Location()
                                            : shape.Location();
    const auto world = parent_location * local;
    const auto trsf = local.Transformation();
    if (std::abs(trsf.ScaleFactor() - 1.0) > 1e-12) {
        return Status::Error(ErrorCode::UnsupportedFormat, "STEP assembly placement must be rigid");
    }
    shape.Location(TopLoc_Location());
    Stage1InstanceNode node;
    node.instance_id = static_cast<uint32_t>(graph.instances.size());
    node.parent_index = parent;
    node.name = label_name(occurrence);
    if (node.name.empty()) node.name = label_name(definition);
    const auto& position = trsf.TranslationPart();
    const auto rotation = trsf.GetRotation();
    node.transform = {{position.X(), position.Y(), position.Z()},
                      {rotation.X(), rotation.Y(), rotation.Z(), rotation.W()}};
    if (!XCAFDoc_ShapeTool::IsAssembly(definition)) {
        TCollection_AsciiString entry_key;
        TDF_Tool::Entry(definition, entry_key);
        const auto [it, inserted] = prototypes.try_emplace(entry_key.ToCString(),
            static_cast<uint32_t>(graph.prototypes.size()));
        if (inserted) {
            Stage1PrototypeEntry entry;
            entry.prototype_index = it->second;
            entry.prototype_name = label_name(definition);
            const auto status = capture_brep(shape, entry);
            if (!status) return status;
            graph.prototypes.push_back(std::move(entry));
        }
        node.prototype_index = it->second;
        if (!shape_bounds(shape.Located(world), node.world_aabb)) {
            return Status::Error(ErrorCode::GeometryFailure, "STEP instance has no finite world bounds");
        }
        graph.instances.push_back(std::move(node));
        return Status::Ok();
    }
    const auto index = node.instance_id;
    graph.instances.push_back(std::move(node));
    NCollection_Sequence<TDF_Label> components;
    XCAFDoc_ShapeTool::GetComponents(definition, components);
    if (components.IsEmpty()) return Status::Error(ErrorCode::GeometryFailure, "empty STEP assembly");
    for (int i = 1; i <= components.Length(); ++i) {
        const auto child = graph.instances.size();
        const auto status = append_step_instance(components.Value(i), index, world, depth + 1, prototypes, graph);
        if (!status) return status;
        const auto& bounds = graph.instances[child].world_aabb;
        if (i == 1) graph.instances[index].world_aabb = bounds;
        else include_box(graph.instances[index].world_aabb, bounds);
    }
    return Status::Ok();
}

Status step_graph(std::ifstream& file, Stage1AssemblyGraph& graph) {
    std::lock_guard lock(exchange_mutex);
    STEPCAFControl_Reader reader;
    reader.SetNameMode(true);
    const auto status = read_step(reader, file);
    if (!status) return status;
    auto& step = reader.ChangeReader();
    graph.unit_detected = step_unit(step);
    step.SetSystemLengthUnit(1.0);
    auto doc = new_xcaf_document();
    if (!reader.Transfer(doc)) return Status::Error(ErrorCode::GeometryFailure, "STEP transfer failed");
    NCollection_Sequence<TDF_Label> roots;
    XCAFDoc_DocumentTool::ShapeTool(doc->Main())->GetFreeShapes(roots);
    if (roots.IsEmpty()) return Status::Error(ErrorCode::GeometryFailure, "STEP file contains no free shapes");
    std::unordered_map<std::string, uint32_t> prototypes;
    for (int i = 1; i <= roots.Length(); ++i) {
        const auto root = graph.instances.size();
        const auto result = append_step_instance(roots.Value(i), kNoIndex, {}, 0, prototypes, graph);
        if (!result) return result;
        const auto& bounds = graph.instances[root].world_aabb;
        if (i == 1) graph.global_aabb = bounds;
        else include_box(graph.global_aabb, bounds);
    }
    return Status::Ok();
}

Status export_occt_step(ShapeHandle handle, const IBRepKernel& kernel, std::string_view path,
                        const std::string& product_name) {
    std::vector<uint8_t> bytes;
    if (!kernel.serialize_native_brep(handle, bytes) || bytes.empty()) {
        return Status::Error(ErrorCode::InvalidHandle, "could not serialize shape for STEP export");
    }
    if (product_name.find('\0') != product_name.npos) {
        return Status::Error(ErrorCode::InvalidArgument, "STEP product name contains a null byte");
    }
    const std::string data(bytes.begin(), bytes.end());
    std::istringstream input(data, std::ios::binary);
    TopoDS_Shape shape;
    BRep_Builder builder;
    BRepTools::Read(shape, input, builder);
    if (shape.IsNull()) return Status::Error(ErrorCode::GeometryFailure, "could not read native B-Rep for STEP export");

    std::lock_guard lock(exchange_mutex);
    auto doc = new_xcaf_document();
    auto label = XCAFDoc_DocumentTool::ShapeTool(doc->Main())->AddShape(shape, false);
    TDataStd_Name::Set(label, TCollection_ExtendedString(product_name.empty() ? "part" : product_name.c_str(), true));
    STEPCAFControl_Writer writer;
    writer.SetNameMode(true);
    DESTEP_Parameters parameters;
    parameters.WriteSchema = DESTEP_Parameters::WriteMode_StepSchema_AP242DIS;
    if (!writer.Transfer(doc, parameters)) return Status::Error(ErrorCode::GeometryFailure, "STEP transfer failed");
    std::ofstream file(utf8_path(path), std::ios::binary | std::ios::trunc);
    if (!file) return Status::Error(ErrorCode::IoError, "could not open STEP output file");
    const auto status = writer.WriteStream(file);
    file.close();
    return status == IFSelect_RetDone && file ? Status::Ok()
        : Status::Error(ErrorCode::IoError, "could not write STEP output file");
}
#endif

class BuiltinFormatAdapter final : public IFormatAdapter {
public:
    explicit BuiltinFormatAdapter(FormatAdapterDescriptor desc) : desc_(std::move(desc)) {}

    FormatAdapterDescriptor descriptor() const override { return desc_; }

    bool can_handle(std::string_view ext, std::span<const uint8_t> header) const override {
        const auto norm = PluginRegistry::normalize_extension(ext);
        const bool known_extension = std::find(desc_.extensions.begin(), desc_.extensions.end(), norm) !=
                                     desc_.extensions.end();
        if (header.empty() || desc_.tier == AdapterTier::Tier2CommercialPlugin) return known_extension;
        // A binary STL header can contain arbitrary bytes. Its record count requires the full file size.
        if (desc_.adapter_id == "t0-stl" && known_extension && header.size() >= 84) return true;
        return matches_file(norm, header, header.size());
    }

    bool matches_file(std::string_view ext, std::span<const uint8_t> header, uint64_t size) const {
        if (desc_.tier == AdapterTier::Tier2CommercialPlugin) {
            return std::find(desc_.extensions.begin(), desc_.extensions.end(), ext) != desc_.extensions.end();
        }
        // ZIP signatures are shared with unrelated formats. Unknown extensions must pass the OPC probe.
        if (desc_.adapter_id == "t0-3mf" && (ext != "3mf" || usdz_header(header))) return false;
        return has_signature(desc_.adapter_id, header, size);
    }

    Status probe_stream(std::string_view path, FormatProbeResult& out) const override {
        out = {};
        return read_file(path, out, nullptr);
    }

    Status import_stage1_bom(std::string_view path, IBRepKernel& kernel, Stage1AssemblyGraph& out) const override {
        out = {};
        if (!valid_path(path)) return Status::Error(ErrorCode::InvalidArgument, "invalid input path");
        if (desc_.is_exact_brep && desc_.available && !kernel.capabilities().authoritative_brep) {
            return Status::Error(ErrorCode::KernelUnavailable, "exact Stage 1 import requires an authoritative B-Rep kernel");
        }
        const auto start = std::chrono::steady_clock::now();
        Stage1AssemblyGraph graph;
        graph.source_path = std::string(path);
        graph.format_id = desc_.adapter_id;
        FormatProbeResult probe;
        const auto status = read_file(path, probe, &graph);
        if (!status) return status;
        graph.unit_detected = std::move(probe.unit_detected);
        graph.elapsed_ms = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - start).count();
        out = std::move(graph);
        return Status::Ok();
    }

    Status export_shape(ShapeHandle handle, const IBRepKernel& kernel, std::string_view path) const override {
        return export_shape(handle, kernel, path, {});
    }

    Status export_shape(ShapeHandle handle, const IBRepKernel& kernel, std::string_view path,
                        const FormatExportOptions& options) const override {
        if (!valid_path(path)) return Status::Error(ErrorCode::InvalidArgument, "invalid output path");
        try {
            if (desc_.adapter_id == "t0-step") {
#if CAD_GEOMD_HAS_OCCT
                if (kernel.capabilities().kernel_name == "occt") {
                    return export_occt_step(handle, kernel, path, options.product_name);
                }
#endif
                return kernel.export_step_ap242(handle, path, options.product_name);
            }
            if (desc_.adapter_id == "t0-stl") {
                TriangleMesh mesh;
                const auto status = kernel.tessellate(handle, options.tessellation, mesh);
                return status ? write_stl(path, mesh, options.stl_binary) : status;
            }
            if (desc_.adapter_id == "t0-brep") {
                if (!kernel.capabilities().authoritative_brep) {
                    return Status::Error(ErrorCode::KernelUnavailable, "native B-Rep export requires an authoritative kernel");
                }
                std::vector<uint8_t> bytes;
                if (!kernel.serialize_native_brep(handle, bytes) || bytes.empty()) {
                    return Status::Error(ErrorCode::InvalidHandle, "could not serialize native B-Rep shape");
                }
                std::ofstream output(utf8_path(path), std::ios::binary | std::ios::trunc);
                if (!output) return Status::Error(ErrorCode::IoError, "could not open B-Rep output file");
                output.write(reinterpret_cast<const char*>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
                output.close();
                return output ? Status::Ok() : Status::Error(ErrorCode::IoError, "could not write B-Rep output file");
            }
            return Status::Error(ErrorCode::UnsupportedOperation, "format adapter does not support export");
#if CAD_GEOMD_HAS_OCCT
        } catch (const Standard_Failure&) {
            return Status::Error(ErrorCode::GeometryFailure, "OCCT export failed");
#endif
        } catch (const std::filesystem::filesystem_error&) {
            return Status::Error(ErrorCode::IoError, "invalid or inaccessible output path");
        }
    }

private:
    Status read_file(std::string_view path, FormatProbeResult& out, Stage1AssemblyGraph* graph) const {
        if (!valid_path(path)) return Status::Error(ErrorCode::InvalidArgument, "invalid input path");
        try {
            std::ifstream file(utf8_path(path), std::ios::binary);
            std::array<uint8_t, kProbeBytes> bytes{};
            std::span<const uint8_t> header;
            uint64_t size = 0;
            const auto status = read_prefix(file, bytes, header, size);
            if (!status) return status;
            const auto& id = desc_.adapter_id;
            if (!has_signature(id, header, size)) return invalid_format(id);
            if (!desc_.available && desc_.tier == AdapterTier::Tier2CommercialPlugin) {
                return Status::Error(ErrorCode::KernelUnavailable, "commercial CAD plugin is not loaded");
            }
            FormatProbeResult probe;
            probe.format_id = id;
            probe.supports_stage1_bom_stream = desc_.supports_stage1_bom;
            probe.is_exact_brep = desc_.is_exact_brep;
            const auto decoded = read_content(file, header, size, path, probe, graph);
            if (!decoded) return decoded;
            out = std::move(probe);
            return Status::Ok();
#if CAD_GEOMD_HAS_OCCT
        } catch (const Standard_Failure&) {
            return Status::Error(ErrorCode::GeometryFailure, "OCCT could not read input geometry");
#endif
        } catch (const std::filesystem::filesystem_error&) {
            return Status::Error(ErrorCode::IoError, "invalid or inaccessible input path");
        }
    }

    Status read_content(std::ifstream& file, std::span<const uint8_t> header, uint64_t size,
                        std::string_view path, FormatProbeResult& probe, Stage1AssemblyGraph* graph) const {
        const auto& id = desc_.adapter_id;
        Stage1PrototypeEntry entry;
        if (graph) {
            const auto name = utf8_path(path).stem().u8string();
            entry.prototype_name.assign(reinterpret_cast<const char*>(name.data()), name.size());
        }
        if (id == "t0-stl") {
            probe.estimated_instances = 1;
            const auto status = read_stl(file, header, size, probe.facet_count, graph ? &entry.mesh : nullptr);
            if (!status || !graph) return status;
        } else if (id == "t0-3mf") {
#if defined(CAD_GEOMD_HAS_3MF) && CAD_GEOMD_HAS_3MF
            const auto status = read_3mf(file, size, probe, graph ? &entry.mesh : nullptr);
            if (!status || !graph) return status;
#else
            return Status::Error(ErrorCode::KernelUnavailable, "3MF requires zlib and Boost XML support");
#endif
        } else if (id == "t0-step" || id == "t0-iges" || id == "t0-brep") {
            return read_exact(file, path, probe, graph, std::move(entry));
        } else {
            probe.unit_detected = "unknown";
            return graph ? Status::Error(ErrorCode::UnsupportedOperation, "geometry import is unsupported for " + id)
                         : Status::Ok();
        }
        entry.local_aabb = mesh_bounds(entry.mesh);
        add_single_prototype(*graph, std::move(entry));
        return Status::Ok();
    }

    Status read_exact(std::ifstream& file, std::string_view path, FormatProbeResult& probe,
                      Stage1AssemblyGraph* graph, Stage1PrototypeEntry entry) const {
        const auto& id = desc_.adapter_id;
        if (!graph && id == "t0-step") return probe_step_text(file, probe);
        if (!graph && id == "t0-iges") return probe_iges_text(file, probe);
#if CAD_GEOMD_HAS_OCCT
        if (id == "t0-step") {
            const auto status = step_graph(file, *graph);
            if (status) probe.unit_detected = graph->unit_detected;
            return status;
        }
        std::lock_guard lock(exchange_mutex);
        TopoDS_Shape shape;
        if (id == "t0-iges") {
            IGESControl_Reader reader;
            const std::string file_name(path);
            if (reader.ReadFile(file_name.c_str()) != IFSelect_RetDone) return invalid_format("IGES");
            probe.unit_detected = iges_unit(reader);
            probe.estimated_instances = 1;
            if (!graph) return Status::Ok();
            reader.TransferRoots();
            shape = reader.OneShape();
        } else {
            BRep_Builder builder;
            BRepTools::Read(shape, file, builder);
            if (shape.IsNull()) return invalid_format("B-Rep");
            probe.estimated_instances = 1;
            if (!graph) return Status::Ok();
        }
        const auto status = capture_brep(shape, entry);
        if (!status) return status;
        add_single_prototype(*graph, std::move(entry));
        return Status::Ok();
#else
        (void)file;
        (void)path;
        (void)entry;
        if (id == "t0-brep") probe.estimated_instances = 1;
        else probe.unit_detected = "unknown";
        return graph ? Status::Error(ErrorCode::KernelUnavailable, "exact geometry import requires OCCT")
                     : Status::Ok();
#endif
    }

    FormatAdapterDescriptor desc_;
};

class CommercialPluginAdapter final : public IFormatAdapter {
public:
    explicit CommercialPluginAdapter(const CadFormatPluginAbiV1& plugin)
        : probe_fn_(plugin.probe_fn) {
        desc_.adapter_id = plugin.adapter_id ? plugin.adapter_id : "";
        desc_.display_name = plugin.display_name ? plugin.display_name : desc_.adapter_id;
        desc_.tier = AdapterTier::Tier2CommercialPlugin;
        desc_.extensions = split_csv_extensions(plugin.extensions_csv ? plugin.extensions_csv : "");
        desc_.supports_import = true;
        desc_.supports_export = false;
        desc_.supports_stage1_bom = true;
        desc_.is_exact_brep = true;
        desc_.available = (probe_fn_ != nullptr);
    }

    FormatAdapterDescriptor descriptor() const override { return desc_; }

    bool can_handle(
        std::string_view ext_lower,
        std::span<const uint8_t> header_magic) const override {
        (void)header_magic;
        const std::string norm = PluginRegistry::normalize_extension(ext_lower);
        return std::find(desc_.extensions.begin(), desc_.extensions.end(), norm) !=
               desc_.extensions.end();
    }

    Status probe_stream(
        std::string_view file_path_utf8,
        FormatProbeResult& out) const override {
        if (!probe_fn_) {
            return Status::Error(ErrorCode::KernelUnavailable, "commercial plugin probe_fn is null");
        }
        const std::string path(file_path_utf8);
        const int32_t rc = probe_fn_(path.c_str());
        if (rc != 0) {
            return Status::Error(ErrorCode::UnsupportedFormat, "commercial plugin rejected file");
        }
        out = FormatProbeResult{};
        out.format_id = desc_.adapter_id;
        out.unit_detected = "mm";
        out.supports_stage1_bom_stream = true;
        out.is_exact_brep = true;
        return Status::Ok();
    }

    Status import_stage1_bom(
        std::string_view file_path_utf8,
        IBRepKernel& kernel,
        Stage1AssemblyGraph& out_graph) const override {
        (void)file_path_utf8;
        (void)kernel;
        (void)out_graph;
        return Status::Error(
            ErrorCode::UnsupportedOperation,
            "commercial plugin Stage 1 BOM import requires licensed native middleware implementation");
    }

    Status export_shape(
        ShapeHandle handle,
        const IBRepKernel& kernel,
        std::string_view out_path_utf8) const override {
        (void)handle;
        (void)kernel;
        (void)out_path_utf8;
        return Status::Error(
            ErrorCode::UnsupportedOperation,
            "commercial plugin export is not supported");
    }

private:
    FormatAdapterDescriptor desc_;
    int32_t (*probe_fn_)(const char*) = nullptr;
};

} // namespace

Status import_step_shape(std::string_view path, IBRepKernel& kernel, ShapeHandle& out_handle) {
    out_handle = kInvalidShapeHandle;
    if (!valid_path(path)) return Status::Error(ErrorCode::InvalidArgument, "invalid input path");
    if (!kernel.capabilities().authoritative_brep) {
        return Status::Error(ErrorCode::KernelUnavailable, "STEP import requires an authoritative B-Rep kernel");
    }
#if CAD_GEOMD_HAS_OCCT
    if (kernel.capabilities().kernel_name == "occt") {
        try {
            std::ifstream file(utf8_path(path), std::ios::binary);
            if (!file) return Status::Error(ErrorCode::IoError, "could not open STEP input file");
            Stage1PrototypeEntry entry;
            {
                std::lock_guard lock(exchange_mutex);
                STEPCAFControl_Reader reader;
                const auto status = read_step(reader, file);
                if (!status) return status;
                auto& step = reader.ChangeReader();
                step.SetSystemLengthUnit(1.0);
                step.TransferRoots();
                const auto captured = capture_brep(step.OneShape(), entry);
                if (!captured) return captured;
            }
            return kernel.deserialize_native_brep(entry.native_brep, out_handle);
        } catch (const Standard_Failure&) {
            return Status::Error(ErrorCode::GeometryFailure, "OCCT STEP import failed");
        } catch (const std::filesystem::filesystem_error&) {
            return Status::Error(ErrorCode::IoError, "invalid or inaccessible STEP input path");
        }
    }
#endif
    return kernel.import_step_ap242(path, out_handle);
}

std::string PluginRegistry::normalize_extension(std::string_view ext) {
    while (!ext.empty() && ext.front() == '.') {
        ext.remove_prefix(1);
    }
    return to_lower_ascii(ext);
}

Status PluginRegistry::register_adapter(std::shared_ptr<IFormatAdapter> adapter) {
    if (!adapter) {
        return Status::Error(ErrorCode::InvalidArgument, "adapter pointer must not be null");
    }
    const FormatAdapterDescriptor desc = adapter->descriptor();
    if (desc.adapter_id.empty()) {
        return Status::Error(ErrorCode::InvalidArgument, "adapter_id must not be empty");
    }

    std::unique_lock<std::shared_mutex> lock(mutex_);
    const auto existing = by_id_.find(desc.adapter_id);
    if (existing != by_id_.end()) {
        std::erase_if(by_ext_, [&existing](const auto& entry) { return entry.second == existing->second; });
    }
    by_id_[desc.adapter_id] = adapter;
    for (const auto& ext : desc.extensions) {
        const std::string norm = normalize_extension(ext);
        if (!norm.empty()) {
            by_ext_[norm] = adapter;
        }
    }
    return Status::Ok();
}

Status PluginRegistry::register_commercial_plugin_v1(const CadFormatPluginAbiV1& plugin) {
    if (plugin.abi_major != CAD_GEOMD_ABI_MAJOR) {
        return Status::Error(
            ErrorCode::InvalidArgument,
            "incompatible commercial plugin ABI major version");
    }
    if (plugin.adapter_id == nullptr || plugin.adapter_id[0] == '\0') {
        return Status::Error(
            ErrorCode::InvalidArgument,
            "commercial plugin adapter_id must not be empty");
    }
    return register_adapter(std::make_shared<CommercialPluginAdapter>(plugin));
}

std::shared_ptr<IFormatAdapter> PluginRegistry::find_by_extension(std::string_view ext) const {
    const std::string norm = normalize_extension(ext);
    if (norm.empty()) {
        return nullptr;
    }
    std::shared_lock<std::shared_mutex> lock(mutex_);
    const auto it = by_ext_.find(norm);
    return it == by_ext_.end() ? nullptr : it->second;
}

Status PluginRegistry::find_for_file(std::string_view path, std::shared_ptr<IFormatAdapter>& out) const {
    out.reset();
    if (!valid_path(path)) return Status::Error(ErrorCode::InvalidArgument, "invalid input path");
    try {
        const auto native_path = utf8_path(path);
        std::ifstream file(native_path, std::ios::binary);
        std::array<uint8_t, kProbeBytes> bytes{};
        std::span<const uint8_t> header;
        uint64_t size = 0;
        const auto status = read_prefix(file, bytes, header, size);
        if (!status) return status;
        if (header.empty()) return Status::Error(ErrorCode::UnsupportedFormat, "input file is empty");
        const auto ext_utf8 = native_path.extension().u8string();
        const auto ext = normalize_extension({reinterpret_cast<const char*>(ext_utf8.data()), ext_utf8.size()});
        std::shared_ptr<IFormatAdapter> preferred;
        std::vector<std::pair<std::string, std::shared_ptr<IFormatAdapter>>> candidates;
        {
            std::shared_lock lock(mutex_);
            const auto it = by_ext_.find(ext);
            if (it != by_ext_.end()) preferred = it->second;
            candidates.assign(by_id_.begin(), by_id_.end());
        }
        const auto matches = [&](const auto& adapter, std::string_view extension) {
            if (const auto* builtin = dynamic_cast<const BuiltinFormatAdapter*>(adapter.get())) {
                return builtin->matches_file(extension, header, size);
            }
            return adapter->can_handle(extension, header);
        };
        if (preferred && matches(preferred, ext)) {
            out = std::move(preferred);
            return Status::Ok();
        }
        std::sort(candidates.begin(), candidates.end(), [](const auto& a, const auto& b) { return a.first < b.first; });
        for (const auto& [id, adapter] : candidates) {
            (void)id;
            if (adapter != preferred && matches(adapter, {})) {
                out = adapter;
                return Status::Ok();
            }
        }
#if defined(CAD_GEOMD_HAS_3MF) && CAD_GEOMD_HAS_3MF
        if (has_signature("t0-3mf", header, size)) {
            const auto adapter = std::find_if(candidates.begin(), candidates.end(),
                [](const auto& candidate) { return candidate.first == "t0-3mf"; });
            FormatProbeResult probe;
            if (adapter != candidates.end() && adapter->second->probe_stream(path, probe)) {
                out = adapter->second;
                return Status::Ok();
            }
        }
#endif
        return Status::Error(ErrorCode::UnsupportedFormat, "no adapter recognized the input file");
    } catch (const std::filesystem::filesystem_error&) {
        return Status::Error(ErrorCode::IoError, "invalid or inaccessible input path");
    }
}

std::shared_ptr<IFormatAdapter> PluginRegistry::find_by_id(std::string_view adapter_id) const {
    std::shared_lock<std::shared_mutex> lock(mutex_);
    const auto it = by_id_.find(std::string(adapter_id));
    return it == by_id_.end() ? nullptr : it->second;
}

std::vector<FormatAdapterDescriptor> PluginRegistry::list_by_tier(AdapterTier tier) const {
    std::vector<FormatAdapterDescriptor> out;
    {
        std::shared_lock<std::shared_mutex> lock(mutex_);
        for (const auto& kv : by_id_) {
            FormatAdapterDescriptor desc = kv.second->descriptor();
            if (desc.tier == tier) {
                out.push_back(std::move(desc));
            }
        }
    }
    std::sort(out.begin(), out.end(), [](const auto& a, const auto& b) {
        return a.adapter_id < b.adapter_id;
    });
    return out;
}

std::vector<FormatAdapterDescriptor> PluginRegistry::list_all() const {
    std::vector<FormatAdapterDescriptor> out;
    {
        std::shared_lock<std::shared_mutex> lock(mutex_);
        out.reserve(by_id_.size());
        for (const auto& kv : by_id_) {
            out.push_back(kv.second->descriptor());
        }
    }
    std::sort(out.begin(), out.end(), [](const auto& a, const auto& b) {
        if (a.tier != b.tier) {
            return static_cast<uint32_t>(a.tier) < static_cast<uint32_t>(b.tier);
        }
        return a.adapter_id < b.adapter_id;
    });
    return out;
}

std::size_t PluginRegistry::adapter_count() const {
    std::shared_lock<std::shared_mutex> lock(mutex_);
    return by_id_.size();
}

void PluginRegistry::register_builtin_defaults() {
    // Tier 0: Built-in open CAD & mesh exchange formats
    (void)register_adapter(std::make_shared<BuiltinFormatAdapter>(FormatAdapterDescriptor{
        "t0-step",
        "STEP AP242 / AP214 / AP203",
        AdapterTier::Tier0BuiltIn,
        {"step", "stp"},
        true,
        true,
        true,
        true,
        true,
    }));
    (void)register_adapter(std::make_shared<BuiltinFormatAdapter>(FormatAdapterDescriptor{
        "t0-iges",
        "IGES 5.3",
        AdapterTier::Tier0BuiltIn,
        {"iges", "igs"},
        true,
        false,
        true,
        true,
        true,
    }));
    (void)register_adapter(std::make_shared<BuiltinFormatAdapter>(FormatAdapterDescriptor{
        "t0-brep",
        "Native B-Rep",
        AdapterTier::Tier0BuiltIn,
        {"brep", "brp"},
        true,
        true,
        true,
        true,
        true,
    }));
    (void)register_adapter(std::make_shared<BuiltinFormatAdapter>(FormatAdapterDescriptor{
        "t0-stl",
        "STL Triangle Mesh",
        AdapterTier::Tier0BuiltIn,
        {"stl"},
        true,
        true,
        true,
        false,
        true,
    }));
#if defined(CAD_GEOMD_HAS_3MF) && CAD_GEOMD_HAS_3MF
    constexpr bool has_3mf = true;
#else
    constexpr bool has_3mf = false;
#endif
    (void)register_adapter(std::make_shared<BuiltinFormatAdapter>(FormatAdapterDescriptor{
        "t0-3mf",
        "3MF Manufacturing Package",
        AdapterTier::Tier0BuiltIn,
        {"3mf"},
        has_3mf,
        false,
        has_3mf,
        false,
        has_3mf,
    }));

    // Tier 1: Embodied simulation & robotics format probes
    (void)register_adapter(std::make_shared<BuiltinFormatAdapter>(FormatAdapterDescriptor{
        "t1-openusd",
        "OpenUSD Scene & Physics",
        AdapterTier::Tier1Simulation,
        {"usd", "usda", "usdc", "usdz"},
        false,
        false,
        false,
        false,
        true,
    }));
    (void)register_adapter(std::make_shared<BuiltinFormatAdapter>(FormatAdapterDescriptor{
        "t1-urdf",
        "URDF / Robotics Kinematics",
        AdapterTier::Tier1Simulation,
        {"urdf"},
        false,
        false,
        false,
        false,
        true,
    }));

    // Tier 2: Commercial CAD middleware dynamic plugin slot (unloaded by default)
    (void)register_adapter(std::make_shared<BuiltinFormatAdapter>(FormatAdapterDescriptor{
        "t2-commercial-slot",
        "Commercial Native CAD Plugin Slot (SolidWorks/CATIA/NX/Creo)",
        AdapterTier::Tier2CommercialPlugin,
        {"sldprt", "sldasm", "catpart", "catproduct"},
        true,
        false,
        true,
        true,
        false,
    }));
}

} // namespace cad_geomd
