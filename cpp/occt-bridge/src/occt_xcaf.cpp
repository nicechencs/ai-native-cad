#include "occt_xcaf.h"

#include <cstdio>

#if defined(AI_NATIVE_CAD_HAS_OCCT)

#include <BRepBuilderAPI_MakeVertex.hxx>
#include <BRepExtrema_DistShapeShape.hxx>
#include <BRepPrimAPI_MakeBox.hxx>
#include <DESTEP_Parameters.hxx>
#include <NCollection_IndexedMap.hxx>
#include <NCollection_Sequence.hxx>
#include <Quantity_ColorRGBA.hxx>
#include <STEPCAFControl_Reader.hxx>
#include <STEPCAFControl_Writer.hxx>
#include <STEPConstruct_ExternRefs.hxx>
#include <Standard_Failure.hxx>
#include <StepBasic_MeasureWithUnit.hxx>
#include <StepBasic_SiUnitAndLengthUnit.hxx>
#include <StepData_StepModel.hxx>
#include <StepDimTol_Datum.hxx>
#include <StepDimTol_GeometricTolerance.hxx>
#include <TCollection_HAsciiString.hxx>
#include <TDF_Label.hxx>
#include <TDataStd_Name.hxx>
#include <TDocStd_Document.hxx>
#include <TopExp.hxx>
#include <TopExp_Explorer.hxx>
#include <TopLoc_Location.hxx>
#include <TopTools_ShapeMapHasher.hxx>
#include <TopoDS_Face.hxx>
#include <XCAFApp_Application.hxx>
#include <XCAFDimTolObjects_DatumObject.hxx>
#include <XCAFDimTolObjects_DimensionObject.hxx>
#include <XCAFDimTolObjects_GeomToleranceObject.hxx>
#include <XCAFDoc_ColorTool.hxx>
#include <XCAFDoc_Datum.hxx>
#include <XCAFDoc_DimTolTool.hxx>
#include <XCAFDoc_Dimension.hxx>
#include <XCAFDoc_DocumentTool.hxx>
#include <XCAFDoc_GeomTolerance.hxx>
#include <XCAFDoc_GraphNode.hxx>
#include <XCAFDoc_ShapeTool.hxx>
#include <gp_Trsf.hxx>

#include <algorithm>
#include <array>
#include <charconv>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iterator>
#include <locale>
#include <memory>
#include <mutex>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>

// This source follows occt_bridge.cpp in the unity group and shares its
// kernel lock, UTF-8 helpers, and exchange messenger guard.
namespace {
namespace occt_xcaf {

size_t utf8_sequence_size(std::string_view text) {
    const auto lead = static_cast<unsigned char>(text.front());
    if (lead < 0xc2 || lead > 0xf4) return 0;
    const size_t size = lead < 0xe0 ? 2 : lead < 0xf0 ? 3 : 4;
    if (text.size() < size) return 0;
    const auto second = static_cast<unsigned char>(text[1]);
    // Exclude overlong encodings, UTF-16 surrogates, and values above U+10FFFF.
    if ((lead == 0xe0 && second < 0xa0) || (lead == 0xed && second > 0x9f) ||
        (lead == 0xf0 && second < 0x90) || (lead == 0xf4 && second > 0x8f)) {
        return 0;
    }
    for (size_t i = 1; i < size; ++i) {
        if ((static_cast<unsigned char>(text[i]) & 0xc0) != 0x80) return 0;
    }
    return size;
}

bool is_valid_utf8(std::string_view text) {
    while (!text.empty()) {
        const size_t count = static_cast<unsigned char>(text.front()) < 0x80 ? 1 : utf8_sequence_size(text);
        if (!count) return false;
        text.remove_prefix(count);
    }
    return true;
}

enum class PmiKind { Dimension, GeometricTolerance, Datum, Roughness, Note };

struct ExportPart {
    std::string name;
    std::optional<uint64_t> shape_handle;
    std::optional<std::array<double, 3>> size;
    gp_Trsf placement;
    std::array<double, 4> color;
};

struct ExportPmi {
    std::string name;
    PmiKind kind = PmiKind::Dimension;
    XCAFDimTolObjects_GeomToleranceType tolerance_type = XCAFDimTolObjects_GeomToleranceType_None;
    std::string value;
    double magnitude = 0;
    size_t part_index = 0;
    std::optional<size_t> face_index;
    std::optional<gp_Pnt> anchor;
    std::optional<std::vector<std::string>> datum_refs;
    std::optional<double> upper_tol;
    std::optional<double> lower_tol;
    std::optional<std::string> display_text;
    bool diameter_zone = false;
};

constexpr std::pair<std::string_view, XCAFDimTolObjects_GeomToleranceType> tolerance_types[] = {
    {"geometric_tolerance", XCAFDimTolObjects_GeomToleranceType_Flatness},
    {"flatness", XCAFDimTolObjects_GeomToleranceType_Flatness},
    {"perpendicularity", XCAFDimTolObjects_GeomToleranceType_Perpendicularity},
    {"parallelism", XCAFDimTolObjects_GeomToleranceType_Parallelism},
    {"cylindricity", XCAFDimTolObjects_GeomToleranceType_Cylindricity},
    {"circularity", XCAFDimTolObjects_GeomToleranceType_CircularityOrRoundness},
    {"straightness", XCAFDimTolObjects_GeomToleranceType_Straightness},
    {"position", XCAFDimTolObjects_GeomToleranceType_Position},
    {"concentricity", XCAFDimTolObjects_GeomToleranceType_Concentricity},
    {"coaxiality", XCAFDimTolObjects_GeomToleranceType_Coaxiality},
    {"angularity", XCAFDimTolObjects_GeomToleranceType_Angularity},
    {"circular_runout", XCAFDimTolObjects_GeomToleranceType_CircularRunout},
    {"total_runout", XCAFDimTolObjects_GeomToleranceType_TotalRunout},
    {"profile_surface", XCAFDimTolObjects_GeomToleranceType_ProfileOfSurface},
    {"profile_line", XCAFDimTolObjects_GeomToleranceType_ProfileOfLine},
    {"symmetry", XCAFDimTolObjects_GeomToleranceType_Symmetry},
};

struct ExportSpec {
    std::string name;
    std::vector<ExportPart> parts;
    std::vector<ExportPmi> pmi;
};

// The export schema is fixed, so parse it directly without a generic JSON tree.
class ExportJson {
public:
    explicit ExportJson(std::string_view input) : rest_(input) {}

    ExportSpec parse() {
        ExportSpec spec;
        object(std::array<std::string_view, 3>{"assembly_name", "parts", "pmi_items"},
               [&](size_t field) {
            switch (field) {
                case 0: spec.name = text(); break;
                case 1: array([&] { spec.parts.push_back(part()); }); break;
                case 2: array([&] { spec.pmi.push_back(pmi()); }); break;
            }
        });
        space();
        if (!rest_.empty()) invalid("Trailing data in STEP export JSON");
        if (spec.parts.empty()) invalid("STEP export requires at least one part");
        for (const auto& item : spec.pmi) {
            if (item.part_index >= spec.parts.size()) invalid("STEP export PMI part_index is out of range");
        }
        return spec;
    }

private:
    std::string_view rest_;

