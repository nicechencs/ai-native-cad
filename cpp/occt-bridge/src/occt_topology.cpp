#include "occt_topology.h"
#include "occt_canonical.h"

#include <BRepAdaptor_Curve.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <BRepBndLib.hxx>
#include <BRepGProp.hxx>
#include <BRep_Tool.hxx>
#include <Bnd_Box.hxx>
#include <Geom_Curve.hxx>
#include <Geom_Surface.hxx>
#include <GProp_GProps.hxx>
#include <Precision.hxx>
#include <TopExp.hxx>
#include <TopExp_Explorer.hxx>
#include <TopLoc_Location.hxx>
#include <TopTools_IndexedDataMapOfShapeListOfShape.hxx>
#include <TopTools_IndexedMapOfShape.hxx>
#include <TopoDS.hxx>
#include <TopoDS_Edge.hxx>
#include <TopoDS_Face.hxx>
#include <TopoDS_Vertex.hxx>
#include <gp_Ax3.hxx>
#include <gp_Dir.hxx>
#include <gp_Pnt.hxx>
#include <gp_Trsf.hxx>
#include <gp_XYZ.hxx>

#include <algorithm>
#include <cmath>
#include <limits>
#include <memory>
#include <numeric>
#include <optional>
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

bool finite(const gp_XYZ& xyz) {
    return std::isfinite(xyz.X()) && std::isfinite(xyz.Y()) && std::isfinite(xyz.Z());
}

std::optional<double> bounded_axis_parameter(const TopoDS_Face& face, const BRepAdaptor_Surface& surface,
                                              const gp_XYZ& location, const gp_XYZ& direction) {
    // Bound the trimmed geometry along the axis, including extrema between seam vertices.
    gp_Trsf to_axis;
    to_axis.SetTransformation(gp_Ax3(gp_Pnt(location), gp_Dir(direction)));
    Bnd_Box axis_bounds;
    BRepBndLib::AddOptimal(face.Moved(TopLoc_Location(to_axis)), axis_bounds,
                           Standard_False, Standard_False);
    if (!axis_bounds.IsVoid()) {
        if (axis_bounds.IsOpenZmin() || axis_bounds.IsOpenZmax()) return std::nullopt;
        const double lo = axis_bounds.CornerMin().Z();
        const double hi = axis_bounds.CornerMax().Z();
        if (!std::isfinite(lo) || !std::isfinite(hi)) return std::nullopt;
        return std::midpoint(lo, hi);
    }

    double t_min = std::numeric_limits<double>::infinity();
    double t_max = -t_min;
    const auto include = [&](const gp_Pnt& p) {
        const double t = (p.XYZ() - location).Dot(direction);
        if (!std::isfinite(t)) return;
        t_min = std::min(t_min, t);
        t_max = std::max(t_max, t);
    };
    for (TopExp_Explorer vertex(face, TopAbs_VERTEX); vertex.More(); vertex.Next()) {
        include(BRep_Tool::Pnt(TopoDS::Vertex(vertex.Current())));
    }
    if (t_min > t_max) {
        // The axial coordinate of a cylinder or cone is independent of U.
        const double u = surface.FirstUParameter();
        const double v_first = surface.FirstVParameter();
        const double v_last = surface.LastVParameter();
        const auto bounded = [](double p) { return std::isfinite(p) && !Precision::IsInfinite(p); };
        if (bounded(u) && bounded(v_first) && bounded(v_last)) {
            include(surface.Value(u, v_first));
            include(surface.Value(u, v_last));
        }
    }
    if (t_min <= t_max) return std::midpoint(t_min, t_max);
    return std::nullopt;
}
} // namespace

void describe_face(const TopoDS_Face& face, const BRepAdaptor_Surface& surface, OcctFaceDescriptor& out) {
    GProp_GProps props;
    BRepGProp::SurfaceProperties(face, props);
    const double area = props.Mass();
    out.area_mm2 = std::isfinite(area) && area > 0.0 ? area : 0.0;

    const auto canon = occt_canonical::classify_face(face, surface);
    out.surface_kind = canon.surface_kind;
    const auto& axis = canon.normal_or_axis;
    const gp_XYZ direction(axis[0], axis[1], axis[2]);
    const bool has_axis = canon.has_axis && finite(direction);
    if (has_axis) occt_canonical::copy_xyz_canonical(direction, out.normal_or_axis);

    double radius = canon.radius_mm;
    const auto& origin = canon.origin_or_center;
    gp_XYZ center(origin[0], origin[1], origin[2]);
    if (canon.has_origin && finite(center)) {
        const auto kind = surface.GetType();
        if (has_axis && (kind == GeomAbs_Cylinder || kind == GeomAbs_Cone)) {
            if (const auto t = bounded_axis_parameter(face, surface, center, direction)) {
                const gp_XYZ mid = center + *t * direction;
                if (finite(mid)) {
                    center = mid;
                    if (kind == GeomAbs_Cone) {
                        const auto cone = surface.Cone();
                        radius = std::abs(cone.RefRadius() + *t * std::tan(cone.SemiAngle()));
                    }
                }
            }
        }
    } else {
        center = props.CentreOfMass().XYZ();
        if (!finite(center)) {
            Bnd_Box bounds;
            BRepBndLib::Add(face, bounds);
            if (!bounds.IsVoid() && !bounds.IsOpen()) {
                const gp_Pnt lo = bounds.CornerMin();
                const gp_Pnt hi = bounds.CornerMax();
                center.SetCoord(std::midpoint(lo.X(), hi.X()), std::midpoint(lo.Y(), hi.Y()),
                                std::midpoint(lo.Z(), hi.Z()));
            }
        }
    }
    if (finite(center)) occt_canonical::copy_xyz_canonical(center, out.origin_or_center);
    out.radius_mm = std::isfinite(radius) && radius > 0.0 ? radius : 0.0;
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
