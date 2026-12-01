#include "occt_bridge.h"

#if defined(AI_NATIVE_CAD_HAS_OCCT)

#include "occt_freeform.h"
#include "occt_profile_wire.h"

#include <BRepAdaptor_Curve.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <BRepAlgoAPI_Cut.hxx>
#include <BRepBuilderAPI_MakeEdge.hxx>
#include <BRepBuilderAPI_MakeFace.hxx>
#include <BRepBuilderAPI_MakePolygon.hxx>
#include <BRepBuilderAPI_MakeSolid.hxx>
#include <BRepBuilderAPI_MakeWire.hxx>
#include <BRepBuilderAPI_Sewing.hxx>
#include <BRepBuilderAPI_TransitionMode.hxx>
#include <BRepFilletAPI_MakeFillet.hxx>
#include <BRepGProp.hxx>
#include <BRepLib.hxx>
#include <BRepOffsetAPI_DraftAngle.hxx>
#include <BRepOffsetAPI_MakePipeShell.hxx>
#include <BRepOffsetAPI_ThruSections.hxx>
#include <BRepPrimAPI_MakePrism.hxx>
#include <BRepPrimAPI_MakeRevol.hxx>
#include <BRep_Tool.hxx>
#include <Bnd_Box.hxx>
#include <GCE2d_MakeSegment.hxx>
#include <GeomAPI_Interpolate.hxx>
#include <GeomAPI_PointsToBSplineSurface.hxx>
#include <Geom_BSplineCurve.hxx>
#include <Geom_BSplineSurface.hxx>
#include <Geom_CylindricalSurface.hxx>
#include <GProp_GProps.hxx>
#include <NCollection_Array1.hxx>
#include <NCollection_Array2.hxx>
#include <NCollection_HArray1.hxx>
#include <NCollection_IndexedDataMap.hxx>
#include <NCollection_IndexedMap.hxx>
#include <NCollection_List.hxx>
#include <Precision.hxx>
#include <ShapeFix_Face.hxx>
#include <ShapeFix_Shape.hxx>
#include <TopExp.hxx>
#include <TopExp_Explorer.hxx>
#include <TopLoc_Location.hxx>
#include <TopTools_ShapeMapHasher.hxx>
#include <TopoDS.hxx>
#include <TopoDS_Edge.hxx>
#include <TopoDS_Vertex.hxx>
#include <TopoDS_Wire.hxx>
#include <gp_Ax1.hxx>
#include <gp_Ax2.hxx>
#include <gp_Ax3.hxx>
#include <gp_Dir.hxx>
#include <gp_Pln.hxx>
#include <gp_Pnt.hxx>
#include <gp_Pnt2d.hxx>
#include <gp_Trsf.hxx>
#include <gp_Vec.hxx>
#include <gp_XYZ.hxx>

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <limits>
#include <numbers>
#include <numeric>
#include <optional>
#include <vector>