    [[noreturn]] static void invalid(const char* message) { throw std::invalid_argument(message); }

    void space() {
        while (!rest_.empty() && std::string_view(" \t\r\n").find(rest_.front()) != std::string_view::npos) {
            rest_.remove_prefix(1);
        }
    }

    bool take(char token) {
        if (!rest_.starts_with(token)) return false;
        rest_.remove_prefix(1);
        return true;
    }

    void expect(char token) {
        space();
        if (!take(token)) invalid("Unexpected token in STEP export JSON");
    }

    template <typename Read>
    void container(char open, char close, Read read) {
        expect(open);
        space();
        if (take(close)) return;
        do {
            read();
            space();
            if (take(close)) return;
        } while (take(','));
        invalid("Expected a comma or closing delimiter in STEP export JSON");
    }

    template <typename Read>
    void array(Read read) { container('[', ']', read); }

    template <size_t N, typename Read>
    void object(const std::array<std::string_view, N>& keys, Read read, size_t required = N) {
        std::array<bool, N> seen{};
        container('{', '}', [&] {
            const auto key = text();
            const auto it = std::find(keys.begin(), keys.end(), key);
            if (it == keys.end()) invalid("Unknown field in STEP export JSON");
            const auto index = static_cast<size_t>(it - keys.begin());
            if (std::exchange(seen[index], true)) invalid("Duplicate field in STEP export JSON");
            expect(':');
            read(index);
        });
        if (const auto end = seen.begin() + required; std::find(seen.begin(), end, false) != end) {
            invalid("Missing field in STEP export JSON");
        }
    }

    char next() {
        if (rest_.empty()) invalid("Unterminated string in STEP export JSON");
        const char ch = rest_.front();
        rest_.remove_prefix(1);
        return ch;
    }

    unsigned hex_unit() {
        if (rest_.size() < 4) invalid("Incomplete Unicode escape in STEP export JSON");
        unsigned unit = 0;
        const auto end = rest_.data() + 4;
        const auto result = std::from_chars(rest_.data(), end, unit, 16);
        if (result.ec != std::errc{} || result.ptr != end) invalid("Invalid Unicode escape in STEP export JSON");
        rest_.remove_prefix(4);
        return unit;
    }

    void append_unicode(std::string& value) {
        unsigned code = hex_unit();
        if (code >= 0xd800 && code <= 0xdbff) {
            if (!take('\\') || !take('u')) invalid("Missing low surrogate in STEP export JSON");
            const unsigned low = hex_unit();
            if (low < 0xdc00 || low > 0xdfff) invalid("Invalid low surrogate in STEP export JSON");
            code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
        }
        if (code == 0 || (code >= 0xdc00 && code <= 0xdfff)) invalid("Invalid Unicode in STEP export text");
        const auto continuation = [&](unsigned shift) {
            value.push_back(static_cast<char>(0x80 | ((code >> shift) & 0x3f)));
        };
        if (code < 0x80) {
            value.push_back(static_cast<char>(code));
        } else {
            if (code >= 0x10000) {
                value.push_back(static_cast<char>(0xf0 | (code >> 18)));
                continuation(12);
            } else if (code >= 0x800) {
                value.push_back(static_cast<char>(0xe0 | (code >> 12)));
            } else {
                value.push_back(static_cast<char>(0xc0 | (code >> 6)));
            }
            if (code >= 0x800) continuation(6);
            continuation(0);
        }
    }

    std::string text(bool allow_empty = false) {
        expect('"');
        std::string value;
        while (!rest_.empty()) {
            const auto byte = static_cast<unsigned char>(rest_.front());
            if (byte >= 0x80) {
                const size_t count = utf8_sequence_size(rest_);
                if (!count) invalid("Invalid UTF-8 in STEP export JSON");
                value.append(rest_.substr(0, count));
                rest_.remove_prefix(count);
                continue;
            }
            const char ch = next();
            if (ch == '"') {
                if (value.empty() && !allow_empty) invalid("Empty string in STEP export specification");
                return value;
            }
            if (byte < 0x20) invalid("Unescaped control character in STEP export JSON");
            if (ch != '\\') {
                value.push_back(ch);
                continue;
            }
            const char escape = next();
            constexpr std::string_view escapes = "\"\\/bfnrt";
            const auto index = escapes.find(escape);
            if (index != std::string_view::npos) value.push_back("\"\\/\b\f\n\r\t"[index]);
            else if (escape == 'u') append_unicode(value);
            else invalid("Invalid escape in STEP export JSON");
        }
        invalid("Unterminated string in STEP export JSON");
    }

