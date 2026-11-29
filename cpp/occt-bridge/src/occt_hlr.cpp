#include "occt_hlr.h"

#include <BRepAdaptor_Curve.hxx>
#include <BRepAlgoAPI_Common.hxx>
#include <BRepBndLib.hxx>
#include <BRepBuilderAPI_MakeFace.hxx>
#include <BRepLib.hxx>
#include <BRepPrimAPI_MakeHalfSpace.hxx>
#include <BRepTools.hxx>
#include <BRepTools_WireExplorer.hxx>
#include <BRep_Builder.hxx>
#include <BRep_Tool.hxx>
#include <Bnd_Box.hxx>
#include <GCPnts_QuasiUniformDeflection.hxx>
#include <HLRAlgo_Projector.hxx>
#include <HLRBRep_Algo.hxx>
#include <HLRBRep_HLRToShape.hxx>
#include <NCollection_List.hxx>
#include <Precision.hxx>
#include <TopExp_Explorer.hxx>
#include <TopLoc_Location.hxx>
#include <TopoDS.hxx>
#include <TopoDS_Compound.hxx>
#include <TopoDS_Edge.hxx>
#include <TopoDS_Face.hxx>
#include <TopoDS_Wire.hxx>
#include <gp_Ax2.hxx>
#include <gp_Ax3.hxx>
#include <gp_Pln.hxx>

#include <algorithm>
#include <cmath>
#include <numeric>
#include <limits>
#include <memory>
#include <stdexcept>
#include <vector>