namespace {
namespace occt_freeform {

constexpr std::size_t max_xyz_points =
    std::numeric_limits<std::ptrdiff_t>::max() / sizeof(double) / 3;

bool finite_xyz(const double* xyz) {
    return xyz && std::isfinite(xyz[0]) && std::isfinite(xyz[1]) && std::isfinite(xyz[2]);
}

gp_Pnt point_from_xyz(const double* xyz) {
    return gp_Pnt(xyz[0], xyz[1], xyz[2]);
}

TopoDS_Wire make_section_wire(const double* xyz, int32_t count) {
    if (!finite_xyz(xyz)) {
        return {};
    }
    const gp_Pnt first = point_from_xyz(xyz);
    gp_Pnt previous = first;
    BRepBuilderAPI_MakePolygon polygon;
    polygon.Add(first);
    for (int32_t i = 1; i < count; ++i) {
        const double* coordinates = xyz + 3 * static_cast<std::size_t>(i);
        if (!finite_xyz(coordinates)) {
            return {};
        }
        const gp_Pnt point = point_from_xyz(coordinates);
        if (point.IsEqual(first, Precision::Confusion())) {
            // Accept an explicitly repeated closing point after three vertices.
            if (i == count - 1 && i >= 3) {
                break;
            }
            return {};
        }
        if (point.IsEqual(previous, Precision::Confusion())) {
            return {};
        }
        polygon.Add(point);
        previous = point;
    }
    polygon.Close();
    return polygon.IsDone() ? polygon.Wire() : TopoDS_Wire{};
}

constexpr int32_t max_profile_items = 1 << 20;

std::optional<gp_Dir> profile_direction(const double* xyz) {
    if (!finite_xyz(xyz)) return std::nullopt;
    // Scale first so both very small and very large direction vectors normalize safely.
    const double scale = std::max({std::abs(xyz[0]), std::abs(xyz[1]), std::abs(xyz[2])});
    if (scale == 0.0) return std::nullopt;
    return gp_Dir(xyz[0] / scale, xyz[1] / scale, xyz[2] / scale);
}

std::optional<gp_Ax3> profile_axes(const OcctProfileFrame3D& frame) {
    if (!finite_xyz(frame.origin)) return std::nullopt;
    const auto normal = profile_direction(frame.normal);
    const auto x = profile_direction(frame.x_dir);
    if (!normal || !x || normal->IsParallel(*x, Precision::Angular())) return std::nullopt;
    return gp_Ax3(point_from_xyz(frame.origin), *normal, *x);
}

bool valid_profile_count(int32_t count) {
    return count > 0 && count <= max_profile_items;
}

struct ProfileSection {
    TopoDS_Wire wire;
    TopoDS_Face face;
    gp_Ax2 frame;
};

std::optional<ProfileSection> make_profile_section(
    const BridgeError& error, const OcctProfileFrame3D& frame, const OcctProfileSegment2D* segments,
    int32_t count, const OcctProfileAuxBuffer* aux = nullptr) {
    const auto axes = profile_axes(frame);
    if (!axes) {
        error.no_handle(-1, "Invalid profile frame");
        return std::nullopt;
    }
    const gp_Ax3 local;
    const gp_Pln local_pln(local);
    const auto wire = occt_profile_wire::make_wire(error, local_pln, segments, count, aux);
    if (wire.IsNull()) return std::nullopt;
    BRepBuilderAPI_MakeFace face(local_pln, wire, Standard_True);
    if (!face.IsDone() || !BRepCheck_Analyzer(face.Face()).IsValid()) {
        error.no_handle(-1, "Invalid closed profile face");
        return std::nullopt;
    }

    // Build the exact curves in local coordinates and locate them in 3D.
    gp_Trsf transform;
    transform.SetDisplacement(local, *axes);
    const TopLoc_Location location(transform);
    return ProfileSection{
        TopoDS::Wire(wire.Moved(location)),
        TopoDS::Face(face.Face().Moved(location)),
        axes->Ax2(),
    };
}

struct ProfileLoopsSection {
    TopoDS_Wire outer_wire;
    std::vector<TopoDS_Wire> hole_solid_wires;
    gp_Ax2 frame;
};

std::optional<ProfileLoopsSection> make_profile_loops_section(
    const BridgeError& error,
    const OcctProfileFrame3D& frame,
    const OcctProfileSegment2D* segments,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    const OcctProfileAuxBuffer* aux) {
    const auto axes = profile_axes(frame);
    if (!axes) {
        error.no_handle(-1, "Invalid profile frame");
        return std::nullopt;
    }
    if (!segments || !loop_segment_counts || !loop_is_outer || loop_count <= 0 ||
        loop_count > max_profile_items) {
        error.no_handle(-1, "Profile requires positive bounded loop count and non-null buffers");
        return std::nullopt;
    }

    int32_t outer_count = 0;
    for (int32_t l = 0; l < loop_count; ++l) {
        if (loop_segment_counts[l] <= 0) {
            error.no_handle(-1, "Each profile loop must contain at least one segment");
            return std::nullopt;
        }
        if (loop_is_outer[l] != 0) ++outer_count;
    }
    if (outer_count != 1) {
        error.no_handle(-1, "Multi-loop sweep/loft requires exactly one outer loop per section");
        return std::nullopt;
    }

    const gp_Ax3 local;
    const gp_Pln local_pln(local);

    std::optional<occt_profile_wire::BuiltProfileLoop> outer_loop;
    std::vector<occt_profile_wire::BuiltProfileLoop> hole_loops;
    int32_t cursor = 0;
    for (int32_t l = 0; l < loop_count; ++l) {
        const int32_t seg_count = loop_segment_counts[l];
        const bool is_outer = (loop_is_outer[l] != 0);
        occt_profile_wire::BuiltProfileLoop built{};
        if (!occt_profile_wire::build_profile_loop_2d(
                error, local_pln, segments + cursor, seg_count, aux, is_outer, &built)) {
            return std::nullopt;
        }
        cursor += seg_count;
        if (is_outer) {
            outer_loop = std::move(built);
        } else {
            hole_loops.push_back(std::move(built));
        }
    }

    if (!outer_loop) {
        error.no_handle(-1, "Profile requires an outer loop");
        return std::nullopt;
    }

    BRepBuilderAPI_MakeFace face_maker(local_pln, outer_loop->wire, Standard_True);
    if (!face_maker.IsDone()) {
        error.no_handle(-1, "Invalid outer profile boundary");
        return std::nullopt;
    }
    for (const auto& hole : hole_loops) {
        if (outer_loop->abs_area <= hole.abs_area ||
            !occt_profile_wire::point_in_polygon_2d(hole.probe, outer_loop->poly)) {
            error.no_handle(-1, "Profile inner hole loop must lie strictly inside the outer loop");
            return std::nullopt;
        }
        face_maker.Add(hole.wire);
        if (!face_maker.IsDone()) {
            error.no_handle(-1, "Invalid inner hole boundary on profile face");
            return std::nullopt;
        }
    }
    ShapeFix_Face fix(face_maker.Face());
    fix.Perform();
    const TopoDS_Face fixed_face = fix.Face();
    if (fixed_face.IsNull() || !BRepCheck_Analyzer(fixed_face).IsValid()) {
        error.no_handle(-1, "Multi-loop profile face failed B-Rep validity check");
        return std::nullopt;
    }

    gp_Trsf transform;
    transform.SetDisplacement(local, *axes);
    const TopLoc_Location location(transform);

    ProfileLoopsSection result{};
    result.outer_wire = TopoDS::Wire(outer_loop->solid_wire.Moved(location));
    result.hole_solid_wires.reserve(hole_loops.size());
    for (const auto& hole : hole_loops) {
        result.hole_solid_wires.push_back(TopoDS::Wire(hole.solid_wire.Moved(location)));
    }
    result.frame = axes->Ax2();
    return result;
}

std::optional<std::vector<gp_XYZ>> centered_hole_centroids(const ProfileLoopsSection& section) {
    const gp_Pln plane(gp_Ax3(section.frame));
    std::vector<gp_XYZ> centers;
    centers.reserve(section.hole_solid_wires.size());
    Bnd_Box bounds;
    for (const auto& wire : section.hole_solid_wires) {
        BRepBuilderAPI_MakeFace cap(plane, wire, Standard_True);
        if (!cap.IsDone()) return std::nullopt;
        GProp_GProps props(section.frame.Location());
        BRepGProp::SurfaceProperties(cap.Face(), props, 1.0e-10);
        const gp_Pnt center = props.CentreOfMass();
        if (!(props.Mass() > 0.0) || !std::isfinite(props.Mass()) ||
            !std::isfinite(center.X()) || !std::isfinite(center.Y()) || !std::isfinite(center.Z())) {
            return std::nullopt;
        }
        centers.push_back(center.XYZ());
        bounds.Add(center);
    }

    // Independent translations of the two point sets add the same constant to
    // every complete assignment. Center them to remove the common loft travel.
    const gp_Pnt lo = bounds.CornerMin();
    const gp_Pnt hi = bounds.CornerMax();
    const gp_XYZ midpoint(std::midpoint(lo.X(), hi.X()), std::midpoint(lo.Y(), hi.Y()),
                          std::midpoint(lo.Z(), hi.Z()));
    for (auto& center : centers) center -= midpoint;
    return centers;
}

template <typename ReducedCost>
bool has_near_tied_assignment(std::size_t count, ReducedCost reduced_cost) {
    constexpr double tolerance = 1.0e-5; // Costs use the squared section centroid scale.
    constexpr double infinity = std::numeric_limits<double>::infinity();
    std::vector<double> distance(count);
    std::vector<bool> settled(count);

    // An alternative assignment is a set of cycles exchanging matched columns.
    // Reduced costs are nonnegative, so the cheapest alternative is a single
    // cheapest cycle. Search for it with bounded Dijkstra from each cycle's first row.
    for (std::size_t start = 0; start + 1 < count; ++start) {
        std::fill(distance.begin() + start, distance.end(), infinity);
        std::fill(settled.begin() + start, settled.end(), false);
        distance[start] = 0.0;
        while (true) {
            std::size_t row = count;
            double best = infinity;
            for (std::size_t i = start; i < count; ++i) {
                if (!settled[i] && distance[i] < best) {
                    row = i;
                    best = distance[i];
                }
            }
            if (best > tolerance) break;
            if (row != start && best + reduced_cost(row, start) <= tolerance) return true;
            settled[row] = true;
            for (std::size_t next = start + 1; next < count; ++next) {
                if (!settled[next]) {
                    distance[next] = std::min(distance[next], best + reduced_cost(row, next));
                }
            }
        }
    }
    return false;
}

std::optional<std::vector<std::size_t>> match_holes(
    const BridgeError& error, const std::vector<gp_XYZ>& from, const std::vector<gp_XYZ>& to) {
    const std::size_t count = from.size();
    double scale = 0.0;
    for (const auto* centers : {&from, &to}) {
        for (const auto& p : *centers) {
            scale = std::max({scale, std::abs(p.X()), std::abs(p.Y()), std::abs(p.Z())});
        }
    }
    const auto ambiguous = [&]() -> std::nullopt_t {
        error.no_handle(-1, "Ambiguous inner hole matching between consecutive loft sections");
        return std::nullopt;
    };
    if (scale == 0.0) return ambiguous();

    // Use one-based rows and columns. Column zero is the augmenting path root.
    const auto cost = [&](std::size_t row, std::size_t col) {
        return (from[row - 1] / scale - to[col - 1] / scale).SquareModulus();
    };
    std::vector<double> row_potential(count + 1), col_potential(count + 1), slack(count + 1);
    std::vector<std::size_t> col_row(count + 1), previous(count + 1);
    std::vector<bool> visited(count + 1);
    const auto reduced = [&](std::size_t row, std::size_t col) {
        return cost(row, col) - row_potential[row] - col_potential[col];
    };

    // Hungarian shortest augmenting paths, O(k^3) time and O(k) working storage.
    for (std::size_t row = 1; row <= count; ++row) {
        col_row[0] = row;
        std::fill(slack.begin(), slack.end(), std::numeric_limits<double>::infinity());
        std::fill(visited.begin(), visited.end(), false);
        std::size_t col = 0;
        do {
            visited[col] = true;
            double delta = std::numeric_limits<double>::infinity();
            std::size_t next = 0;
            for (std::size_t j = 1; j <= count; ++j) {
                if (visited[j]) continue;
                const double candidate = reduced(col_row[col], j);
                if (candidate < slack[j]) {
                    slack[j] = candidate;
                    previous[j] = col;
                }
                if (slack[j] < delta) {
                    delta = slack[j];
                    next = j;
                }
            }
            for (std::size_t j = 0; j <= count; ++j) {
                if (visited[j]) {
                    row_potential[col_row[j]] += delta;
                    col_potential[j] -= delta;
                } else {
                    slack[j] -= delta;
                }
            }
            col = next;
        } while (col_row[col] != 0);
        while (col != 0) {
            const std::size_t pred = previous[col];
            col_row[col] = col_row[pred];
            col = pred;
        }
    }

    std::vector<std::size_t> match(count);
    for (std::size_t col = 1; col <= count; ++col) match[col_row[col] - 1] = col - 1;
    if (has_near_tied_assignment(count, [&](std::size_t row, std::size_t next) {
            return std::max(0.0, reduced(row + 1, match[next] + 1));
        })) return ambiguous();
    return match;
}

bool validate_exact_solid(const BridgeError& error, TopoDS_Shape& shape, const char* diagnostic) {
    BRepLib::SameParameter(shape, Precision::Confusion());
    const auto is_exactly_valid = [](const TopoDS_Shape& candidate) {
        return BRepCheck_Analyzer(candidate, Standard_True, Standard_False, Standard_True).IsValid();
    };
    if (is_exactly_valid(shape)) return true;

    ShapeFix_Shape fixer(shape);
    fixer.Perform();
    TopoDS_Shape fixed = fixer.Shape();
    if (!fixed.IsNull()) {
        occt_construct::orient_solid_outward(&fixed);
        BRepLib::SameParameter(fixed, Precision::Confusion(), Standard_True);
        if (is_exactly_valid(fixed)) {
            shape = fixed;
            return true;
        }
    }
    error.no_handle(-3, diagnostic);
    return false;
}

bool finalize_boolean_cut_solid(const BridgeError& error, TopoDS_Shape* shape) {
    if (!shape || shape->IsNull()) {
        error.no_handle(-3, "Boolean subtraction produced null shape");
        return false;
    }
    occt_construct::orient_solid_outward(shape);
    return validate_exact_solid(error, *shape, "Multi-loop solid failed exact B-Rep validation");
}

uint64_t store_single_loop_sweep(const BridgeError& error, TopoDS_Shape& shape) {
    if (!validate_exact_solid(error, shape, "Single-loop sweep failed exact B-Rep validation")) {
        return 0;
    }
    return store_valid_solid(shape, MeshOptions{});
}

bool has_solid(const TopoDS_Shape& shape) {
    return TopExp_Explorer(shape, TopAbs_SOLID).More();
}

TopoDS_Wire make_helix_spine_wire(const BridgeError& error, const double* parameters) {
    const double radius = parameters[0];
    const double pitch = parameters[1];
    const double turns = parameters[2];
    const double angle = 2.0 * std::numbers::pi * turns;
    const double height = pitch * std::abs(turns);
    const double segment_count = std::ceil(std::abs(turns));
    const auto axis = profile_direction(parameters + 6);
    const auto x_dir = profile_direction(parameters + 9);
    if (!std::isfinite(radius) || radius <= 0.0 || !std::isfinite(pitch) || pitch <= 0.0 ||
        !std::isfinite(angle) || angle == 0.0 || !std::isfinite(height) ||
        !finite_xyz(parameters + 3) || !axis || !x_dir ||
        axis->IsParallel(*x_dir, Precision::Angular())) {
        error.no_handle(-1, "Sweep helix requires finite positive dimensions and a valid frame");
        return {};
    }

    if (segment_count > max_profile_items) {
        error.no_handle(-1, "Sweep helix has too many turns");
        return {};
    }

    const gp_Ax3 frame(point_from_xyz(parameters + 3), *axis, *x_dir);
    const Handle(Geom_CylindricalSurface) cylinder = new Geom_CylindricalSurface(frame, radius);
    // At most one turn per edge keeps the swept surfaces small enough for
    // faster B-Rep validation and tessellation, with tangent-continuous joins.
    const int edge_count = static_cast<int>(segment_count);
    BRepBuilderAPI_MakeWire wire;
    for (int i = 0; i < edge_count; ++i) {
        const double start = static_cast<double>(i) / edge_count;
        const double end = static_cast<double>(i + 1) / edge_count;
        const auto pcurve = GCE2d_MakeSegment(
            gp_Pnt2d(angle * start, height * start), gp_Pnt2d(angle * end, height * end)).Value();
        BRepBuilderAPI_MakeEdge edge(pcurve, cylinder);
        if (!edge.IsDone() || !BRepLib::BuildCurve3d(edge.Edge())) {
            error.no_handle(-3, "OCCT could not construct the helical sweep edge");
            return {};
        }
        wire.Add(edge.Edge());
        if (!wire.IsDone()) {
            error.no_handle(-3, "OCCT could not construct the helical sweep wire");
            return {};
        }
    }
    return wire.Wire();
}

TopoDS_Wire make_curve_spine_wire(
    const BridgeError& error,
    int32_t curve_kind,
    const double* path_xyz,
    int32_t path_count,
    int32_t closed,
    int32_t has_start_tangent,
    const double* start_tangent,
    int32_t has_end_tangent,
    const double* end_tangent) {
    if (curve_kind == 2) {
        if (!path_xyz || path_count != 4 || closed != 0 ||
            has_start_tangent != 0 || has_end_tangent != 0) {
            error.no_handle(-1, "Sweep helix needs four parameter triples and an open path");
            return {};
        }
        return make_helix_spine_wire(error, path_xyz);
    }
    if (!path_xyz || (curve_kind != 0 && curve_kind != 1) ||
        path_count < 2 || path_count > max_profile_items) {
        error.no_handle(-1, "Sweep curve needs a valid curve_kind and at least two path points");
        return {};
    }

    std::optional<gp_Dir> start_dir;
    std::optional<gp_Dir> end_dir;
    if (has_start_tangent != 0) {
        start_dir = profile_direction(start_tangent);
        if (!start_dir) {
            error.no_handle(-1, "Sweep start tangent must be finite and nonzero");
            return {};
        }
    }
    if (has_end_tangent != 0) {
        end_dir = profile_direction(end_tangent);
        if (!end_dir) {
            error.no_handle(-1, "Sweep end tangent must be finite and nonzero");
            return {};
        }
    }

    const double tolerance = Precision::Confusion();
    std::vector<gp_Pnt> pts;
    pts.reserve(static_cast<std::size_t>(path_count));
    for (int32_t i = 0; i < path_count; ++i) {
        const double* xyz = path_xyz + 3 * static_cast<std::size_t>(i);
        if (!finite_xyz(xyz)) {
            error.no_handle(-1, "Sweep path points must be finite");
            return {};
        }
        const gp_Pnt pt = point_from_xyz(xyz);
        if (!pts.empty() && pt.IsEqual(pts.back(), tolerance)) {
            error.no_handle(-1, "Sweep path must have distinct consecutive points");
            return {};
        }
        pts.push_back(pt);
    }

    if (closed != 0) {
        if (pts.size() > 2 && pts.back().IsEqual(pts.front(), tolerance)) {
            pts.pop_back();
        }
        if (pts.size() < 3) {
            error.no_handle(-1, "Closed sweep curve requires at least three distinct points");
            return {};
        }
    }

    if (curve_kind == 0) {
        BRepBuilderAPI_MakePolygon poly;
        for (const auto& pt : pts) {
            poly.Add(pt);
        }
        if (closed != 0) {
            poly.Close();
        }
        if (!poly.IsDone()) {
            error.no_handle(-3, "OCCT could not construct the polyline sweep spine");
            return {};
        }
        return poly.Wire();
    }

    // curve_kind == 1: exact C2 B-Spline interpolation (or straight segment for 2-pt untangented open path).
    if (closed == 0 && pts.size() == 2 && has_start_tangent == 0 && has_end_tangent == 0) {
        BRepBuilderAPI_MakeEdge edge(pts[0], pts[1]);
        if (!edge.IsDone()) {
            error.no_handle(-3, "OCCT could not construct two-point sweep spine edge");
            return {};
        }
        BRepBuilderAPI_MakeWire wire(edge.Edge());
        if (!wire.IsDone()) {
            error.no_handle(-3, "OCCT could not construct two-point sweep spine wire");
            return {};
        }
        return wire.Wire();
    }

    const Standard_Integer n = static_cast<Standard_Integer>(pts.size());
    Handle(NCollection_HArray1<gp_Pnt>) hpts = new NCollection_HArray1<gp_Pnt>(1, n);
    for (Standard_Integer i = 0; i < n; ++i) {
        hpts->SetValue(i + 1, pts[static_cast<std::size_t>(i)]);
    }

    GeomAPI_Interpolate interp(hpts, closed != 0 ? Standard_True : Standard_False, tolerance);
    if (closed == 0 && (has_start_tangent != 0 || has_end_tangent != 0)) {
        NCollection_Array1<gp_Vec> tangents(1, n);
        Handle(NCollection_HArray1<bool>) flags = new NCollection_HArray1<bool>(1, n);
        for (Standard_Integer i = 1; i <= n; ++i) {
            tangents.SetValue(i, gp_Vec(0.0, 0.0, 0.0));
            flags->SetValue(i, false);
        }
        if (has_start_tangent != 0) {
            tangents.SetValue(1, gp_Vec(*start_dir));
            flags->SetValue(1, true);
        }
        if (has_end_tangent != 0) {
            tangents.SetValue(n, gp_Vec(*end_dir));
            flags->SetValue(n, true);
        }
        interp.Load(tangents, flags, Standard_True);
    }

    interp.Perform();
    if (!interp.IsDone() || interp.Curve().IsNull()) {
        error.no_handle(-3, "OCCT could not interpolate B-Spline sweep spine");
        return {};
    }
    BRepBuilderAPI_MakeEdge edge(interp.Curve());
    if (!edge.IsDone()) {
        error.no_handle(-3, "OCCT could not construct B-Spline sweep spine edge");
        return {};
    }
    BRepBuilderAPI_MakeWire wire(edge.Edge());
    if (!wire.IsDone()) {
        error.no_handle(-3, "OCCT could not construct B-Spline sweep spine wire");
        return {};
    }
    return wire.Wire();
}

TopoDS_Shape sweep_wire_shape(
    const BridgeError& error,
    const TopoDS_Wire& profile_wire,
    const TopoDS_Wire& spine_wire,
    const TopoDS_Vertex& start_vertex,
    const gp_Ax2& fixed_frame,
    int32_t keep_normal) {
    BRepOffsetAPI_MakePipeShell pipe(spine_wire);
    if (keep_normal != 0) {
        pipe.SetMode(fixed_frame);
    } else {
        pipe.SetMode(Standard_False);
    }
    pipe.SetTransitionMode(BRepBuilderAPI_RightCorner);
    pipe.SetForceApproxC1(Standard_True);
    pipe.Add(profile_wire, start_vertex, Standard_False, Standard_False);
    build_with_bridge_progress(pipe, "sweep");
    if (!pipe.IsDone()) {
        error.no_handle(-3, "OCCT pipe-shell sweep did not complete");
        return {};
    }
    if (!pipe.MakeSolid()) {
        error.no_handle(-3, "OCCT could not close the curve sweep into a solid");
        return {};
    }
    TopoDS_Shape solid = pipe.Shape();
    occt_construct::orient_solid_outward(&solid);
    return solid;
}

uint64_t sweep_wire_along_spine(
    const BridgeError& error,
    const TopoDS_Wire& profile_wire,
    const TopoDS_Wire& spine_wire,
    const TopoDS_Vertex& start_vertex,
    const gp_Ax2& fixed_frame,
    int32_t keep_normal) {
    const TopoDS_Shape solid =
        sweep_wire_shape(error, profile_wire, spine_wire, start_vertex, fixed_frame, keep_normal);
    if (solid.IsNull()) return 0;
    return store_valid_solid(solid, MeshOptions{});
}

uint64_t draft_faces_impl(
    const BridgeError& error,
    uint64_t handle,
    double draft_angle_deg,
    const double pull_dir[3],
    const double neutral_origin[3],
    const double neutral_normal[3],
    const int32_t* face_indices,
    int32_t face_count) {
    const bool all_faces = (face_indices == nullptr && face_count == 0);
    if (!handle || !std::isfinite(draft_angle_deg) || draft_angle_deg == 0.0 ||
        std::abs(draft_angle_deg) >= 90.0 || !finite_xyz(pull_dir) ||
        !finite_xyz(neutral_origin) || !finite_xyz(neutral_normal) ||
        (!all_faces && (!face_indices || face_count <= 0))) {
        return error.no_handle(
            -1, "Invalid shape handle, draft angle, direction, neutral plane, or face selection");
    }
    return run(error, [&]() -> uint64_t {
        TopoDS_Shape shape;
        if (!get_shape(handle, shape)) {
            return error.no_handle(-1, "Invalid shape handle");
        }
        const gp_Dir pull(pull_dir[0], pull_dir[1], pull_dir[2]);
        const gp_Dir normal(neutral_normal[0], neutral_normal[1], neutral_normal[2]);
        const gp_Pln neutral(point_from_xyz(neutral_origin), normal);
        const double angle = draft_angle_deg * (std::numbers::pi / 180.0);
        BRepOffsetAPI_DraftAngle draft(shape);
        NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> faces;
        TopExp::MapShapes(shape, TopAbs_FACE, faces);

        std::vector<int32_t> target_indices;
        if (all_faces) {
            target_indices.reserve(static_cast<std::size_t>(faces.Extent()));
            for (int32_t i = 0; i < faces.Extent(); ++i) {
                target_indices.push_back(i);
            }
        } else {
            std::vector<bool> seen(static_cast<std::size_t>(faces.Extent()), false);
            target_indices.reserve(static_cast<std::size_t>(face_count));
            for (int32_t k = 0; k < face_count; ++k) {
                const int32_t idx = face_indices[k];
                if (idx < 0 || idx >= faces.Extent()) {
                    return error.no_handle(-1, "Draft face index out of range");
                }
                if (seen[static_cast<std::size_t>(idx)]) {
                    return error.no_handle(-1, "Duplicate draft face index");
                }
                seen[static_cast<std::size_t>(idx)] = true;
                target_indices.push_back(idx);
            }
        }

        for (const int32_t idx : target_indices) {
            const auto& face = TopoDS::Face(faces(idx + 1));
            const BRepAdaptor_Surface surface(face);
            if (surface.GetType() != GeomAbs_Plane ||
                !surface.Plane().Axis().Direction().IsNormal(pull, Precision::Angular())) {
                if (!all_faces) {
                    return error.no_handle(
                        -3, "Selected draft face must be planar and parallel to pull direction");
                }
                continue;
            }
            const auto& modified = draft.ModifiedFaces();
            if (std::any_of(modified.begin(), modified.end(), [&](const TopoDS_Shape& item) {
                    return item.IsSame(face);
                })) {
                continue;
            }
            draft.Add(face, pull, angle, neutral);
            if (!draft.AddDone()) {
                return 0;
            }
        }
        if (draft.ModifiedFaces().IsEmpty()) {
            return 0;
        }
        draft.Build();
        return draft.IsDone() ? store_result(draft.Shape(), has_solid(shape)) : 0;
    });
}

} // namespace occt_freeform
} // namespace