    static bool parse_strict_decimal(std::string_view token, double& value) {
        if (token.empty()) return false;
        size_t i = 0;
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
            const size_t exp_start = i;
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

    static double decimal(std::string_view token) {
        if (token.starts_with('+') && token.size() > 1 && token[1] != '-') token.remove_prefix(1);
        double value = 0.0;
        if (!parse_strict_decimal(token, value)) {
            invalid("Expected a finite number in STEP export specification");
        }
        return value;
    }

    void digits() {
        const auto start = rest_.size();
        while (!rest_.empty() && rest_.front() >= '0' && rest_.front() <= '9') rest_.remove_prefix(1);
        if (rest_.size() == start) invalid("Missing digits in STEP export JSON number");
    }

    double number() {
        space();
        const auto start = rest_;
        take('-');
        if (!take('0')) digits();
        if (take('.')) digits();
        if (take('e') || take('E')) {
            if (!take('+')) take('-');
            digits();
        }
        return decimal(start.substr(0, start.size() - rest_.size()));
    }

    template <size_t N>
    std::array<double, N> numbers() {
        std::array<double, N> result{};
        size_t count = 0;
        array([&] {
            if (count == N) invalid("Too many coordinates in STEP export JSON");
            result[count++] = number();
        });
        if (count != N) invalid("Missing coordinates in STEP export JSON");
        return result;
    }

    template <typename UInt>
    UInt unsigned_integer(const char* message) {
        space();
        const auto start = rest_;
        if (!take('0')) digits();
        const auto end = rest_.data();
        UInt value = 0;
        const auto result = std::from_chars(start.data(), end, value);
        if (result.ec != std::errc{} || result.ptr != end) invalid(message);
        return value;
    }

    uint64_t shape_handle() {
        constexpr auto message = "STEP export shape handle must be a nonzero uint64 integer";
        const auto handle = unsigned_integer<uint64_t>(message);
        if (handle == 0) invalid(message);
        return handle;
    }

    ExportPart part() {
        ExportPart part{};
        std::optional<std::array<double, 3>> translation;
        std::optional<std::array<double, 16>> matrix;
        object(std::array<std::string_view, 8>{"name", "color_rgba", "shape_handle", "size_mm", "size",
                                               "translation_mm", "translation", "transform_col_major"},
               [&](size_t field) {
            switch (field) {
                case 0: part.name = text(); break;
                case 1: part.color = numbers<4>(); break;
                case 2: part.shape_handle = shape_handle(); break;
                case 3: case 4:
                    if (part.size) invalid("Duplicate STEP export size field");
                    part.size = numbers<3>();
                    break;
                case 5: case 6:
                    if (translation) invalid("Duplicate STEP export translation field");
                    translation = numbers<3>();
                    break;
                case 7: matrix = numbers<16>(); break;
            }
        }, 2);
        if (!part.shape_handle && !part.size) invalid("STEP export part requires shape_handle or size");
        if (part.size) {
            for (double size : *part.size) {
                if (size <= 0) invalid("STEP export box dimensions must be positive");
            }
        }
        for (double channel : part.color) {
            if (channel < 0 || channel > 1) invalid("STEP export color channels must be in [0,1]");
        }
        if (matrix && translation) invalid("Specify either a STEP export transform or a translation");
        if (matrix) {
            if (const char* error = rigid_transform_from_matrix(matrix->data(), part.placement)) invalid(error);
            if (part.placement.IsNegative()) invalid("STEP export transform must not reflect the part");
        } else if (translation) {
            const auto [x, y, z] = *translation;
            part.placement.SetTranslation(gp_Vec(x, y, z));
        }
        return part;
    }

    ExportPmi pmi() {
        ExportPmi pmi;
        object(std::array<std::string_view, 11>{"name", "kind", "value_text", "part_index", "face_index",
                                                "anchor_mm", "datum_refs", "upper_tol", "lower_tol", "display_text",
                                                "diameter_zone"},
               [&](size_t field) {
            switch (field) {
                case 0: pmi.name = text(); break;
                case 1: {
                    const auto kind = text();
                    if (kind == "dimension") pmi.kind = PmiKind::Dimension;
                    else if (kind == "datum") pmi.kind = PmiKind::Datum;
                    else if (kind == "roughness") pmi.kind = PmiKind::Roughness;
                    else if (kind == "note") pmi.kind = PmiKind::Note;
                    else {
                        const auto it = std::find_if(std::begin(tolerance_types), std::end(tolerance_types),
                            [&](const auto& entry) { return entry.first == kind; });
                        if (it == std::end(tolerance_types)) invalid("Unknown PMI kind in STEP export JSON");
                        pmi.kind = PmiKind::GeometricTolerance;
                        pmi.tolerance_type = it->second;
                    }
                    break;
                }
                case 2: pmi.value = text(); break;
                case 3: pmi.part_index = unsigned_integer<size_t>("Invalid PMI part_index"); break;
                case 4: pmi.face_index = unsigned_integer<size_t>("Invalid PMI face_index"); break;
                case 5: {
                    const auto [x, y, z] = numbers<3>();
                    pmi.anchor.emplace(x, y, z);
                    break;
                }
                case 6:
                    pmi.datum_refs.emplace();
                    array([&] { pmi.datum_refs->push_back(text()); });
                    break;
                case 7: pmi.upper_tol = number(); break;
                case 8: pmi.lower_tol = number(); break;
                case 9: pmi.display_text = text(true); break;
                case 10:
                    space();
                    if (rest_.starts_with("true")) {
                        rest_.remove_prefix(4);
                        pmi.diameter_zone = true;
                    } else if (rest_.starts_with("false")) {
                        rest_.remove_prefix(5);
                    } else {
                        invalid("STEP export PMI diameter_zone must be a boolean");
                    }
                    break;
            }
        }, 3);
        if (pmi.kind == PmiKind::Dimension || pmi.kind == PmiKind::GeometricTolerance) {
            pmi.magnitude = decimal(pmi.value);
            if (pmi.magnitude < 0) invalid("STEP export PMI magnitude must be nonnegative");
        }
        return pmi;
    }
};

std::string ascii_text(const Handle(TCollection_HAsciiString)& text) {
    if (text.IsNull()) return {};
    return {text->ToCString(), static_cast<size_t>(text->Length())};
}

template <typename Visit>
void visit_step_datums(const StepData_StepModel& model, Visit visit) {
    for (int i = 1; i <= model.NbEntities(); ++i) {
        const auto datum = Handle(StepDimTol_Datum)::DownCast(model.Entity(i));
        if (!datum.IsNull()) visit(*datum);
    }
}

using StepDatumMetadata = std::unordered_map<std::string, const ExportPmi*>;

void restore_step_datum_metadata(const StepData_StepModel& model, StepDatumMetadata& metadata) {
    if (metadata.empty()) return;
    visit_step_datums(model, [&](StepDimTol_Datum& datum) {
        const auto entry = metadata.find(ascii_text(datum.Identification()));
        if (entry == metadata.end()) return;
        datum.SetIdentification(new TCollection_HAsciiString(entry->second->value.c_str()));
        datum.SetName(new TCollection_HAsciiString(entry->second->name.c_str()));
        metadata.erase(entry);
    });
    if (!metadata.empty()) throw std::runtime_error("Could not transfer STEP datum metadata");
}

void set_step_tolerance_units_to_mm(const StepData_StepModel& model) {
    // With no dimension to supply its representation context, the OCCT
    // writer may attach an unprefixed metre to an unchanged millimetre value.
    for (int i = 1; i <= model.NbEntities(); ++i) {
        const auto tolerance = Handle(StepDimTol_GeometricTolerance)::DownCast(model.Entity(i));
        if (tolerance.IsNull()) continue;
        const Handle(Standard_Transient) value = tolerance->Magnitude();
        const auto magnitude = Handle(StepBasic_MeasureWithUnit)::DownCast(value);
        if (magnitude.IsNull()) continue;
        const auto unit = Handle(StepBasic_SiUnitAndLengthUnit)::DownCast(magnitude->UnitComponent().NamedUnit());
        if (!unit.IsNull() && !unit->HasPrefix() && unit->Name() == StepBasic_sunMetre) {
            unit->SetPrefix(StepBasic_spMilli);
        }
    }
}

TopoDS_Shape first_subshape(const TopoDS_Shape& shape, TopAbs_ShapeEnum kind) {
    const TopExp_Explorer explorer(shape, kind);
    return explorer.More() ? explorer.Current() : TopoDS_Shape{};
}

bool tolerance_requires_datum(XCAFDimTolObjects_GeomToleranceType type) {
    switch (type) {
        case XCAFDimTolObjects_GeomToleranceType_Perpendicularity:
        case XCAFDimTolObjects_GeomToleranceType_Parallelism:
        case XCAFDimTolObjects_GeomToleranceType_Concentricity:
        case XCAFDimTolObjects_GeomToleranceType_Coaxiality:
        case XCAFDimTolObjects_GeomToleranceType_Angularity:
        case XCAFDimTolObjects_GeomToleranceType_CircularRunout:
        case XCAFDimTolObjects_GeomToleranceType_TotalRunout:
        case XCAFDimTolObjects_GeomToleranceType_Symmetry:
            return true;
        default:
            return false;
    }
}

struct PmiPart {
    TDF_Label definition;
    TopoDS_Shape shape;
    TopoDS_Shape dimension_edge;
    TopoDS_Shape tolerance_face;
    TopoDS_Shape datum_face;
};

TopoDS_Shape nearest_subshape(const TopoDS_Shape& shape, TopAbs_ShapeEnum kind, const gp_Pnt& point) {
    NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> candidates;
    TopExp::MapShapes(shape, kind, candidates);
    const TopoDS_Shape vertex = BRepBuilderAPI_MakeVertex(point).Shape();
    TopoDS_Shape nearest;
    double best_distance = 0;
    for (int i = 1; i <= candidates.Extent(); ++i) {
        const auto& candidate = candidates(i);
        const BRepExtrema_DistShapeShape distance(vertex, candidate);
        if (distance.IsDone() && (nearest.IsNull() || distance.Value() < best_distance)) {
            nearest = candidate;
            best_distance = distance.Value();
        }
    }
    return nearest;
}

TopoDS_Shape pmi_subshape(const PmiPart& part, const ExportPmi& item, bool edge) {
    if (item.face_index) {
        NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> faces;
        TopExp::MapShapes(part.shape, TopAbs_FACE, faces);
        if (*item.face_index >= static_cast<size_t>(faces.Extent())) {
            throw std::invalid_argument("STEP export PMI face_index is out of range");
        }
        const auto& face = faces(static_cast<int>(*item.face_index) + 1);
        if (!edge) return face;
        if (item.anchor) {
            const auto nearest = nearest_subshape(face, TopAbs_EDGE, *item.anchor);
            if (!nearest.IsNull()) return nearest;
        }
        return first_subshape(face, TopAbs_EDGE);
    }
    // Anchors are in the unlocated part definition's millimetre coordinates.
    if (item.anchor) {
        const auto nearest = nearest_subshape(part.shape, edge ? TopAbs_EDGE : TopAbs_FACE, *item.anchor);
        if (!nearest.IsNull()) return nearest;
    }
    if (edge) return part.dimension_edge;
    return item.kind == PmiKind::Datum ? part.datum_face : part.tolerance_face;
}

struct DatumLookup {
    using Index = std::unordered_map<std::string_view, std::optional<size_t>>;
    Index identifiers;
    Index names;

