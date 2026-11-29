#include "occt_topology.h"
#include "occt_canonical.h"

#include <BRepAdaptor_Curve.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <BRep_Tool.hxx>
#include <Geom_Curve.hxx>
#include <Geom_Surface.hxx>
#include <TopExp.hxx>
#include <TopLoc_Location.hxx>
#include <TopTools_IndexedDataMapOfShapeListOfShape.hxx>
#include <TopTools_IndexedMapOfShape.hxx>
#include <TopoDS.hxx>
#include <TopoDS_Edge.hxx>
#include <TopoDS_Face.hxx>
#include <gp_Pnt.hxx>

#include <algorithm>
#include <cmath>
#include <limits>
#include <memory>
#include <stdexcept>
#include <vector>

namespace occt_topology {
namespace {
struct Storage {
    std::vector<int32_t> surface_kinds;
    std::vector<OcctTopologyEdge> edges;
    std::vector<OcctTopologyUse> uses;
};

int32_t surface_kind(const TopoDS_Face& face) {
    return occt_canonical::surface_kind(face);
}

int32_t curve_kind(const TopoDS_Edge& edge) {
    TopLoc_Location location;
    double first, last;
    // Degenerate or pcurve-only edges may have no standalone 3D curve.
    if (BRep_Tool::Curve(edge, location, first, last).IsNull()) return 4;
    switch (BRepAdaptor_Curve(edge).GetType()) {
        case GeomAbs_Line: return 0;
        case GeomAbs_Circle: return 1;
        case GeomAbs_Ellipse: return 2;
        case GeomAbs_BSplineCurve: return 3;
        default: return 4;
    }
}

bool sample_edge_geometry(
    const TopoDS_Edge& edge, double start_mm[3], double mid_mm[3], double end_mm[3]) {
    for (int k = 0; k < 3; ++k) {
        start_mm[k] = 0.0;
        mid_mm[k] = 0.0;
        end_mm[k] = 0.0;
    }
    if (BRep_Tool::Degenerated(edge)) return false;
    try {
        const BRepAdaptor_Curve curve(edge);
        const double first = curve.FirstParameter();
        const double last = curve.LastParameter();
        if (!std::isfinite(first) || !std::isfinite(last)) return false;
        const double mid_u = 0.5 * (first + last);
        const gp_Pnt p0 = curve.Value(first);
        const gp_Pnt pm = curve.Value(mid_u);
        const gp_Pnt p1 = curve.Value(last);
        const double s[3] = {p0.X(), p0.Y(), p0.Z()};
        const double m[3] = {pm.X(), pm.Y(), pm.Z()};
        const double e[3] = {p1.X(), p1.Y(), p1.Z()};
        for (int k = 0; k < 3; ++k) {
            if (!std::isfinite(s[k]) || !std::isfinite(m[k]) || !std::isfinite(e[k])) {
                return false;
            }
            start_mm[k] = s[k];
            mid_mm[k] = m[k];
            end_mm[k] = e[k];
        }
        return true;
    } catch (...) {
        return false;
    }
}
}

void extract(const TopoDS_Shape& shape, OcctTopologyResult& out) {
    auto data = std::make_unique<Storage>();
    TopTools_IndexedMapOfShape faces, edges;
    // The mesh path maps faces in the same order on its topology-preserving copy.
    TopExp::MapShapes(shape, TopAbs_FACE, faces);
    TopExp::MapShapes(shape, TopAbs_EDGE, edges);
    TopTools_IndexedDataMapOfShapeListOfShape ancestors;
    // Deduplicate differently oriented uses of the same face, e.g. at seams.
    TopExp::MapShapesAndUniqueAncestors(shape, TopAbs_EDGE, TopAbs_FACE, ancestors);
    data->surface_kinds.reserve(faces.Extent());
    data->edges.reserve(edges.Extent());
    for (int i = 1; i <= faces.Extent(); ++i) {
        data->surface_kinds.push_back(surface_kind(TopoDS::Face(faces(i))));
    }
    for (int i = 1; i <= edges.Extent(); ++i) {
        const auto edge = TopoDS::Edge(edges(i));
        const auto offset = static_cast<uint32_t>(data->uses.size());
        const int ancestor_index = ancestors.FindIndex(edge);
        if (ancestor_index != 0) {
            for (const auto& ancestor : ancestors.FindFromIndex(ancestor_index)) {
                const int face_index = faces.FindIndex(ancestor);
                if (face_index == 0) throw std::logic_error("Unknown incident face");
                if (data->uses.size() == std::numeric_limits<uint32_t>::max()) {
                    throw std::overflow_error("Too many edge-face incidences");
                }
                data->uses.push_back({static_cast<uint32_t>(face_index - 1),
                    BRep_Tool::IsClosed(edge, TopoDS::Face(ancestor)) ? 1 : 0});
            }
            std::sort(data->uses.begin() + offset, data->uses.end(),
                [](const auto& a, const auto& b) { return a.face_index < b.face_index; });
        }
        const auto count = static_cast<uint32_t>(data->uses.size()) - offset;
        OcctTopologyEdge entry{
            curve_kind(edge), BRep_Tool::Degenerated(edge) ? 1 : 0, offset, count, 0, 0, {}, {}, {}};
        entry.has_geometry =
            sample_edge_geometry(edge, entry.start_mm, entry.mid_mm, entry.end_mm) ? 1 : 0;
        data->edges.push_back(entry);
    }
    out = {data->surface_kinds.data(), data->edges.data(), data->uses.data(),
        static_cast<uint32_t>(data->surface_kinds.size()), static_cast<uint32_t>(data->edges.size()),
        static_cast<uint32_t>(data->uses.size()), data.get()};
    data.release();
}

void release(OcctTopologyResult& result) {
    delete static_cast<Storage*>(result.storage);
    result = {};
}
}