extern "C" {

uint64_t occt_bridge_revolve_profile_ex(
    const OcctProfileFrame3D* frame, const OcctProfileSegment2D* segments, int32_t segment_count,
    const double axis_origin[3], const double axis_dir[3], double angle_deg,
    const OcctProfileAuxBuffer* aux) {
    const BridgeError error("revolve_profile");
    const double magnitude = std::abs(angle_deg);
    if (!frame || !segments || !occt_freeform::valid_profile_count(segment_count) ||
        !occt_freeform::finite_xyz(axis_origin) || !std::isfinite(magnitude) ||
        magnitude <= 1.0e-9 || magnitude > 360.0) {
        return error.no_handle(-1, "Invalid revolution profile, axis origin, or angle");
    }
    return occt_freeform::run(error, [&]() -> uint64_t {
        auto direction = occt_freeform::profile_direction(axis_dir);
        if (!direction) return error.no_handle(-1, "Revolution axis direction must be finite and nonzero");
        if (angle_deg < 0.0) direction->Reverse();
        const auto section = occt_freeform::make_profile_section(error, *frame, segments, segment_count, aux);
        if (!section) return 0;
        const gp_Ax1 axis(occt_freeform::point_from_xyz(axis_origin), *direction);
        const double angle = magnitude * (std::numbers::pi / 180.0);
        BRepPrimAPI_MakeRevol revol(section->face, axis, angle, Standard_True);
        if (!revol.IsDone()) return 0;
        auto shape = occt_profile_wire::convert_swept_splines(revol.Shape(), segments, segment_count, true);
        return store_valid_solid(shape, MeshOptions{});
    });
}

uint64_t occt_bridge_sweep_profile(
    const OcctProfileFrame3D* frame, const OcctProfileSegment2D* segments, int32_t segment_count,
    const double* path_xyz, int32_t path_count) {
    const BridgeError error("sweep_profile");
    if (!frame || !segments || !path_xyz || !occt_freeform::valid_profile_count(segment_count) ||
        path_count < 2 || path_count > occt_freeform::max_profile_items) {
        return error.no_handle(-1, "Sweep needs a profile and an open path of at least two points");
    }
    return occt_freeform::run(error, [&]() -> uint64_t {
        const auto section = occt_freeform::make_profile_section(error, *frame, segments, segment_count);
        if (!section) return 0;
        const double tolerance = Precision::Confusion();
        BRepBuilderAPI_MakePolygon spine;
        gp_Pnt first, previous;
        for (int32_t i = 0; i < path_count; ++i) {
            const double* xyz = path_xyz + 3 * static_cast<std::size_t>(i);
            if (!occt_freeform::finite_xyz(xyz)) {
                return error.no_handle(-1, "Sweep path points must be finite");
            }
            const auto point = occt_freeform::point_from_xyz(xyz);
            if (i == 0) {
                first = point;
            } else if (point.IsEqual(previous, tolerance) ||
                       (i == path_count - 1 && point.IsEqual(first, tolerance))) {
                return error.no_handle(-1, "Sweep path must be open and have distinct consecutive points");
            }
            spine.Add(point);
            previous = point;
        }
        if (!spine.IsDone()) return error.no_handle(-3, "OCCT could not construct the sweep path");
        TopoDS_Vertex start, end;
        TopExp::Vertices(spine.Wire(), start, end);
        BRepOffsetAPI_MakePipeShell pipe(spine.Wire());
        pipe.SetTransitionMode(BRepBuilderAPI_RightCorner);
        // Attach the supplied world-space section to the first spine vertex, without correction.
        pipe.Add(section->wire, start, Standard_False, Standard_False);
        build_with_bridge_progress(pipe, "sweep");
        return pipe.IsDone() && pipe.MakeSolid() ? store_valid_solid(pipe.Shape(), MeshOptions{}) : 0;
    });
}

uint64_t occt_bridge_sweep_curve_profile(
    const OcctProfileFrame3D* frame,
    const OcctProfileSegment2D* segments,
    int32_t segment_count,
    int32_t curve_kind,
    const double* path_xyz,
    int32_t path_count,
    int32_t closed,
    int32_t has_start_tangent,
    const double* start_tangent,
    int32_t has_end_tangent,
    const double* end_tangent,
    int32_t keep_normal) {
    const BridgeError error("sweep_curve_profile");
    if (!frame || !segments || !occt_freeform::valid_profile_count(segment_count)) {
        return error.no_handle(-1, "Sweep curve needs a valid profile frame and segments");
    }
    return occt_freeform::run(error, [&]() -> uint64_t {
        const auto section = occt_freeform::make_profile_section(error, *frame, segments, segment_count);
        if (!section) return 0;
        const TopoDS_Wire spine_wire = occt_freeform::make_curve_spine_wire(
            error, curve_kind, path_xyz, path_count, closed,
            has_start_tangent, start_tangent, has_end_tangent, end_tangent);
        if (spine_wire.IsNull()) {
            return 0;
        }
        TopExp_Explorer edge_exp(spine_wire, TopAbs_EDGE);
        if (!edge_exp.More()) {
            return error.no_handle(-3, "Sweep spine has no edges");
        }
        const TopoDS_Edge first_edge = TopoDS::Edge(edge_exp.Current());
        const TopoDS_Vertex start_vertex = TopExp::FirstVertex(first_edge, Standard_True);
        if (start_vertex.IsNull()) {
            return error.no_handle(-3, "Sweep spine has no start vertex");
        }
        return occt_freeform::sweep_wire_along_spine(
            error, section->wire, spine_wire, start_vertex, section->frame, keep_normal);
    });
}

uint64_t occt_bridge_sweep_curve_polygon(
    const double* profile_xy,
    int32_t profile_count,
    int32_t curve_kind,
    const double* path_xyz,
    int32_t path_count,
    int32_t closed,
    int32_t has_start_tangent,
    const double* start_tangent,
    int32_t has_end_tangent,
    const double* end_tangent,
    int32_t keep_normal) {
    const BridgeError error("sweep_curve_polygon");
    if (!profile_xy || profile_count < 3 || profile_count > occt_freeform::max_profile_items) {
        return error.no_handle(-1, "Sweep curve needs a profile polygon of at least 3 points");
    }
    int32_t vertices = profile_count;
    if (profile_count > 3 &&
        profile_xy[0] == profile_xy[2 * static_cast<std::size_t>(profile_count - 1)] &&
        profile_xy[1] == profile_xy[2 * static_cast<std::size_t>(profile_count - 1) + 1]) {
        vertices = profile_count - 1;
    }
    if (!is_valid_polygon_params(0, profile_xy, vertices, 1.0)) {
        return error.no_handle(-1, "Sweep profile must be a finite polygon with nonzero area");
    }
    return occt_freeform::run(error, [&]() -> uint64_t {
        const TopoDS_Wire spine_wire = occt_freeform::make_curve_spine_wire(
            error, curve_kind, path_xyz, path_count, closed,
            has_start_tangent, start_tangent, has_end_tangent, end_tangent);
        if (spine_wire.IsNull()) {
            return 0;
        }
        TopExp_Explorer edge_exp(spine_wire, TopAbs_EDGE);
        if (!edge_exp.More()) {
            return error.no_handle(-3, "Sweep spine has no edges");
        }
        const TopoDS_Edge first_edge = TopoDS::Edge(edge_exp.Current());
        const TopoDS_Vertex start_vertex = TopExp::FirstVertex(first_edge, Standard_True);
        if (start_vertex.IsNull()) {
            return error.no_handle(-3, "Sweep spine has no start vertex");
        }

        BRepAdaptor_Curve adaptor(first_edge);
        gp_Pnt p0;
        gp_Vec d1;
        adaptor.D1(adaptor.FirstParameter(), p0, d1);
        const double d1_scale = std::max({std::abs(d1.X()), std::abs(d1.Y()), std::abs(d1.Z())});
        if (!std::isfinite(d1.X()) || !std::isfinite(d1.Y()) || !std::isfinite(d1.Z()) || d1_scale <= 0.0) {
            return error.no_handle(-3, "Sweep spine has degenerate start tangent");
        }
        if (first_edge.Orientation() == TopAbs_REVERSED) {
            d1.Reverse();
        }
        const gp_Dir tangent(d1.X() / d1_scale, d1.Y() / d1_scale, d1.Z() / d1_scale);
        const gp_Dir reference = std::abs(tangent.Z()) < 0.9 ? gp_Dir(0.0, 0.0, 1.0)
                                                             : gp_Dir(1.0, 0.0, 0.0);
        const gp_Dir u = reference.Crossed(tangent);
        const gp_Dir v = tangent.Crossed(u);
        const gp_Ax2 fixed_frame(p0, tangent, u);

        const double tolerance = Precision::Confusion();
        BRepBuilderAPI_MakePolygon profile_poly;
        gp_Pnt first_pt, prev_pt;
        for (int32_t i = 0; i < vertices; ++i) {
            const double x = profile_xy[2 * static_cast<std::size_t>(i)];
            const double y = profile_xy[2 * static_cast<std::size_t>(i) + 1];
            const gp_Pnt pt = p0.Translated(gp_Vec(u) * x + gp_Vec(v) * y);
            if (i == 0) {
                first_pt = pt;
            } else if (pt.IsEqual(prev_pt, tolerance)) {
                return error.no_handle(-1, "Sweep profile has repeated consecutive points");
            }
            profile_poly.Add(pt);
            prev_pt = pt;
        }
        if (prev_pt.IsEqual(first_pt, tolerance)) {
            return error.no_handle(-1, "Sweep profile has repeated consecutive points");
        }
        profile_poly.Close();
        if (!profile_poly.IsDone()) {
            return error.no_handle(-3, "OCCT could not construct sweep profile wire");
        }

        return occt_freeform::sweep_wire_along_spine(
            error, profile_poly.Wire(), spine_wire, start_vertex, fixed_frame, keep_normal);
    });
}

uint64_t occt_bridge_loft_profiles(
    int32_t section_count, const OcctProfileFrame3D* frames, const int32_t* section_segment_counts,
    const OcctProfileSegment2D* segments, int32_t total_segment_count, int32_t ruled) {
    const BridgeError error("loft_profiles");
    if (section_count < 2 || section_count > total_segment_count || !frames ||
        !section_segment_counts || !segments || !occt_freeform::valid_profile_count(total_segment_count)) {
        return error.no_handle(-1, "Loft needs at least two profile sections and non-null buffers");
    }
    int32_t remaining = total_segment_count;
    for (int32_t i = 0; i < section_count; ++i) {
        const int32_t count = section_segment_counts[i];
        if (count <= 0 || count > remaining) {
            return error.no_handle(-1, "Invalid loft section segment count");
        }
        remaining -= count;
    }
    if (remaining != 0) return error.no_handle(-1, "Loft section segment counts do not match total");

    return occt_freeform::run(error, [&]() -> uint64_t {
        BRepOffsetAPI_ThruSections loft(Standard_True, ruled != 0, 1.0e-6);
        int32_t offset = 0;
        for (int32_t i = 0; i < section_count; ++i) {
            const int32_t count = section_segment_counts[i];
            const auto section = occt_freeform::make_profile_section(error, frames[i], segments + offset, count);
            if (!section) return 0;
            loft.AddWire(section->wire);
            offset += count;
        }
        loft.Build();
        return loft.IsDone() ? store_valid_solid(loft.Shape(), MeshOptions{}) : 0;
    });
}

uint64_t occt_bridge_sweep_profile_loops_ex(
    const OcctProfileFrame3D* frame,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    const double* path_xyz,
    int32_t path_count,
    const OcctProfileAuxBuffer* aux) {
    const BridgeError error("sweep_profile_loops");
    if (!frame || !segments || !loop_segment_counts || !loop_is_outer || !path_xyz ||
        !occt_freeform::valid_profile_count(total_segment_count) ||
        !occt_freeform::valid_profile_count(loop_count) || path_count < 2 ||
        path_count > occt_freeform::max_profile_items) {
        return error.no_handle(-1, "Sweep loops needs valid profile loops and an open path of >= 2 points");
    }
    int64_t count_sum = 0;
    for (int32_t l = 0; l < loop_count; ++l) {
        if (loop_segment_counts[l] <= 0) {
            return error.no_handle(-1, "Each profile loop must contain at least one segment");
        }
        count_sum += loop_segment_counts[l];
    }
    if (count_sum != total_segment_count) {
        return error.no_handle(-1, "Sweep loop segment counts do not sum to total");
    }

    return occt_freeform::run(error, [&]() -> uint64_t {
        const auto section = occt_freeform::make_profile_loops_section(
            error, *frame, segments, loop_segment_counts, loop_is_outer, loop_count, aux);
        if (!section) return 0;

        const double tolerance = Precision::Confusion();
        BRepBuilderAPI_MakePolygon spine;
        gp_Pnt first, previous;
        for (int32_t i = 0; i < path_count; ++i) {
            const double* xyz = path_xyz + 3 * static_cast<std::size_t>(i);
            if (!occt_freeform::finite_xyz(xyz)) {
                return error.no_handle(-1, "Sweep path points must be finite");
            }
            const auto point = occt_freeform::point_from_xyz(xyz);
            if (i == 0) {
                first = point;
            } else if (point.IsEqual(previous, tolerance) ||
                       (i == path_count - 1 && point.IsEqual(first, tolerance))) {
                return error.no_handle(-1, "Sweep path must be open and have distinct consecutive points");
            }
            spine.Add(point);
            previous = point;
        }
        if (!spine.IsDone()) return error.no_handle(-3, "OCCT could not construct the sweep path");
        TopoDS_Vertex start, end;
        TopExp::Vertices(spine.Wire(), start, end);

        auto sweep_single = [&](const TopoDS_Wire& wire) -> TopoDS_Shape {
            BRepOffsetAPI_MakePipeShell pipe(spine.Wire());
            pipe.SetTransitionMode(BRepBuilderAPI_RightCorner);
            pipe.Add(wire, start, Standard_False, Standard_False);
            build_with_bridge_progress(pipe, "sweep");
            if (!pipe.IsDone() || !pipe.MakeSolid()) return {};
            TopoDS_Shape s = pipe.Shape();
            occt_construct::orient_solid_outward(&s);
            return s;
        };

        TopoDS_Shape result = sweep_single(section->outer_wire);
        if (result.IsNull()) {
            return error.no_handle(-3, "OCCT sweep of outer profile loop failed");
        }
        for (const auto& hole_wire : section->hole_solid_wires) {
            const TopoDS_Shape hole_solid = sweep_single(hole_wire);
            if (hole_solid.IsNull()) {
                return error.no_handle(-3, "OCCT sweep of inner hole loop failed");
            }
            BRepAlgoAPI_Cut cut;
            set_binary_shape_arguments(cut, result, hole_solid);
            build_with_bridge_progress(cut, "boolean_cut");
            if (!cut.IsDone() || cut.Shape().IsNull()) {
                return error.no_handle(-3, "OCCT failed to subtract swept inner hole");
            }
            result = cut.Shape();
        }
        result = occt_profile_wire::convert_swept_splines(result, segments, total_segment_count, false);
        if (section->hole_solid_wires.empty()) {
            return occt_freeform::store_single_loop_sweep(error, result);
        }
        if (!occt_freeform::finalize_boolean_cut_solid(error, &result)) {
            return 0;
        }
        return store_valid_solid(result, MeshOptions{});
    });
}

uint64_t occt_bridge_sweep_curve_profile_loops_ex(
    const OcctProfileFrame3D* frame,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    int32_t curve_kind,
    const double* path_xyz,
    int32_t path_count,
    int32_t closed,
    int32_t has_start_tangent,
    const double* start_tangent,
    int32_t has_end_tangent,
    const double* end_tangent,
    int32_t keep_normal,
    const OcctProfileAuxBuffer* aux) {
    const BridgeError error("sweep_curve_profile_loops");
    if (!frame || !segments || !loop_segment_counts || !loop_is_outer ||
        !occt_freeform::valid_profile_count(total_segment_count) ||
        !occt_freeform::valid_profile_count(loop_count)) {
        return error.no_handle(-1, "Sweep curve loops needs a valid profile frame and loops");
    }
    int64_t count_sum = 0;
    for (int32_t l = 0; l < loop_count; ++l) {
        if (loop_segment_counts[l] <= 0) {
            return error.no_handle(-1, "Each profile loop must contain at least one segment");
        }
        count_sum += loop_segment_counts[l];
    }
    if (count_sum != total_segment_count) {
        return error.no_handle(-1, "Sweep curve loop segment counts do not sum to total");
    }

    return occt_freeform::run(error, [&]() -> uint64_t {
        const auto section = occt_freeform::make_profile_loops_section(
            error, *frame, segments, loop_segment_counts, loop_is_outer, loop_count, aux);
        if (!section) return 0;

        const TopoDS_Wire spine_wire = occt_freeform::make_curve_spine_wire(
            error, curve_kind, path_xyz, path_count, closed,
            has_start_tangent, start_tangent, has_end_tangent, end_tangent);
        if (spine_wire.IsNull()) return 0;

        TopExp_Explorer edge_exp(spine_wire, TopAbs_EDGE);
        if (!edge_exp.More()) {
            return error.no_handle(-3, "Sweep spine has no edges");
        }
        const TopoDS_Edge first_edge = TopoDS::Edge(edge_exp.Current());
        const TopoDS_Vertex start_vertex = TopExp::FirstVertex(first_edge, Standard_True);
        if (start_vertex.IsNull()) {
            return error.no_handle(-3, "Sweep spine has no start vertex");
        }

        TopoDS_Shape result = occt_freeform::sweep_wire_shape(
            error, section->outer_wire, spine_wire, start_vertex, section->frame, keep_normal);
        if (result.IsNull()) return 0;

        for (const auto& hole_wire : section->hole_solid_wires) {
            const TopoDS_Shape hole_solid = occt_freeform::sweep_wire_shape(
                error, hole_wire, spine_wire, start_vertex, section->frame, keep_normal);
            if (hole_solid.IsNull()) return 0;
            BRepAlgoAPI_Cut cut;
            set_binary_shape_arguments(cut, result, hole_solid);
            build_with_bridge_progress(cut, "boolean_cut");
            if (!cut.IsDone() || cut.Shape().IsNull()) {
                return error.no_handle(-3, "OCCT failed to subtract curve-swept inner hole");
            }
            result = cut.Shape();
        }
        result = occt_profile_wire::convert_swept_splines(result, segments, total_segment_count, false);
        if (section->hole_solid_wires.empty()) {
            return occt_freeform::store_single_loop_sweep(error, result);
        }
        if (!occt_freeform::finalize_boolean_cut_solid(error, &result)) {
            return 0;
        }
        return store_valid_solid(result, MeshOptions{});
    });
}

uint64_t occt_bridge_loft_profiles_loops_ex(
    int32_t section_count,
    const OcctProfileFrame3D* frames,
    const int32_t* section_loop_counts,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t total_loop_count,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    int32_t ruled,
    const OcctProfileAuxBuffer* aux) {
    const BridgeError error("loft_profiles_loops");
    if (section_count < 2 || section_count > occt_freeform::max_profile_items || !frames ||
        !section_loop_counts || !loop_segment_counts || !loop_is_outer || !segments ||
        !occt_freeform::valid_profile_count(total_loop_count) ||
        !occt_freeform::valid_profile_count(total_segment_count)) {
        return error.no_handle(-1, "Multi-loop loft needs >= 2 sections and valid non-null buffers");
    }

    int64_t loop_sum = 0;
    for (int32_t s = 0; s < section_count; ++s) {
        if (section_loop_counts[s] <= 0) {
            return error.no_handle(-1, "Each loft section must contain at least one loop");
        }
        loop_sum += section_loop_counts[s];
    }
    if (loop_sum != total_loop_count) {
        return error.no_handle(-1, "Loft section loop counts do not sum to total_loop_count");
    }

    int64_t seg_sum = 0;
    for (int32_t l = 0; l < total_loop_count; ++l) {
        if (loop_segment_counts[l] <= 0) {
            return error.no_handle(-1, "Each loft loop must contain at least one segment");
        }
        seg_sum += loop_segment_counts[l];
    }
    if (seg_sum != total_segment_count) {
        return error.no_handle(-1, "Loft loop segment counts do not sum to total_segment_count");
    }

    return occt_freeform::run(error, [&]() -> uint64_t {
        std::vector<occt_freeform::ProfileLoopsSection> sections;
        sections.reserve(static_cast<std::size_t>(section_count));

        int32_t loop_cursor = 0;
        int32_t seg_cursor = 0;
        for (int32_t s = 0; s < section_count; ++s) {
            const int32_t lc = section_loop_counts[s];
            int32_t sec_segs = 0;
            for (int32_t l = 0; l < lc; ++l) {
                sec_segs += loop_segment_counts[loop_cursor + l];
            }
            const auto built = occt_freeform::make_profile_loops_section(
                error,
                frames[s],
                segments + seg_cursor,
                loop_segment_counts + loop_cursor,
                loop_is_outer + loop_cursor,
                lc,
                aux);
            if (!built) return 0;
            sections.push_back(*built);
            loop_cursor += lc;
            seg_cursor += sec_segs;
        }

        const std::size_t hole_count = sections[0].hole_solid_wires.size();
        for (std::size_t s = 1; s < sections.size(); ++s) {
            if (sections[s].hole_solid_wires.size() != hole_count) {
                return error.no_handle(
                    -1, "Loft requires matching inner hole loop counts across all sections");
            }
        }

        std::vector<std::vector<std::size_t>> hole_matches;
        if (hole_count > 1) {
            hole_matches.reserve(sections.size() - 1);
            auto from = occt_freeform::centered_hole_centroids(sections.front());
            for (std::size_t s = 1; s < sections.size(); ++s) {
                auto to = occt_freeform::centered_hole_centroids(sections[s]);
                if (!from || !to) return error.no_handle(-3, "Could not measure loft inner hole centroids");
                auto match = occt_freeform::match_holes(error, *from, *to);
                if (!match) return 0;
                hole_matches.push_back(std::move(*match));
                from = std::move(to);
            }
        }

        BRepOffsetAPI_ThruSections outer_loft(Standard_True, ruled != 0, 1.0e-6);
        for (const auto& sec : sections) {
            outer_loft.AddWire(sec.outer_wire);
        }
        outer_loft.Build();
        if (!outer_loft.IsDone() || outer_loft.Shape().IsNull()) {
            return error.no_handle(-3, "OCCT outer loft builder did not complete");
        }
        TopoDS_Shape result = outer_loft.Shape();
        occt_construct::orient_solid_outward(&result);

        std::vector<TopoDS_Shape> hole_solids;
        hole_solids.reserve(hole_count);
        for (std::size_t h = 0; h < hole_count; ++h) {
            BRepOffsetAPI_ThruSections hole_loft(Standard_True, ruled != 0, 1.0e-6);
            std::size_t index = h;
            hole_loft.AddWire(sections.front().hole_solid_wires[index]);
            for (std::size_t s = 1; s < sections.size(); ++s) {
                if (hole_count > 1) index = hole_matches[s - 1][index];
                hole_loft.AddWire(sections[s].hole_solid_wires[index]);
            }
            hole_loft.Build();
            if (!hole_loft.IsDone() || hole_loft.Shape().IsNull()) {
                return error.no_handle(-3, "OCCT inner hole loft builder did not complete");
            }
            TopoDS_Shape hole_solid = single_solid(hole_loft.Shape());
            occt_construct::orient_solid_outward(&hole_solid);
            if (hole_solid.IsNull() || !BRepCheck_Analyzer(hole_solid).IsValid()) {
                return error.no_handle(-3, "Lofted inner hole is not a valid solid");
            }
            hole_solids.push_back(hole_solid);
        }

        if (!hole_solids.empty()) {
            // A compound makes OCCT check both each tool and every pair of tools.
            const auto interferences = checker_interference_pairs(combine_shapes(hole_solids));
            if (!interferences) {
                return error.no_handle(-3, "OCCT could not check lofted inner holes for intersections");
            }
            if (*interferences > 0) {
                return error.no_handle(-3, "Lofted inner holes intersect each other or themselves");
            }
        }
        for (const auto& hole_solid : hole_solids) {
            BRepAlgoAPI_Cut cut;
            set_binary_shape_arguments(cut, result, hole_solid);
            build_with_bridge_progress(cut, "boolean_cut");
            if (!cut.IsDone() || cut.Shape().IsNull()) {
                return error.no_handle(-3, "OCCT failed to subtract lofted inner hole");
            }
            result = cut.Shape();
        }

        result = occt_profile_wire::convert_swept_splines(result, segments, total_segment_count, false);
        if (!occt_freeform::finalize_boolean_cut_solid(error, &result)) {
            return 0;
        }
        return store_valid_solid(result, MeshOptions{});
    });
}

uint64_t occt_bridge_make_bspline_loft(
    int32_t section_count, const int32_t* section_point_counts,
    const double* xyz_points, int32_t make_solid, int32_t ruled) {
    const BridgeError error("make_bspline_loft");
    if (section_count < 2 || !section_point_counts || !xyz_points) {
        return error.no_handle(-1, "Invalid loft section count or point buffer");
    }
    return occt_freeform::run(error, [&]() -> uint64_t {
        BRepOffsetAPI_ThruSections loft(make_solid != 0, ruled != 0);
        std::size_t offset = 0;
        for (int32_t section = 0; section < section_count; ++section) {
            const int32_t count = section_point_counts[section];
            if (count < 3 || static_cast<std::size_t>(count) > occt_freeform::max_xyz_points - offset) {
                return error.no_handle(-1, "Invalid point count in loft section");
            }
            const auto wire = occt_freeform::make_section_wire(xyz_points + 3 * offset, count);
            if (wire.IsNull()) {
                return 0;
            }
            loft.AddWire(wire);
            offset += static_cast<std::size_t>(count);
        }
        loft.Build();
        return loft.IsDone() ? occt_freeform::store_result(loft.Shape(), make_solid != 0) : 0;
    });
}

uint64_t occt_bridge_draft_faces(
    uint64_t handle, double draft_angle_deg, const double pull_dir[3],
    const double neutral_origin[3], const double neutral_normal[3]) {
    const BridgeError error("draft_faces");
    return occt_freeform::draft_faces_impl(
        error, handle, draft_angle_deg, pull_dir, neutral_origin, neutral_normal, nullptr, 0);
}

uint64_t occt_bridge_draft_selected_faces(
    uint64_t handle, double draft_angle_deg, const double pull_dir[3],
    const double neutral_origin[3], const double neutral_normal[3],
    const int32_t* face_indices, int32_t face_count) {
    const BridgeError error("draft_selected_faces");
    return occt_freeform::draft_faces_impl(
        error, handle, draft_angle_deg, pull_dir, neutral_origin, neutral_normal,
        face_indices, face_count);
}

uint64_t occt_bridge_variable_fillet(uint64_t handle, double r_start_mm, double r_end_mm) {
    const BridgeError error("variable_fillet");
    if (!handle || !std::isfinite(r_start_mm) || !std::isfinite(r_end_mm) ||
        r_start_mm <= 0.0 || r_end_mm <= 0.0) {
        return error.no_handle(-1, "Invalid shape handle or variable fillet radii");
    }
    return occt_freeform::run(error, [&]() -> uint64_t {
        const auto parent = get_record(handle);
        if (!parent) return error.no_handle(-1, "Invalid shape handle");
        const auto& shape = parent->shape;
        BRepFilletAPI_MakeFillet fillet(shape);
        NCollection_IndexedDataMap<TopoDS_Shape, NCollection_List<TopoDS_Shape>, TopTools_ShapeMapHasher> edge_faces;
        TopExp::MapShapesAndUniqueAncestors(shape, TopAbs_EDGE, TopAbs_FACE, edge_faces);
        for (int i = 1; i <= edge_faces.Extent(); ++i) {
            const auto& edge = TopoDS::Edge(edge_faces.FindKey(i));
            const auto& faces = edge_faces.FindFromIndex(i);
            if (faces.Extent() != 2 || BRep_Tool::Degenerated(edge) || fillet.Contour(edge) != 0) {
                continue;
            }
            const auto& first = TopoDS::Face(faces.First());
            const auto& second = TopoDS::Face(faces.Last());
            if (BRep_Tool::Continuity(edge, first, second) >= GeomAbs_G1) {
                continue;
            }

            // OCCT's two-radius overload applies a linear law along the contour.
            fillet.Add(r_start_mm, r_end_mm, edge);
            const int contour = fillet.Contour(edge);
            if (contour != 0 && fillet.Closed(contour) && r_start_mm != r_end_mm) {
                // A closed contour has a single shared start/end vertex.
                fillet.Remove(edge);
            }
        }
        if (fillet.NbContours() == 0) {
            return error.no_handle(-3, "Shape has no edges for variable fillet");
        }
        build_with_bridge_progress(fillet, "fillet");
        if (!fillet.IsDone()) return error.no_handle(-3, fillet_failure(fillet));
        return occt_freeform::store_result(fillet.Shape(), occt_freeform::has_solid(shape),
                                           &*parent, dressup_history(shape, fillet));
    });
}

uint64_t occt_bridge_quad_grid_to_bspline_surface(
    int32_t nu, int32_t nv, const double* xyz_grid, double thickness_mm) {
    const BridgeError error("quad_grid_to_bspline_surface");
    if (nu < 2 || nv < 2 || !xyz_grid || !std::isfinite(thickness_mm) || thickness_mm < 0.0 ||
        nu > std::numeric_limits<int>::max() / nv ||
        static_cast<std::size_t>(nu) > occt_freeform::max_xyz_points / static_cast<std::size_t>(nv)) {
        return error.no_handle(-1, "Invalid grid dimensions, point buffer, or thickness");
    }
    return occt_freeform::run(error, [&]() -> uint64_t {
        // GeomAPI_PointsToBSplineSurface expects one-based point indices.
        NCollection_Array2<gp_Pnt> points(1, nu, 1, nv);
        const double* xyz = xyz_grid;
        for (int32_t u = 0; u < nu; ++u) {
            for (int32_t v = 0; v < nv; ++v, xyz += 3) {
                if (!occt_freeform::finite_xyz(xyz)) {
                    return error.no_handle(-1, "Grid contains nonfinite coordinates");
                }
                points.SetValue(u + 1, v + 1, occt_freeform::point_from_xyz(xyz));
            }
        }
        GeomAPI_PointsToBSplineSurface fit;
        fit.Interpolate(points);
        if (!fit.IsDone()) {
            return 0;
        }
        const auto& surface = fit.Surface();
        BRepBuilderAPI_MakeFace face(surface, Precision::Confusion());
        if (!face.IsDone()) {
            return 0;
        }
        if (thickness_mm == 0.0) {
            return occt_freeform::store_result(face.Face(), false);
        }

        double u_min, u_max, v_min, v_max;
        surface->Bounds(u_min, u_max, v_min, v_max);
        gp_Pnt center;
        gp_Vec du, dv;
        surface->D1(0.5 * (u_min + u_max), 0.5 * (v_min + v_max), center, du, dv);
        const gp_Dir normal(du.Crossed(dv));
        BRepPrimAPI_MakePrism prism(face.Face(), gp_Vec(normal) * thickness_mm, true);
        return prism.IsDone() ? occt_freeform::store_result(prism.Shape(), true) : 0;
    });
}

uint64_t occt_bridge_sew_quad_grids(
    int32_t patch_count, const int32_t* nu_list, const int32_t* nv_list,
    const double* xyz_grids, double sewing_tol_mm, int32_t make_solid) {
    const BridgeError error("sew_quad_grids");
    if (patch_count <= 0 || !nu_list || !nv_list || !xyz_grids ||
        !std::isfinite(sewing_tol_mm) || sewing_tol_mm <= 0.0) {
        return error.no_handle(-1, "Invalid patch count, buffers, or sewing tolerance");
    }
    return occt_freeform::run(error, [&]() -> uint64_t {
        BRepBuilderAPI_Sewing sewer(sewing_tol_mm);
        const double* cursor = xyz_grids;
        std::size_t total_pts = 0;
        for (int32_t p = 0; p < patch_count; ++p) {
            const int32_t nu = nu_list[p];
            const int32_t nv = nv_list[p];
            if (nu < 2 || nv < 2 || nu > std::numeric_limits<int>::max() / nv) {
                return error.no_handle(-1, "Invalid patch grid dimensions");
            }
            const std::size_t count = static_cast<std::size_t>(nu) * static_cast<std::size_t>(nv);
            if (count > occt_freeform::max_xyz_points - total_pts) {
                return error.no_handle(-1, "Total patch grid points exceed ABI limit");
            }
            total_pts += count;
            NCollection_Array2<gp_Pnt> points(1, nu, 1, nv);
            for (int32_t u = 0; u < nu; ++u) {
                for (int32_t v = 0; v < nv; ++v, cursor += 3) {
                    if (!occt_freeform::finite_xyz(cursor)) {
                        return error.no_handle(-1, "Patch grid contains nonfinite coordinates");
                    }
                    points.SetValue(u + 1, v + 1, occt_freeform::point_from_xyz(cursor));
                }
            }
            GeomAPI_PointsToBSplineSurface fit;
            fit.Interpolate(points);
            if (!fit.IsDone()) {
                return error.no_handle(-3, "OCCT failed to interpolate B-spline patch");
            }
            BRepBuilderAPI_MakeFace face(fit.Surface(), Precision::Confusion());
            if (!face.IsDone()) {
                return error.no_handle(-3, "OCCT failed to build face from B-spline patch");
            }
            sewer.Add(face.Face());
        }
        sewer.Perform();
        const TopoDS_Shape sewed = sewer.SewedShape();
        if (sewed.IsNull()) {
            return 0;
        }
        if (make_solid == 0) {
            return occt_freeform::store_result(sewed, false);
        }
        BRepBuilderAPI_MakeSolid solid_maker;
        int shell_count = 0;
        for (TopExp_Explorer shells(sewed, TopAbs_SHELL); shells.More(); shells.Next()) {
            solid_maker.Add(TopoDS::Shell(shells.Current()));
            ++shell_count;
        }
        if (shell_count == 0 || !solid_maker.IsDone()) {
            return 0;
        }
        TopoDS_Solid solid = solid_maker.Solid();
        BRepLib::OrientClosedSolid(solid);
        return occt_freeform::store_result(solid, true);
    });
}

} // extern "C"