    static void add(Index& entries, std::string_view token, size_t index) {
        const auto [entry, unique] = entries.emplace(token, index);
        if (!unique) entry->second.reset();
    }

    std::optional<size_t> find(std::string_view token) const {
        const auto resolve = [](std::optional<size_t> index) {
            if (!index) throw std::invalid_argument("Unknown or ambiguous STEP export PMI datum reference");
            return index;
        };
        if (const auto id = identifiers.find(token); id != identifiers.end()) return resolve(id->second);
        if (const auto name = names.find(token); name != names.end()) return resolve(name->second);
        return std::nullopt;
    }
};

void add_export_pmi(const TDocStd_Document& doc, const XCAFDoc_ShapeTool& shapes,
                    const std::vector<PmiPart>& parts, const std::vector<ExportPmi>& items,
                    StepDatumMetadata& step_datums) {
    const auto tool = XCAFDoc_DocumentTool::DimTolTool(doc.Main());
    const auto feature = [&](const PmiPart& part, const TopoDS_Shape& subshape) {
        if (subshape.IsNull()) throw std::invalid_argument("STEP export part lacks topology for PMI");
        const auto label = shapes.AddSubShape(part.definition, subshape);
        if (label.IsNull()) throw std::runtime_error("Could not label STEP export PMI feature");
        return label;
    };
    struct Datum {
        const ExportPmi& item;
        TDF_Label feature;
        Handle(TCollection_HAsciiString) transfer_id;
        std::vector<TDF_Label> positions;
    };
    const auto datum_at_position = [&](Datum& datum, size_t position) {
        // XCAF stores precedence on the datum object. Reuse a label for each
        // position; OCCT writes one STEP datum for their shared transfer ID.
        if (datum.positions.size() < position) datum.positions.resize(position);
        auto& label = datum.positions[position - 1];
        if (!label.IsNull()) return label;
        label = tool->AddDatum(new TCollection_HAsciiString(datum.item.name.c_str()),
                               new TCollection_HAsciiString, datum.transfer_id);
        Handle(XCAFDimTolObjects_DatumObject) object = new XCAFDimTolObjects_DatumObject;
        object->SetName(datum.transfer_id);
        object->SetPosition(static_cast<int>(position));
        if (datum.item.display_text && !datum.item.display_text->empty()) {
            const auto edge = first_subshape(XCAFDoc_ShapeTool::GetShape(datum.feature), TopAbs_EDGE);
            if (!edge.IsNull()) object->SetPresentation(edge, new TCollection_HAsciiString(datum.item.display_text->c_str()));
        }
        XCAFDoc_Datum::Set(label)->SetObject(object);
        NCollection_Sequence<TDF_Label> features;
        features.Append(datum.feature);
        tool->SetDatum(features, label);
        return label;
    };

    std::vector<Datum> datums;
    std::unordered_map<TDF_Label, DatumLookup> definition_datums;
    DatumLookup all_datums;
    for (const auto& item : items) {
        if (item.kind != PmiKind::Datum) continue;
        const auto& part = parts[item.part_index];
        auto& local = definition_datums[part.definition];
        const auto index = datums.size();
        if (!local.identifiers.emplace(item.value, index).second) {
            throw std::invalid_argument("Duplicate STEP export datum identifier on part definition");
        }
        DatumLookup::add(local.names, item.name, index);
        DatumLookup::add(all_datums.identifiers, item.value, index);
        DatumLookup::add(all_datums.names, item.name, index);

        // OCCT keys STEP datums globally by object name. Use a unique key
        // during transfer and restore the user-facing metadata before writing.
        const auto key = "AICAD_DATUM_" + std::to_string(index);
        step_datums.emplace(key, &item);
        auto& datum = datums.emplace_back(Datum{item, feature(part, pmi_subshape(part, item, false)),
            new TCollection_HAsciiString(key.c_str()), {}});
        datum_at_position(datum, 1);
    }
    for (const auto& item : items) {
        if (item.kind == PmiKind::Datum) continue;
        const auto& part = parts[item.part_index];
        const bool dimension = item.kind == PmiKind::Dimension;
        const bool tolerance = item.kind == PmiKind::GeometricTolerance;
        const auto subshape = pmi_subshape(part, item, dimension);
        const auto edge = dimension || subshape.IsNull() ? subshape : first_subshape(subshape, TopAbs_EDGE);
        if (!dimension && !tolerance && edge.IsNull()) continue;
        const auto target = feature(part, subshape);
        const auto caption = item.display_text && !item.display_text->empty() ? *item.display_text
            : dimension || tolerance ? item.name : item.name + ": " + item.value;
        const Handle(TCollection_HAsciiString) name = new TCollection_HAsciiString(caption.c_str());
        if (!tolerance) {
            const auto label = tool->AddDimension();
            Handle(XCAFDimTolObjects_DimensionObject) object = new XCAFDimTolObjects_DimensionObject;
            if (dimension) {
                object->SetType(XCAFDimTolObjects_DimensionType_Size_CurveLength);
                object->SetValue(item.magnitude);
                if (item.upper_tol || item.lower_tol) {
                    // The setters initially mirror the supplied value. Set
                    // both sides explicitly, with zero for an omitted side.
                    object->SetUpperTolValue(item.upper_tol.value_or(0));
                    object->SetLowerTolValue(std::abs(item.lower_tol.value_or(0)));
                }
            } else {
                object->SetType(XCAFDimTolObjects_DimensionType_DimensionPresentation);
            }
            object->SetPresentation(edge, name);
            XCAFDoc_Dimension::Set(label)->SetObject(object);
            tool->SetDimension(target, label);
            continue;
        }

        const auto label = tool->AddGeomTolerance();
        Handle(XCAFDimTolObjects_GeomToleranceObject) object = new XCAFDimTolObjects_GeomToleranceObject;
        object->SetType(item.tolerance_type);
        object->SetValue(item.magnitude);
        if (item.diameter_zone) object->SetTypeOfValue(XCAFDimTolObjects_GeomToleranceTypeValue_Diameter);
        if (!edge.IsNull()) object->SetPresentation(edge, name);
        XCAFDoc_GeomTolerance::Set(label)->SetObject(object);
        tool->SetGeomTolerance(target, label);

        if (item.datum_refs && !item.datum_refs->empty()) {
            const auto local = definition_datums.find(part.definition);
            const auto lookup = [&](std::string_view token) -> std::optional<size_t> {
                if (local != definition_datums.end()) {
                    if (const auto index = local->second.find(token)) return index;
                }
                return all_datums.find(token);
            };
            std::unordered_set<size_t> linked;
            const auto link = [&](std::optional<size_t> index) {
                if (!index) throw std::invalid_argument("Unknown or ambiguous STEP export PMI datum reference");
                if (!linked.insert(*index).second) throw std::invalid_argument("Duplicate STEP export PMI datum reference");
                tool->SetDatumToGeomTol(datum_at_position(datums[*index], linked.size()), label);
            };
            for (std::string_view ref : *item.datum_refs) {
                if (const auto exact = lookup(ref)) {
                    link(exact);
                    continue;
                }
                // Resolve an exact identifier or name before breaking a compound into successive datums.
                if (ref.find("--") == std::string_view::npos) {
                    throw std::invalid_argument("Unknown or ambiguous STEP export PMI datum reference");
                }
                for (;;) {
                    const auto separator = ref.find("--");
                    const auto constituent = ref.substr(0, separator);
                    if (constituent.empty()) {
                        throw std::invalid_argument("Empty constituent in STEP export PMI compound datum reference");
                    }
                    link(lookup(constituent));
                    if (separator == std::string_view::npos) break;
                    ref.remove_prefix(separator + 2);
                }
            }
        } else if (tolerance_requires_datum(item.tolerance_type)) {
            const auto primary = std::find_if(datums.begin(), datums.end(), [&](const Datum& datum) {
                return parts[datum.item.part_index].definition == part.definition;
            });
            if (item.datum_refs || primary == datums.end()) {
                throw std::invalid_argument("STEP export tolerance requires a datum");
            }
            tool->SetDatumToGeomTol(datum_at_position(*primary, 1), label);
        }
    }
}

void export_document(const std::filesystem::path& path, const ExportSpec& spec) {
    Handle(TDocStd_Document) doc = new TDocStd_Document("MDTV-XCAF");
    XCAFApp_Application::GetApplication()->InitDocument(doc);
    XCAFDoc_DocumentTool::SetLengthUnit(doc, 0.001);
    const auto shapes = XCAFDoc_DocumentTool::ShapeTool(doc->Main());
    const auto colors = XCAFDoc_DocumentTool::ColorTool(doc->Main());
    const auto root = shapes->NewShape();
    TDataStd_Name::Set(root, TCollection_ExtendedString(spec.name.c_str(), true));
    struct Prototype {
        PmiPart part;
        TopLoc_Location original_location;
        std::array<double, 4> color;
    };
    std::unordered_map<uint64_t, Prototype> prototypes;
    std::vector<PmiPart> pmi_parts;
    pmi_parts.reserve(spec.parts.size());
    for (const auto& part : spec.parts) {
        const TCollection_ExtendedString name(part.name.c_str(), true);
        const auto [r, g, b, a] = part.color;
        const Quantity_ColorRGBA color(static_cast<float>(r), static_cast<float>(g),
                                       static_cast<float>(b), static_cast<float>(a));
        const auto existing = part.shape_handle ? prototypes.find(*part.shape_handle) : prototypes.end();
        Prototype prototype;
        if (existing != prototypes.end()) {
            prototype = existing->second;
        } else {
            TopoDS_Shape shape;
            std::optional<BRepPrimAPI_MakeBox> box;
            if (part.shape_handle) {
                const auto record = get_record(*part.shape_handle);
                if (!record) throw std::invalid_argument("Invalid STEP export shape handle");
                // Keep the definition unlocated so XCAF can attach its local subshapes.
                prototype.original_location = record->shape.Location();
                shape = record->shape.Located(TopLoc_Location());
            } else {
                const auto [dx, dy, dz] = *part.size;
                box.emplace(dx, dy, dz);
                shape = box->Shape();
            }
            auto& definition = prototype.part;
            definition.definition = shapes->NewShape();
            definition.shape = shape;
            shapes->SetShape(definition.definition, shape);
            prototype.color = part.color;
            TDataStd_Name::Set(definition.definition, name);
            colors->SetColor(definition.definition, color, XCAFDoc_ColorSurf);

            // Preserve the legacy feature choices for items without a selector.
            if (!spec.pmi.empty()) {
                if (box) {
                    definition.dimension_edge = first_subshape(box->BottomFace(), TopAbs_EDGE);
                    definition.tolerance_face = box->LeftFace();
                    definition.datum_face = box->TopFace();
                } else {
                    definition.dimension_edge = first_subshape(shape, TopAbs_EDGE);
                    TopExp_Explorer faces(shape, TopAbs_FACE);
                    if (faces.More()) {
                        definition.tolerance_face = faces.Current();
                        faces.Next();
                        definition.datum_face = faces.More() ? faces.Current() : definition.tolerance_face;
                    }
                }
            }
            if (part.shape_handle) prototypes.emplace(*part.shape_handle, prototype);
        }
        pmi_parts.push_back(prototype.part);
        const auto location = TopLoc_Location(part.placement) * prototype.original_location;
        const auto occurrence = shapes->AddComponent(root, prototype.part.definition, location);
        if (occurrence.IsNull()) throw std::runtime_error("Could not create STEP assembly component");
        TDataStd_Name::Set(occurrence, name);
        if (part.color != prototype.color) colors->SetColor(occurrence, color, XCAFDoc_ColorSurf);
    }
    StepDatumMetadata step_datums;
    if (!spec.pmi.empty()) add_export_pmi(*doc, *shapes, pmi_parts, spec.pmi, step_datums);
    shapes->UpdateAssemblies();

    STEPCAFControl_Writer writer;
    writer.SetColorMode(true);
    writer.SetNameMode(true);
    writer.SetDimTolMode(true);
    DESTEP_Parameters parameters;
    parameters.WriteSchema = DESTEP_Parameters::WriteMode_StepSchema_AP242DIS;
    if (!writer.Transfer(doc, parameters)) throw std::runtime_error("Could not transfer STEP assembly");
    const auto& model = *writer.ChangeWriter().Model();
    restore_step_datum_metadata(model, step_datums);
    set_step_tolerance_units_to_mm(model);

    std::ofstream output(path, std::ios::binary);
    if (!output) throw std::runtime_error("Could not open STEP output file");
    const auto status = writer.WriteStream(output);
    if (status != IFSelect_RetDone) throw std::runtime_error(step_write_failure(status));
    output.close();
    if (!output) throw std::runtime_error("Could not finish writing STEP output file");
}

void write_string(std::ostream& json, std::string_view text) {
    constexpr char hex[] = "0123456789abcdef";
    json << '"';
    while (!text.empty()) {
        const auto byte = static_cast<unsigned char>(text.front());
        size_t consumed = 1;
        if (byte < 0x20) {
            json << "\\u00" << hex[byte >> 4] << hex[byte & 0xf];
        } else if (byte == '"' || byte == '\\') {
            json << '\\' << text.front();
        } else if (byte < 0x80) {
            json << text.front();
        } else if (const size_t length = utf8_sequence_size(text)) {
            json << text.substr(0, length);
            consumed = length;
        } else {
            json << "\\ufffd";
        }
        text.remove_prefix(consumed);
    }
    json << '"';
}

std::string number_text(double value) {
    if (!std::isfinite(value)) return {};
#if !defined(__APPLE__)
    char buffer[64];
    const auto result = std::to_chars(buffer, buffer + sizeof buffer, value);
    if (result.ec != std::errc{}) throw std::runtime_error("Could not format STEP numeric metadata");
    return {buffer, result.ptr};
#else
    std::ostringstream out;
    out.imbue(std::locale::classic());
    out << std::setprecision(15) << (value == 0.0 ? 0.0 : value);
    return out.str();
#endif
}

void write_number(std::ostream& json, double value) {
    const auto text = number_text(value);
    if (text.empty()) throw std::runtime_error("Non-finite STEP placement or color");
    json << text;
}

void write_location(std::ostream& json, const TopLoc_Location& location) {
    const gp_Trsf& transform = location.Transformation();
    json << '[';
    for (int col = 1; col <= 4; ++col) {
        if (col > 1) json << ',';
        for (int row = 1; row <= 3; ++row) {
            write_number(json, transform.Value(row, col));
            json << ',';
        }
        json << (col == 4 ? 1 : 0);
    }
    json << ']';
}

bool read_color(const TDF_Label& label, Quantity_ColorRGBA& color) {
    return XCAFDoc_ColorTool::GetColor(label, XCAFDoc_ColorSurf, color) ||
           XCAFDoc_ColorTool::GetColor(label, XCAFDoc_ColorGen, color) ||
           XCAFDoc_ColorTool::GetColor(label, XCAFDoc_ColorCurv, color);
}

bool read_usage_color(const NCollection_Sequence<TDF_Label>& path, Quantity_ColorRGBA& color) {
    if (path.Length() < 2) return false;
    // Higher-usage styles can target a nested occurrence even when two
    // occurrences of the definition have identical world placements.
    NCollection_Sequence<TDF_Label> usage(path);
    while (usage.Length() > 1) {
        Handle(XCAFDoc_GraphNode) style;
        if (XCAFDoc_ShapeTool::FindSHUO(usage, style) && read_color(style->Label(), color)) return true;
        usage.Remove(1);
    }
    return false;
}

struct AssemblyWriter {
    std::ostream& json;
    NCollection_Sequence<TDF_Label> component_path;
    std::unordered_map<TDF_Label, size_t> label_part_indices;
    size_t total = 0;
    size_t colored = 0;
    size_t leaf_parts = 0;