namespace {
struct HlrStorage {
    std::vector<OcctHlrPoint> points;
    std::vector<OcctHlrPolyline> polylines;
};

struct SectionStorage {
    HlrStorage hlr;
    std::vector<OcctHlrPoint> hatch_points;
    std::vector<OcctSectionLoop> hatch_loops;
};

bool unit_vector(const double* input, double (&unit)[3]) {
    if (!input) return false;
    const double length = std::hypot(input[0], input[1], input[2]);
    if (!std::isfinite(length) || length <= 0.0) return false;
    for (int i = 0; i < 3; ++i) unit[i] = input[i] / length;
    return true;
}

bool same_point(const OcctHlrPoint& a, const OcctHlrPoint& b) {
    return std::hypot(a.x - b.x, a.y - b.y) <= Precision::Confusion();
}

void append_point(std::vector<OcctHlrPoint>& points, size_t offset, const OcctHlrPoint& point) {
    if (!std::isfinite(point.x) || !std::isfinite(point.y)) {
        throw std::runtime_error("non-finite projected point");
    }
    if (points.size() > offset && same_point(points.back(), point)) return;
    if (points.size() == std::numeric_limits<uint32_t>::max()) {
        throw std::length_error("too many projected points");
    }
    points.push_back(point);
}

template <typename Append>
void sample_edge(const TopoDS_Edge& edge, bool reverse, double deflection, const Append& append) {
    if (!BRepLib::BuildCurve3d(edge)) throw std::runtime_error("missing edge curve");
    const BRepAdaptor_Curve curve(edge);
    if (curve.GetType() == GeomAbs_Line) {
        append(curve.Value(reverse ? curve.LastParameter() : curve.FirstParameter()));
        append(curve.Value(reverse ? curve.FirstParameter() : curve.LastParameter()));
    } else {
        GCPnts_QuasiUniformDeflection samples(curve, deflection, GeomAbs_C0);
        if (!samples.IsDone()) throw std::runtime_error("could not sample edge curve");
        const int count = samples.NbPoints();
        for (int i = 0; i < count; ++i) append(samples.Value(reverse ? count - i : i + 1));
    }
}

void append_edges(const TopoDS_Shape& edges, bool hidden, double deflection, HlrStorage& result) {
    if (edges.IsNull()) return;
    for (TopExp_Explorer ex(edges, TopAbs_EDGE); ex.More(); ex.Next()) {
        const size_t offset = result.points.size();
        sample_edge(TopoDS::Edge(ex.Current()), false, deflection, [&](const gp_Pnt& p) {
            append_point(result.points, offset, {p.X(), p.Y()});
        });
        const auto count = result.points.size() - offset;
        if (count < 2) {
            result.points.resize(offset);
            continue;
        }
        result.polylines.push_back({static_cast<uint32_t>(offset), static_cast<uint32_t>(count), hidden});
    }
}

void project_hlr(const TopoDS_Shape& shape, const gp_Ax2& view, double deflection, HlrStorage& result) {
    Handle(HLRBRep_Algo) algo = new HLRBRep_Algo();
    algo->Projector(HLRAlgo_Projector(view));
    // Run visibility on the B-Rep, never its stored tessellation. Curves are
    // sampled only after visibility has split them into visible/hidden intervals.
    algo->Add(shape, 0);
    algo->Update();
    algo->Hide();
    HLRBRep_HLRToShape lines(algo);
    // Sharp and silhouette lines only; exclude seams and surface isoparameters.
    append_edges(lines.VCompound(), false, deflection, result);
    append_edges(lines.OutLineVCompound(), false, deflection, result);
    append_edges(lines.HCompound(), true, deflection, result);
    append_edges(lines.OutLineHCompound(), true, deflection, result);
}

TopoDS_Shape common(const TopoDS_Shape& body, const TopoDS_Shape& tool) {
    NCollection_List<TopoDS_Shape> arguments, tools;
    arguments.Append(body);
    tools.Append(tool);
    BRepAlgoAPI_Common intersection;
    intersection.SetArguments(arguments);
    intersection.SetTools(tools);
    intersection.SetUseOBB(Standard_True);
    intersection.SetNonDestructive(Standard_True);
    intersection.Build();
    if (!intersection.IsDone() || intersection.HasErrors()) {
        throw std::runtime_error("section intersection failed");
    }
    return intersection.Shape();
}

void append_loop(const TopoDS_Wire& wire, const TopoDS_Face& face, int32_t body_index,
                 bool is_hole, const gp_Ax2& view, double deflection, SectionStorage& result) {
    const size_t offset = result.hatch_points.size();
    const gp_Vec x(view.XDirection()), y(view.YDirection());
    for (BRepTools_WireExplorer ex(wire, face); ex.More(); ex.Next()) {
        const auto& edge = ex.Current();
        if (BRep_Tool::Degenerated(edge)) continue;
        sample_edge(edge, ex.Orientation() == TopAbs_REVERSED, deflection, [&](const gp_Pnt& p) {
            const gp_Vec delta(view.Location(), p);
            append_point(result.hatch_points, offset, {delta.Dot(x), delta.Dot(y)});
        });
    }
    auto& points = result.hatch_points;
    if (points.size() > offset + 1 && same_point(points[offset], points.back())) points.pop_back();
    const size_t count = points.size() - offset;
    if (count < 3) {
        points.resize(offset);
        return;
    }
    result.hatch_loops.push_back(
        {static_cast<uint32_t>(offset), static_cast<uint32_t>(count), body_index, is_hole});
}

void append_section_faces(const TopoDS_Shape& section, int32_t body_index,
                          const gp_Ax2& view, double deflection, SectionStorage& result) {
    for (TopExp_Explorer faces(section, TopAbs_FACE); faces.More(); faces.Next()) {
        const auto& face = TopoDS::Face(faces.Current());
        const auto outer = BRepTools::OuterWire(face);
        if (outer.IsNull()) continue;
        append_loop(outer, face, body_index, false, view, deflection, result);
        for (TopExp_Explorer wires(face, TopAbs_WIRE); wires.More(); wires.Next()) {
            const auto& wire = TopoDS::Wire(wires.Current());
            if (!wire.IsSame(outer)) append_loop(wire, face, body_index, true, view, deflection, result);
        }
    }
}

bool section_axis(const double* axis) {
    return axis && std::abs(std::hypot(axis[0], axis[1], axis[2]) - 1.0) <= Precision::Angular();
}
}

int32_t occt_hlr::compute(const TopoDS_Shape& shape, const double toward_eye[3], const double view_x[3],
                          double deflection_mm, OcctHlrResult& out) {
    double eye[3], x[3];
    if (!unit_vector(toward_eye, eye) || !unit_vector(view_x, x) ||
        !std::isfinite(deflection_mm) || deflection_mm < Precision::Confusion()) return -1;
    const gp_Dir z_dir(eye[0], eye[1], eye[2]);
    const gp_Dir x_dir(x[0], x[1], x[2]);
    if (std::abs(z_dir.Dot(x_dir)) > 1.0 - Precision::Angular()) return -1;

    auto storage = std::make_unique<HlrStorage>();
    project_hlr(shape, gp_Ax2(gp_Pnt(0.0, 0.0, 0.0), z_dir, x_dir), deflection_mm, *storage);
    out.points = storage->points.data();
    out.polylines = storage->polylines.data();
    out.point_count = static_cast<uint32_t>(storage->points.size());
    out.polyline_count = static_cast<uint32_t>(storage->polylines.size());
    out.storage = storage.release();
    return OCCT_OK;
}

void occt_hlr::release(OcctHlrResult& out) {
    delete static_cast<HlrStorage*>(out.storage);
    out = {};
}