#else

extern "C" {

uint64_t occt_bridge_revolve_profile_ex(
    const OcctProfileFrame3D*, const OcctProfileSegment2D*, int32_t,
    const double*, const double*, double, const OcctProfileAuxBuffer*) {
    const BridgeError error("revolve_profile");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_sweep_profile(const OcctProfileFrame3D*, const OcctProfileSegment2D*,
                                   int32_t, const double*, int32_t) {
    const BridgeError error("sweep_profile");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_sweep_curve_profile(const OcctProfileFrame3D*, const OcctProfileSegment2D*,
                                         int32_t, int32_t, const double*, int32_t, int32_t,
                                         int32_t, const double*, int32_t, const double*, int32_t) {
    const BridgeError error("sweep_curve_profile");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_sweep_curve_polygon(const double*, int32_t, int32_t, const double*, int32_t,
                                         int32_t, int32_t, const double*, int32_t, const double*,
                                         int32_t) {
    const BridgeError error("sweep_curve_polygon");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_loft_profiles(int32_t, const OcctProfileFrame3D*, const int32_t*,
                                  const OcctProfileSegment2D*, int32_t, int32_t) {
    const BridgeError error("loft_profiles");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_sweep_profile_loops_ex(
    const OcctProfileFrame3D*, const OcctProfileSegment2D*, int32_t,
    const int32_t*, const int32_t*, int32_t, const double*, int32_t, const OcctProfileAuxBuffer*) {
    const BridgeError error("sweep_profile_loops");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_sweep_curve_profile_loops_ex(
    const OcctProfileFrame3D*, const OcctProfileSegment2D*, int32_t,
    const int32_t*, const int32_t*, int32_t, int32_t, const double*, int32_t, int32_t,
    int32_t, const double*, int32_t, const double*, int32_t, const OcctProfileAuxBuffer*) {
    const BridgeError error("sweep_curve_profile_loops");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_loft_profiles_loops_ex(
    int32_t, const OcctProfileFrame3D*, const int32_t*, const int32_t*, const int32_t*, int32_t,
    const OcctProfileSegment2D*, int32_t, int32_t, const OcctProfileAuxBuffer*) {
    const BridgeError error("loft_profiles_loops");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_make_bspline_loft(int32_t, const int32_t*, const double*, int32_t, int32_t) {
    const BridgeError error("make_bspline_loft");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_draft_faces(uint64_t, double, const double*, const double*, const double*) {
    const BridgeError error("draft_faces");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_draft_selected_faces(uint64_t, double, const double*, const double*,
                                          const double*, const int32_t*, int32_t) {
    const BridgeError error("draft_selected_faces");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_variable_fillet(uint64_t, double, double) {
    const BridgeError error("variable_fillet");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_quad_grid_to_bspline_surface(int32_t, int32_t, const double*, double) {
    const BridgeError error("quad_grid_to_bspline_surface");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_sew_quad_grids(int32_t, const int32_t*, const int32_t*, const double*, double, int32_t) {
    const BridgeError error("sew_quad_grids");
    return error.no_handle(-4, "OCCT backend not enabled");
}

} // extern "C"

#endif

extern "C" {

uint64_t occt_bridge_revolve_profile(
    const OcctProfileFrame3D* frame, const OcctProfileSegment2D* segments, int32_t segment_count,
    const double axis_origin[3], const double axis_dir[3], double angle_deg) {
    return occt_bridge_revolve_profile_ex(
        frame, segments, segment_count, axis_origin, axis_dir, angle_deg, nullptr);
}

uint64_t occt_bridge_sweep_profile_loops(
    const OcctProfileFrame3D* frame,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    const double* path_xyz,
    int32_t path_count) {
    return occt_bridge_sweep_profile_loops_ex(
        frame, segments, total_segment_count, loop_segment_counts, loop_is_outer, loop_count,
        path_xyz, path_count, nullptr);
}

uint64_t occt_bridge_sweep_curve_profile_loops(
    const OcctProfileFrame3D* frame,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    int32_t curve_kind,
    const double* path_xyz,
    int32_t path_count,
    int32_t closed,
    int32_t has_start_tangent,
    const double* start_tangent,
    int32_t has_end_tangent,
    const double* end_tangent,
    int32_t keep_normal) {
    return occt_bridge_sweep_curve_profile_loops_ex(
        frame, segments, total_segment_count, loop_segment_counts, loop_is_outer, loop_count,
        curve_kind, path_xyz, path_count, closed, has_start_tangent, start_tangent,
        has_end_tangent, end_tangent, keep_normal, nullptr);
}

uint64_t occt_bridge_loft_profiles_loops(
    int32_t section_count,
    const OcctProfileFrame3D* frames,
    const int32_t* section_loop_counts,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t total_loop_count,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    int32_t ruled) {
    return occt_bridge_loft_profiles_loops_ex(
        section_count, frames, section_loop_counts, loop_segment_counts, loop_is_outer,
        total_loop_count, segments, total_segment_count, ruled, nullptr);
}

} // extern "C"