    void append(const TDF_Label& occurrence, std::optional<size_t> parent, unsigned depth) {
        if (depth >= 256) throw std::runtime_error("STEP assembly hierarchy is too deep or cyclic");
        TDF_Label referred;
        const bool is_reference = XCAFDoc_ShapeTool::GetReferredShape(occurrence, referred);
        const auto& definition = is_reference ? referred : occurrence;
        const bool is_assembly = XCAFDoc_ShapeTool::IsAssembly(definition);
        const bool is_component = XCAFDoc_ShapeTool::IsComponent(occurrence);
        if (is_component) component_path.Append(occurrence);
        if (!is_assembly) {
            const size_t part_index = leaf_parts++;
            label_part_indices.emplace(occurrence, part_index);
            if (is_reference) label_part_indices.emplace(definition, part_index);
        }
        auto name = label_name(occurrence);
        if (name.empty() && is_reference) name = label_name(definition);

        const size_t id = total++;
        if (id != 0) json << ',';
        json << "{\"id\":" << id << ",\"parent_id\":";
        if (parent) json << *parent;
        else json << "null";
        json << ",\"name\":";
        write_string(json, name);
        json << ",\"is_assembly\":" << is_assembly << ",\"is_reference\":" << is_reference
             << ",\"location_matrix_4x4\":";
        write_location(json, XCAFDoc_ShapeTool::GetLocation(occurrence));
        json << ",\"color_rgba\":";
        Quantity_ColorRGBA color;
        if ((is_component && read_usage_color(component_path, color)) || read_color(occurrence, color) ||
            (is_reference && read_color(definition, color))) {
            ++colored;
            const auto& rgb = color.GetRGB();
            const double channels[] = {rgb.Red(), rgb.Green(), rgb.Blue(), color.Alpha()};
            json << '[';
            for (int i = 0; i < 4; ++i) {
                if (i != 0) json << ',';
                write_number(json, channels[i]);
            }
            json << ']';
        } else {
            json << "null";
        }
        json << '}';

        NCollection_Sequence<TDF_Label> children;
        if (is_assembly && XCAFDoc_ShapeTool::GetComponents(definition, children)) {
            for (const auto& child : children) append(child, id, depth + 1);
        }
        if (is_component) component_path.Remove(component_path.Length());
    }
};

template <typename Object>
std::string pmi_name(const TDF_Label& label, const Handle(Object)& object) {
    auto name = ascii_text(object->GetPresentationName());
    if (name.empty()) name = ascii_text(object->GetSemanticName());
    return name.empty() ? label_name(label) : name;
}

std::string dimension_text(const XCAFDimTolObjects_DimensionObject& dimension) {
    if (dimension.GetValues().IsNull()) return {};
    if (dimension.IsDimWithRange()) {
        return number_text(dimension.GetLowerBound()) + " .. " + number_text(dimension.GetUpperBound());
    }
    auto text = number_text(dimension.GetValue());
    if (dimension.IsDimWithPlusMinusTolerance()) {
        text += " (lower tolerance " + number_text(dimension.GetLowerTolValue()) +
                ", upper tolerance " + number_text(dimension.GetUpperTolValue()) + ')';
    }
    return text;
}

std::string detailed_dimension_text(const XCAFDimTolObjects_DimensionObject& dimension) {
    if (dimension.GetValues().IsNull()) return {};
    if (dimension.IsDimWithRange()) {
        return number_text(dimension.GetLowerBound()) + ".." + number_text(dimension.GetUpperBound());
    }
    return number_text(dimension.GetValue());
}

std::string_view tolerance_kind_name(XCAFDimTolObjects_GeomToleranceType type) {
    // Skip index 0 ("geometric_tolerance", a legacy export alias for Flatness).
    for (size_t i = 1; i < std::size(tolerance_types); ++i) {
        if (tolerance_types[i].second == type) return tolerance_types[i].first;
    }
    return "geometric_tolerance";
}

std::optional<size_t> resolve_part_index(
    const TDF_Label& pmi_label,
    const std::unordered_map<TDF_Label, size_t>& label_part_indices) {
    NCollection_Sequence<TDF_Label> first, second;
    if (!XCAFDoc_DimTolTool::GetRefShapeLabel(pmi_label, first, second)) return std::nullopt;
    const auto lookup_seq = [&](const NCollection_Sequence<TDF_Label>& seq) -> std::optional<size_t> {
        for (const auto& target : seq) {
            for (TDF_Label cur = target; !cur.IsNull(); cur = cur.IsRoot() ? TDF_Label{} : cur.Father()) {
                if (const auto it = label_part_indices.find(cur); it != label_part_indices.end()) {
                    return it->second;
                }
            }
        }
        return std::nullopt;
    };
    if (const auto idx = lookup_seq(first)) return idx;
    return lookup_seq(second);
}

std::vector<std::string> read_ordered_datum_refs(const TDF_Label& tol_label) {
    NCollection_Sequence<TDF_Label> datums;
    if (!XCAFDoc_DimTolTool::GetDatumOfTolerLabels(tol_label, datums)) return {};
    struct OrderedDatumRef {
        int position;
        size_t order;
        std::string id;
    };
    std::vector<OrderedDatumRef> refs;
    refs.reserve(static_cast<size_t>(datums.Length()));
    size_t order = 0;
    for (const auto& datum_label : datums) {
        Handle(XCAFDoc_Datum) datum_attr;
        if (!datum_label.FindAttribute(XCAFDoc_Datum::GetID(), datum_attr)) continue;
        const auto datum_obj = datum_attr->GetObject();
        auto id = ascii_text(datum_attr->GetIdentification());
        if (id.empty() && !datum_obj.IsNull()) id = ascii_text(datum_obj->GetName());
        if (id.empty()) continue;
        const int position = !datum_obj.IsNull() ? datum_obj->GetPosition() : 0;
        refs.push_back({position, order++, std::move(id)});
    }
    std::stable_sort(refs.begin(), refs.end(), [](const OrderedDatumRef& a, const OrderedDatumRef& b) {
        if (a.position != b.position) return a.position < b.position;
        return a.order < b.order;
    });
    std::vector<std::string> out;
    out.reserve(refs.size());
    for (auto& ref : refs) out.push_back(std::move(ref.id));
    return out;
}

struct PmiDetails {
    std::optional<size_t> part_index;
    std::vector<std::string> datum_refs;
    std::optional<double> upper_tol;
    std::optional<double> lower_tol;
    bool diameter_zone = false;
};

struct PmiWriter {
    std::ostream& json;
    const std::unordered_map<TDF_Label, size_t>& label_part_indices;
    bool detailed = false;
    size_t count = 0;