int32_t occt_hlr::compute_section(const TopoDS_Shape& shape, const double plane_origin_mm[3],
                                  const double plane_normal[3], const double view_x[3],
                                  double deflection_mm, bool section_only, OcctSectionHlrResult& out) {
    if (!plane_origin_mm || !std::all_of(plane_origin_mm, plane_origin_mm + 3,
                                        [](double value) { return std::isfinite(value); }) ||
        !section_axis(plane_normal) || !section_axis(view_x) ||
        !std::isfinite(deflection_mm) || deflection_mm < Precision::Confusion()) return -1;
    const gp_Pnt origin(plane_origin_mm[0], plane_origin_mm[1], plane_origin_mm[2]);
    const gp_Dir z_dir(plane_normal[0], plane_normal[1], plane_normal[2]);
    const gp_Dir x_dir(view_x[0], view_x[1], view_x[2]);
    if (std::abs(z_dir.Dot(x_dir)) > Precision::Angular()) return -1;
    const gp_Ax2 view(origin, z_dir, x_dir);

    TopExp_Explorer bodies(shape, TopAbs_SOLID);
    if (!bodies.More()) return OCCT_OK;
    Bnd_Box bounds;
    BRepBndLib::AddOptimal(shape, bounds, Standard_False, Standard_False);
    double x0, y0, z0, x1, y1, z1;
    bounds.Get(x0, y0, z0, x1, y1, z1);
    const double diagonal = std::hypot(x1 - x0, y1 - y0, z1 - z0);
    const double bound = std::max(1000.0, 2.5 * diagonal);
    if (!std::isfinite(bound)) throw std::runtime_error("non-finite section bounds");
    gp_Pln plane(origin, z_dir);
    // Center the finite tool on the geometry in the same plane. The view still
    // uses the caller's origin, which can be arbitrarily far along the plane.
    const gp_Pnt center(std::midpoint(x0, x1), std::midpoint(y0, y1), std::midpoint(z0, z1));
    const gp_Vec normal(z_dir);
    const gp_Vec to_center(origin, center);
    plane.Translate(to_center - normal * to_center.Dot(normal));
    const TopoDS_Face cut_face = BRepBuilderAPI_MakeFace(plane, -bound, bound, -bound, bound).Face();

    TopoDS_Solid kept_half;
    TopoDS_Compound clipped;
    BRep_Builder builder;
    if (!section_only) {
        kept_half = BRepPrimAPI_MakeHalfSpace(
            cut_face, origin.Translated(-normal * std::max(1.0, diagonal * 0.1))).Solid();
        builder.MakeCompound(clipped);
    }
    gp_Trsf world_to_view;
    world_to_view.SetTransformation(gp_Ax3(view));
    const TopLoc_Location in_view(world_to_view);
    auto storage = std::make_unique<SectionStorage>();
    bool has_clipped_solids = false;
    for (int64_t index = 0; bodies.More(); bodies.Next(), ++index) {
        if (index > std::numeric_limits<int32_t>::max()) throw std::length_error("too many section bodies");
        const auto& body = bodies.Current();
        Bnd_Box local_bounds;
        BRepBndLib::AddOptimal(body.Moved(in_view, Standard_False), local_bounds, Standard_False, Standard_False);
        const double rear = local_bounds.CornerMin().Z();
        const double front = local_bounds.CornerMax().Z();
        const double tolerance = Precision::Confusion();
        if (rear <= tolerance && front >= -tolerance) {
            append_section_faces(common(body, cut_face), static_cast<int32_t>(index),
                                 view, deflection_mm, *storage);
        }
        if (section_only || rear >= -tolerance) continue;
        if (front <= tolerance) {
            builder.Add(clipped, body);
            has_clipped_solids = true;
        } else {
            const auto kept = common(body, kept_half);
            for (TopExp_Explorer solids(kept, TopAbs_SOLID); solids.More(); solids.Next()) {
                builder.Add(clipped, solids.Current());
                has_clipped_solids = true;
            }
        }
    }
    if (has_clipped_solids) project_hlr(clipped, view, deflection_mm, storage->hlr);
    out.hlr_points = storage->hlr.points.data();
    out.hlr_polylines = storage->hlr.polylines.data();
    out.hlr_point_count = static_cast<uint32_t>(storage->hlr.points.size());
    out.hlr_polyline_count = static_cast<uint32_t>(storage->hlr.polylines.size());
    out.hatch_points = storage->hatch_points.data();
    out.hatch_loops = storage->hatch_loops.data();
    out.hatch_point_count = static_cast<uint32_t>(storage->hatch_points.size());
    out.hatch_loop_count = static_cast<uint32_t>(storage->hatch_loops.size());
    out.storage = storage.release();
    return OCCT_OK;
}

void occt_hlr::release_section(OcctSectionHlrResult& out) {
    delete static_cast<SectionStorage*>(out.storage);
    out = {};
}