    void append(std::string_view name, std::string_view kind, std::string_view value,
                const PmiDetails& details = {}) {
        if (count++ != 0) json << ',';
        json << "{\"name\":";
        write_string(json, name);
        json << ",\"kind\":";
        write_string(json, kind);
        json << ",\"value_text\":";
        write_string(json, value);
        if (detailed) {
            if (details.part_index) json << ",\"part_index\":" << *details.part_index;
            if (!details.datum_refs.empty()) {
                json << ",\"datum_refs\":[";
                for (size_t i = 0; i < details.datum_refs.size(); ++i) {
                    if (i != 0) json << ',';
                    write_string(json, details.datum_refs[i]);
                }
                json << ']';
            }
            if (details.upper_tol) {
                json << ",\"upper_tol\":";
                write_number(json, *details.upper_tol);
            }
            if (details.lower_tol) {
                json << ",\"lower_tol\":";
                write_number(json, *details.lower_tol);
            }
            if (details.diameter_zone) json << ",\"diameter_zone\":true";
        }
        json << '}';
    }

    void write(const XCAFDoc_DimTolTool& tool, const StepData_StepModel& model) {
        NCollection_Sequence<TDF_Label> labels;
        tool.GetDimensionLabels(labels);
        for (const auto& label : labels) {
            Handle(XCAFDoc_Dimension) attribute;
            if (!label.FindAttribute(XCAFDoc_Dimension::GetID(), attribute)) continue;
            const auto object = attribute->GetObject();
            if (object.IsNull()) continue;
            if (!detailed) {
                append(pmi_name(label, object), "dimension", dimension_text(*object));
                continue;
            }
            PmiDetails details;
            details.part_index = resolve_part_index(label, label_part_indices);
            if (!object->GetValues().IsNull() && object->IsDimWithPlusMinusTolerance()) {
                const double upper = object->GetUpperTolValue();
                const double lower = object->GetLowerTolValue();
                if (std::isfinite(upper)) details.upper_tol = upper;
                if (std::isfinite(lower)) details.lower_tol = lower;
            }
            append(pmi_name(label, object), "dimension", detailed_dimension_text(*object), details);
        }
        labels.Clear();
        tool.GetGeomToleranceLabels(labels);
        for (const auto& label : labels) {
            Handle(XCAFDoc_GeomTolerance) attribute;
            if (!label.FindAttribute(XCAFDoc_GeomTolerance::GetID(), attribute)) continue;
            const auto object = attribute->GetObject();
            if (object.IsNull()) continue;
            const auto value = object->GetType() == XCAFDimTolObjects_GeomToleranceType_None
                ? std::string{} : number_text(object->GetValue());
            if (!detailed) {
                append(pmi_name(label, object), "geometric_tolerance", value);
                continue;
            }
            PmiDetails details;
            details.part_index = resolve_part_index(label, label_part_indices);
            details.datum_refs = read_ordered_datum_refs(label);
            details.diameter_zone =
                object->GetTypeOfValue() == XCAFDimTolObjects_GeomToleranceTypeValue_Diameter;
            append(pmi_name(label, object), tolerance_kind_name(object->GetType()), value, details);
        }
        labels.Clear();
        tool.GetDatumLabels(labels);
        std::unordered_map<std::string, size_t> datum_counts;
        visit_step_datums(model, [&](const StepDimTol_Datum& datum) {
            ++datum_counts[ascii_text(datum.Identification())];
        });
        std::unordered_set<std::string> imported_ids;
        for (const auto& label : labels) {
            Handle(XCAFDoc_Datum) attribute;
            if (!label.FindAttribute(XCAFDoc_Datum::GetID(), attribute)) continue;
            const auto object = attribute->GetObject();
            auto value = ascii_text(attribute->GetIdentification());
            if (value.empty() && !object.IsNull()) value = ascii_text(object->GetName());
            auto name = ascii_text(attribute->GetName());
            if (name.empty()) name = value;
            if (name.empty()) name = object.IsNull() ? label_name(label) : pmi_name(label, object);
            // Multiple tolerance references can produce one XCAF label per
            // usage for the same STEP datum. Keep distinct STEP datums intact.
            if (!value.empty() && !imported_ids.insert(value).second && datum_counts[value] == 1) continue;
            PmiDetails details;
            if (detailed) details.part_index = resolve_part_index(label, label_part_indices);
            append(name, "datum", value, details);
        }
        // OCCT populates XCAF datum labels when a tolerance references them.
        // Include standalone AP242 datum features directly from the STEP model.
        visit_step_datums(model, [&](const StepDimTol_Datum& datum) {
            const auto value = ascii_text(datum.Identification());
            if (value.empty() || imported_ids.contains(value)) return;
            const auto name = ascii_text(datum.Name());
            append(name.empty() ? value : name, "datum", value);
        });
    }
};

std::string document_json(const TDocStd_Document& doc, const StepData_StepModel& model, bool detailed) {
    const auto shapes = XCAFDoc_DocumentTool::ShapeTool(doc.Main());
    XCAFDoc_DocumentTool::ColorTool(doc.Main());
    const auto dim_tol = XCAFDoc_DocumentTool::DimTolTool(doc.Main());
    NCollection_Sequence<TDF_Label> roots;
    shapes->GetFreeShapes(roots);

    std::ostringstream json;
    json.imbue(std::locale::classic());
    json.exceptions(std::ios::badbit | std::ios::failbit);
    json << std::boolalpha << "{\"assembly_nodes\":[";
    AssemblyWriter assembly{json};
    for (const auto& root : roots) assembly.append(root, std::nullopt, 0);
    json << "],\"pmi_items\":[";
    PmiWriter pmi{json, assembly.label_part_indices, detailed};
    pmi.write(*dim_tol, model);
    json << "],\"stats\":{\"total_shapes\":" << assembly.total
         << ",\"colored_shapes\":" << assembly.colored << ",\"pmi_count\":" << pmi.count << "}}";
    return std::move(json).str();
}

int import_step_xcaf_json_impl(
    const char* step_path, char** out_json, char* err_buf, size_t err_buf_len,
    bool detailed, const char* op_name) {
    const BridgeError last_error(op_name);
    if (out_json) *out_json = nullptr;
    const auto error = [&](int status, std::string_view message) {
        copy_utf8(err_buf, err_buf_len, message);
        return last_error.fail(status, message);
    };
    copy_utf8(err_buf, err_buf_len, "");
    if (!step_path || !*step_path || !out_json) return error(-1, "Missing STEP path or JSON output");

    try {
        std::ifstream input(utf8_path(step_path), std::ios::binary);
        if (!input) return error(-2, "Could not open STEP file");

        std::lock_guard<std::mutex> lock(g_step_io_mutex);
        const QuietExchangeTranslation quiet;
        STEPCAFControl_Reader reader;
        reader.SetColorMode(true);
        reader.SetNameMode(true);
        reader.SetLayerMode(true);
        reader.SetGDTMode(true);
        reader.SetSHUOMode(true);
        if (reader.ReadStream(step_path, input) != IFSelect_RetDone) {
            return error(-2, quiet.format_failure("Could not read STEP file"));
        }

        auto& step = reader.ChangeReader();
        STEPConstruct_ExternRefs external(step.WS());
        external.LoadExternRefs();
        if (external.NbExternRefs() != 0) return error(-3, "External STEP references are not supported");

        // Initialize a transient document without registering it in the application session.
        Handle(TDocStd_Document) doc = new TDocStd_Document("MDTV-XCAF");
        XCAFApp_Application::GetApplication()->InitDocument(doc);
        step.SetSystemLengthUnit(1.0);
        XCAFDoc_DocumentTool::SetLengthUnit(doc, 0.001);
        if (!reader.Transfer(doc)) return error(-3, quiet.format_failure("Could not transfer STEP metadata"));

        const auto json = occt_xcaf::document_json(*doc, *step.StepModel(), detailed);
        auto result = std::make_unique<char[]>(json.size() + 1);
        std::memcpy(result.get(), json.c_str(), json.size() + 1);
        *out_json = result.release();
        return OCCT_OK;
    } catch (const Standard_Failure& failure) {
        const char* message = failure.GetMessageString();
        return error(-3, message && *message ? message : "OCCT STEP metadata import failed");
    } catch (const std::exception& failure) {
        return error(-3, failure.what());
    } catch (...) {
        return error(-3, "STEP metadata import failed");
    }
}

} // namespace occt_xcaf
} // namespace

#endif

extern "C" {

int occt_bridge_import_step_xcaf_json(
    const char* step_path, char** out_json, char* err_buf, size_t err_buf_len) {
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    return occt_xcaf::import_step_xcaf_json_impl(
        step_path, out_json, err_buf, err_buf_len, false, "import_step_xcaf_json");
#else
    const BridgeError last_error("import_step_xcaf_json");
    if (out_json) *out_json = nullptr;
    (void)step_path;
    if (err_buf && err_buf_len) std::snprintf(err_buf, err_buf_len, "OCCT backend not enabled");
    return last_error.fail(-4, "OCCT backend not enabled");
#endif
}

int32_t occt_bridge_import_step_xcaf_detailed_json(
    const char* step_path, char** out_json, char* err_buf, size_t err_cap) {
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    return occt_xcaf::import_step_xcaf_json_impl(
        step_path, out_json, err_buf, err_cap, true, "import_step_xcaf_detailed_json");
#else
    const BridgeError last_error("import_step_xcaf_detailed_json");
    if (out_json) *out_json = nullptr;
    (void)step_path;
    if (err_buf && err_cap) std::snprintf(err_buf, err_cap, "OCCT backend not enabled");
    return last_error.fail(-4, "OCCT backend not enabled");
#endif
}

int occt_bridge_export_step_xcaf_json(
    const char* step_path, const char* spec_json, char* err_buf, size_t err_buf_len) {
    const BridgeError last_error("export_step_xcaf_json");
#if defined(AI_NATIVE_CAD_HAS_OCCT)
    const auto error = [&](int status, std::string_view message) {
        copy_utf8(err_buf, err_buf_len, message);
        return last_error.fail(status, message);
    };
    copy_utf8(err_buf, err_buf_len, "");
    if (!step_path || !*step_path || !spec_json) return error(-1, "Missing STEP path or JSON specification");
    if (!occt_xcaf::is_valid_utf8(step_path)) return error(-1, "STEP export path must be valid UTF-8");

    try {
        const auto spec = occt_xcaf::ExportJson(spec_json).parse();
        const auto path = utf8_path(step_path);
        std::lock_guard<std::mutex> lock(g_step_io_mutex);
        const QuietExchangeTranslation quiet;
        try {
            occt_xcaf::export_document(path, spec);
            return OCCT_OK;
        } catch (const std::invalid_argument& failure) {
            return error(-1, quiet.format_failure(failure.what()));
        } catch (const Standard_Failure& failure) {
            const char* message = failure.GetMessageString();
            return error(-3, quiet.format_failure(
                message && *message ? message : "OCCT STEP metadata export failed"));
        } catch (const std::exception& failure) {
            return error(-3, quiet.format_failure(failure.what()));
        } catch (...) {
            return error(-3, quiet.format_failure("STEP metadata export failed"));
        }
    } catch (const std::invalid_argument& failure) {
        return error(-1, failure.what());
    } catch (const Standard_Failure& failure) {
        const char* message = failure.GetMessageString();
        return error(-3, message && *message ? message : "OCCT STEP metadata export failed");
    } catch (const std::exception& failure) {
        return error(-3, failure.what());
    } catch (...) {
        return error(-3, "STEP metadata export failed");
    }
#else
    (void)step_path;
    (void)spec_json;
    if (err_buf && err_buf_len) std::snprintf(err_buf, err_buf_len, "OCCT backend not enabled");
    return last_error.fail(-4, "OCCT backend not enabled");
#endif
}

void occt_bridge_free_string(char* ptr) {
    delete[] ptr;
}

} // extern "C"
