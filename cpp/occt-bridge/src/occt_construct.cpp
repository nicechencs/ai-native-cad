// Native OCCT sketch-feature and primitive constructors: arbitrary-axis
// cylinders, polyline sweeps and polygon lofts.
//
// This private translation unit follows occt_bridge.cpp in the CMake unity
// group and reuses its handle registry, kernel lock and error reporting.
// Every constructor validates its inputs, builds exact B-Rep geometry and
// stores only a closed solid with positive volume; anything else is an
// explicit failure (handle 0 plus a thread-local error), never a fallback.
#include "occt_bridge.h"

#if defined(AI_NATIVE_CAD_HAS_OCCT)

#include "occt_profile_wire.h"

#include <BRepAlgoAPI_Cut.hxx>
#include <BRepAlgoAPI_Fuse.hxx>
#include <BRepBuilderAPI_MakeFace.hxx>
#include <BRepBuilderAPI_MakePolygon.hxx>
#include <BRepBuilderAPI_TransitionMode.hxx>
#include <BRepCheck_Analyzer.hxx>
#include <BRepLib.hxx>
#include <BRepOffsetAPI_MakePipeShell.hxx>
#include <BRepOffsetAPI_ThruSections.hxx>
#include <BRepPrimAPI_MakeCylinder.hxx>
#include <BRepPrimAPI_MakePrism.hxx>
#include <Precision.hxx>
#include <ShapeFix_Face.hxx>
#include <TopoDS.hxx>
#include <TopoDS_Wire.hxx>
#include <gp_Ax2.hxx>
#include <gp_Ax3.hxx>
#include <gp_Dir.hxx>
#include <gp_Pln.hxx>
#include <gp_Pnt.hxx>
#include <gp_Vec.hxx>

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <limits>
#include <vector>

namespace {
namespace occt_construct {

// Upper bound on vertex counts accepted through the ABI. It keeps index
// arithmetic far from overflow and rejects corrupted counts early.
constexpr int32_t kMaxPoints = 1 << 20;

bool finite3(const double* xyz) {
    return xyz && std::isfinite(xyz[0]) && std::isfinite(xyz[1]) && std::isfinite(xyz[2]);
}

// Closed polygon wire through `points`; rejects repeated consecutive points.
TopoDS_Wire closed_wire(const std::vector<gp_Pnt>& points) {
    if (points.size() < 3) return {};
    BRepBuilderAPI_MakePolygon polygon;
    for (std::size_t i = 0; i < points.size(); ++i) {
        const gp_Pnt& next = points[(i + 1) % points.size()];
        if (points[i].IsEqual(next, Precision::Confusion())) return {};
        polygon.Add(points[i]);
    }
    polygon.Close();
    return polygon.IsDone() ? polygon.Wire() : TopoDS_Wire{};
}

// Drop an explicitly repeated closing vertex.
int32_t open_count(const double* xy_pairs, int32_t count) {
    if (count > 3 && xy_pairs[0] == xy_pairs[2 * (count - 1)] &&
        xy_pairs[1] == xy_pairs[2 * (count - 1) + 1]) {
        return count - 1;
    }
    return count;
}

void orient_solid_outward(TopoDS_Shape* shape) {
    if (!shape || shape->IsNull()) return;
    if (shape->ShapeType() == TopAbs_SOLID) {
        TopoDS_Solid s = TopoDS::Solid(*shape);
        BRepLib::OrientClosedSolid(s);
        *shape = s;
        return;
    }
    for (TopExp_Explorer exp(*shape, TopAbs_SOLID); exp.More(); exp.Next()) {
        TopoDS_Solid s = TopoDS::Solid(exp.Current());
        BRepLib::OrientClosedSolid(s);
    }
}

void plane_basis(int32_t plane_code, gp_Dir* out_u, gp_Dir* out_n_uv) {
    switch (plane_code) {
        case 1: // XZ: map_plane_point(u, v) = (u, z0, v), u x v = (0, -1, 0)
            *out_u = gp_Dir(1.0, 0.0, 0.0);
            *out_n_uv = gp_Dir(0.0, -1.0, 0.0);
            return;
        case 2: // YZ: map_plane_point(u, v) = (z0, u, v), u x v = (1, 0, 0)
            *out_u = gp_Dir(0.0, 1.0, 0.0);
            *out_n_uv = gp_Dir(1.0, 0.0, 0.0);
            return;
        case 0: // XY: map_plane_point(u, v) = (u, v, z0), u x v = (0, 0, 1)
        default:
            *out_u = gp_Dir(1.0, 0.0, 0.0);
            *out_n_uv = gp_Dir(0.0, 0.0, 1.0);
            return;
    }
}

} // namespace occt_construct
} // namespace

extern "C" {

uint64_t occt_bridge_make_cylinder_axis(double diameter, double height, const double origin[3],
                                        const double axis[3]) {
    const BridgeError error("make_cylinder_axis");
    if (!std::isfinite(diameter) || !std::isfinite(height) || diameter <= 0.0 || height <= 0.0) {
        return error.no_handle(-1, "Cylinder diameter and height must be finite and positive");
    }
    if (!occt_construct::finite3(origin) || !occt_construct::finite3(axis)) {
        return error.no_handle(-1, "Cylinder origin and axis must contain three finite values");
    }
    const double length = std::hypot(axis[0], axis[1], axis[2]);
    if (!std::isfinite(length) || length <= 1.0e-12) {
        return error.no_handle(-1, "Cylinder axis must have a finite nonzero length");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const gp_Dir direction(axis[0] / length, axis[1] / length, axis[2] / length);
        // Deterministic seam: u = normalize(r x axis), r = |axis.z| < 0.9 ? +Z : +X,
        // the same frame the sketch/preview layer uses for this axis.
        const gp_Dir reference = std::abs(direction.Z()) < 0.9 ? gp_Dir(0.0, 0.0, 1.0)
                                                               : gp_Dir(1.0, 0.0, 0.0);
        const gp_Ax2 frame(gp_Pnt(origin[0], origin[1], origin[2]), direction,
                           reference.Crossed(direction));
        BRepPrimAPI_MakeCylinder builder(frame, 0.5 * diameter, height);
        builder.Build();
        if (!builder.IsDone()) {
            return error.no_handle(-3, "OCCT cylinder builder did not complete");
        }
        return error.handle_result(store_valid_solid(builder.Shape(), MeshOptions{}),
                                   "OCCT cylinder is not a valid closed solid");
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_sweep_polygon(const double* profile_xy, int32_t profile_count,
                                   const double* path_xyz, int32_t path_count) {
    const BridgeError error("sweep_polygon");
    if (!profile_xy || !path_xyz || profile_count < 3 || path_count < 2 ||
        profile_count > occt_construct::kMaxPoints || path_count > occt_construct::kMaxPoints) {
        return error.no_handle(-1, "Sweep needs a profile of at least 3 points and a path of at least 2");
    }
    const int32_t vertices = occt_construct::open_count(profile_xy, profile_count);
    if (!is_valid_polygon_params(0, profile_xy, vertices, 1.0)) {
        return error.no_handle(-1, "Sweep profile must be a finite polygon with nonzero area");
    }
    std::vector<gp_Pnt> path;
    path.reserve(static_cast<std::size_t>(path_count));
    for (int32_t i = 0; i < path_count; ++i) {
        const double* p = path_xyz + 3 * static_cast<std::size_t>(i);
        if (!occt_construct::finite3(p)) {
            return error.no_handle(-1, "Sweep path points must be finite");
        }
        path.emplace_back(p[0], p[1], p[2]);
        if (i > 0 && path[i].IsEqual(path[i - 1], Precision::Confusion())) {
            return error.no_handle(-1, "Sweep path has repeated consecutive points");
        }
    }
    if (path.size() > 2 && path.front().IsEqual(path.back(), Precision::Confusion())) {
        return error.no_handle(-1, "Closed sweep paths are not supported");
    }
    try {
        ActiveOcctOpGuard op_guard;
        const gp_Dir tangent(gp_Vec(path[0], path[1]));
        const gp_Dir reference = std::abs(tangent.Z()) < 0.9 ? gp_Dir(0.0, 0.0, 1.0)
                                                             : gp_Dir(1.0, 0.0, 0.0);
        const gp_Dir u = reference.Crossed(tangent);
        const gp_Dir v = tangent.Crossed(u);
        std::vector<gp_Pnt> profile;
        profile.reserve(static_cast<std::size_t>(vertices));
        for (int32_t i = 0; i < vertices; ++i) {
            const double x = profile_xy[2 * static_cast<std::size_t>(i)];
            const double y = profile_xy[2 * static_cast<std::size_t>(i) + 1];
            profile.push_back(path[0].Translated(gp_Vec(u) * x + gp_Vec(v) * y));
        }
        const TopoDS_Wire section = occt_construct::closed_wire(profile);
        if (section.IsNull()) return error.no_handle(-1, "Sweep profile has repeated consecutive points");

        BRepBuilderAPI_MakePolygon spine;
        for (const auto& point : path) spine.Add(point);
        if (!spine.IsDone()) return error.no_handle(-3, "OCCT could not build the sweep spine");

        BRepOffsetAPI_MakePipeShell pipe(spine.Wire());
        pipe.SetTransitionMode(BRepBuilderAPI_RightCorner);
        pipe.Add(section, Standard_False, Standard_False);
        build_with_bridge_progress(pipe, "sweep");
        if (!pipe.IsDone()) return error.no_handle(-3, "OCCT pipe-shell sweep did not complete");
        if (!pipe.MakeSolid()) return error.no_handle(-3, "OCCT could not close the sweep into a solid");
        return error.handle_result(store_valid_solid(pipe.Shape(), MeshOptions{}),
                                   "Sweep did not produce a valid closed solid (self-intersecting path?)");
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_loft_polygons(int32_t section_count, const int32_t* section_point_counts,
                                   const int32_t* plane_codes, const double* offsets,
                                   const double* xy_pairs, int32_t ruled) {
    const BridgeError error("loft_polygons");
    if (section_count < 2 || section_count > occt_construct::kMaxPoints || !section_point_counts ||
        !plane_codes || !offsets || !xy_pairs) {
        return error.no_handle(-1, "Loft needs at least two sections and non-null buffers");
    }
    std::vector<std::vector<gp_Pnt>> sections(static_cast<std::size_t>(section_count));
    std::size_t base = 0;
    for (int32_t s = 0; s < section_count; ++s) {
        const int32_t count = section_point_counts[s];
        if (count < 3 || count > occt_construct::kMaxPoints || !std::isfinite(offsets[s])) {
            return error.no_handle(-1, "Loft section needs at least 3 points and a finite offset");
        }
        const double* xy = xy_pairs + 2 * base;
        const int32_t vertices = occt_construct::open_count(xy, count);
        if (!is_valid_polygon_params(plane_codes[s], xy, vertices, 1.0)) {
            return error.no_handle(-1, "Loft section has an invalid plane, non-finite point or zero area");
        }
        auto& points = sections[static_cast<std::size_t>(s)];
        points.reserve(static_cast<std::size_t>(vertices));
        for (int32_t i = 0; i < vertices; ++i) {
            points.push_back(map_plane_point(plane_codes[s], xy[2 * static_cast<std::size_t>(i)],
                                             xy[2 * static_cast<std::size_t>(i) + 1], offsets[s]));
        }
        base += static_cast<std::size_t>(count);
    }
    try {
        ActiveOcctOpGuard op_guard;
        BRepOffsetAPI_ThruSections loft(Standard_True, ruled != 0, 1.0e-6);
        for (const auto& points : sections) {
            const TopoDS_Wire wire = occt_construct::closed_wire(points);
            if (wire.IsNull()) return error.no_handle(-1, "Loft section has repeated consecutive points");
            loft.AddWire(wire);
        }
        loft.Build();
        if (!loft.IsDone()) return error.no_handle(-3, "OCCT loft builder did not complete");
        return error.handle_result(store_valid_solid(loft.Shape(), MeshOptions{}),
                                   "Loft did not produce a valid closed solid");
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_extrude_profile_ex(
    int32_t plane_code,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    double offset_mm,
    double height,
    int32_t symmetric,
    const OcctProfileAuxBuffer* aux) {
    const BridgeError error("extrude_profile");
    if (plane_code < 0 || plane_code > 2 || !segments || !loop_segment_counts || !loop_is_outer) {
        return error.no_handle(-1, "Invalid profile extrusion plane or null buffer");
    }
    if (loop_count <= 0 || loop_count > occt_construct::kMaxPoints || total_segment_count <= 0 ||
        total_segment_count > occt_construct::kMaxPoints) {
        return error.no_handle(-1, "Profile extrusion requires positive bounded loop and segment counts");
    }
    if (!std::isfinite(offset_mm) || !std::isfinite(height) || std::abs(height) <= 1.0e-9) {
        return error.no_handle(-1, "Profile extrusion offset and height must be finite and height non-zero");
    }

    int64_t count_sum = 0;
    bool has_outer = false;
    for (int32_t i = 0; i < loop_count; ++i) {
        if (loop_segment_counts[i] <= 0) {
            return error.no_handle(-1, "Each profile loop must contain at least one segment");
        }
        count_sum += loop_segment_counts[i];
        if (loop_is_outer[i] != 0) has_outer = true;
    }
    if (count_sum != total_segment_count || !has_outer) {
        return error.no_handle(-1, "Profile loop segment counts do not sum to total or no outer loop is marked");
    }

    const double z0 = offset_mm + ((symmetric != 0) ? (-0.5 * height) : 0.0);

    try {
        ActiveOcctOpGuard op_guard;
        gp_Dir u_dir(1.0, 0.0, 0.0);
        gp_Dir n_uv(0.0, 0.0, 1.0);
        occt_construct::plane_basis(plane_code, &u_dir, &n_uv);
        const gp_Pln sketch_plane(gp_Ax3(map_plane_point(plane_code, 0.0, 0.0, z0), n_uv, u_dir));

        std::vector<occt_profile_wire::BuiltProfileLoop> outer_loops;
        std::vector<occt_profile_wire::BuiltProfileLoop> hole_loops;
        int32_t cursor = 0;

        for (int32_t l = 0; l < loop_count; ++l) {
            const int32_t seg_count = loop_segment_counts[l];
            const bool is_outer = (loop_is_outer[l] != 0);
            const OcctProfileSegment2D* loop_segs = segments + cursor;
            cursor += seg_count;

            occt_profile_wire::BuiltProfileLoop built{};
            if (!occt_profile_wire::build_profile_loop_2d(
                    error, sketch_plane, loop_segs, seg_count, aux, is_outer, &built)) {
                return 0;
            }

            if (is_outer) {
                outer_loops.push_back(std::move(built));
            } else {
                hole_loops.push_back(std::move(built));
            }
        }

        // Assign each hole to its smallest enclosing outer contour.
        std::vector<std::vector<std::size_t>> outer_holes(outer_loops.size());
        std::vector<std::size_t> orphan_holes;
        for (std::size_t hi = 0; hi < hole_loops.size(); ++hi) {
            std::size_t best_outer = outer_loops.size();
            double best_area = std::numeric_limits<double>::infinity();
            for (std::size_t oi = 0; oi < outer_loops.size(); ++oi) {
                if (outer_loops[oi].abs_area > hole_loops[hi].abs_area &&
                    outer_loops[oi].abs_area < best_area &&
                    occt_profile_wire::point_in_polygon_2d(hole_loops[hi].probe, outer_loops[oi].poly)) {
                    best_area = outer_loops[oi].abs_area;
                    best_outer = oi;
                }
            }
            if (best_outer < outer_loops.size()) {
                outer_holes[best_outer].push_back(hi);
            } else {
                orphan_holes.push_back(hi);
            }
        }

        const gp_Vec extrude_vec = map_plane_extrude_vec(plane_code, height);
        auto extrude_face_wire = [&](const TopoDS_Wire& outer_wire,
                                     const std::vector<std::size_t>* hole_indices) -> TopoDS_Shape {
            BRepBuilderAPI_MakeFace face_maker(sketch_plane, outer_wire, Standard_True);
            if (!face_maker.IsDone()) return {};
            if (hole_indices) {
                for (std::size_t hi : *hole_indices) {
                    face_maker.Add(hole_loops[hi].wire);
                    if (!face_maker.IsDone()) return {};
                }
            }
            ShapeFix_Face fix(face_maker.Face());
            fix.Perform();
            const TopoDS_Face fixed_face = fix.Face();
            if (fixed_face.IsNull()) return {};
            // Persist the planar pcurves on the section. The sweep copies
            // these to its caps and constructs the side-face geometry.
            for (TopExp_Explorer edges(fixed_face, TopAbs_EDGE); edges.More(); edges.Next()) {
                BRepLib::BuildPCurveForEdgeOnPlane(TopoDS::Edge(edges.Current()), fixed_face);
            }
            BRepPrimAPI_MakePrism prism(fixed_face, extrude_vec);
            prism.Build();
            if (!prism.IsDone()) return {};
            TopoDS_Shape body = prism.Shape();
            occt_construct::orient_solid_outward(&body);
            return body;
        };

        std::vector<TopoDS_Shape> bodies;
        bodies.reserve(outer_loops.size());
        for (std::size_t oi = 0; oi < outer_loops.size(); ++oi) {
            TopoDS_Shape body = extrude_face_wire(outer_loops[oi].wire, &outer_holes[oi]);
            if (body.IsNull()) {
                return error.no_handle(-3, "OCCT failed to extrude planar multi-loop face");
            }
            bodies.push_back(std::move(body));
        }

        TopoDS_Shape result = bodies[0];
        for (std::size_t bi = 1; bi < bodies.size(); ++bi) {
            BRepAlgoAPI_Fuse fuse;
            set_binary_shape_arguments(fuse, result, bodies[bi]);
            build_with_bridge_progress(fuse, "boolean_fuse");
            if (!fuse.IsDone() || fuse.Shape().IsNull()) {
                return error.no_handle(-3, "OCCT failed to union outer profile regions");
            }
            result = fuse.Shape();
        }
        for (std::size_t hi : orphan_holes) {
            TopoDS_Wire cw = hole_loops[hi].wire;
            cw.Reverse();
            TopoDS_Shape tool = extrude_face_wire(cw, nullptr);
            if (tool.IsNull()) continue;
            BRepAlgoAPI_Cut cut;
            set_binary_shape_arguments(cut, result, tool);
            build_with_bridge_progress(cut, "boolean_cut");
            if (!cut.IsDone() || cut.Shape().IsNull()) {
                return error.no_handle(-3, "OCCT failed to subtract nested profile cavity");
            }
            result = cut.Shape();
        }

        result = occt_profile_wire::convert_swept_splines(result, segments, total_segment_count, false);
        occt_construct::orient_solid_outward(&result);
        // The exact curve-on-surface check requires matching edge parameters.
        BRepLib::SameParameter(result, Precision::Confusion());
        if (!BRepCheck_Analyzer(result, Standard_True, Standard_False, Standard_True).IsValid()) {
            return error.no_handle(-3, "OCCT profile extrusion failed exact B-Rep validation");
        }
        return error.handle_result(store_valid_solid(result, MeshOptions{}),
                                   "OCCT profile extrusion did not produce a valid closed solid");
    } catch (...) {
        return error.handle_exception();
    }
}

} // extern "C"

#else

extern "C" {

uint64_t occt_bridge_extrude_profile_ex(
    int32_t, const OcctProfileSegment2D*, int32_t, const int32_t*, const int32_t*, int32_t,
    double, double, int32_t, const OcctProfileAuxBuffer*) {
    const BridgeError error("extrude_profile");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_make_cylinder_axis(double diameter, double height, const double origin[3],
                                        const double axis[3]) {
    const BridgeError error("make_cylinder_axis");
    const auto finite3 = [](const double* xyz) {
        return xyz && std::isfinite(xyz[0]) && std::isfinite(xyz[1]) && std::isfinite(xyz[2]);
    };
    if (!std::isfinite(diameter) || !std::isfinite(height) || diameter <= 0.0 || height <= 0.0 ||
        !finite3(origin) || !finite3(axis)) {
        return error.no_handle(-1, "Dimensions must be positive and all parameters finite");
    }
    const double length = std::hypot(axis[0], axis[1], axis[2]);
    if (!std::isfinite(length) || length <= 1.0e-12) {
        return error.no_handle(-1, "Cylinder axis must have a finite nonzero length");
    }
    const double r = 0.5 * diameter;
    constexpr double kPi = 3.14159265358979323846;
    OcctBridgeMetrics m{};
    m.watertight = 1;
    m.volume_mm3 = kPi * r * r * height;
    for (int i = 0; i < 3; ++i) {
        const double a = axis[i] / length;
        const double radial = r * std::sqrt(std::max(0.0, 1.0 - a * a));
        const double end = origin[i] + height * a;
        m.bbox.min[i] = std::min(origin[i], end) - radial;
        m.bbox.max[i] = std::max(origin[i], end) + radial;
    }
    m.face_count = 3;
    m.edge_count = 3;
    return store_mock_solid(m);
}

uint64_t occt_bridge_sweep_polygon(const double*, int32_t, const double*, int32_t) {
    const BridgeError error("sweep_polygon");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_loft_polygons(int32_t, const int32_t*, const int32_t*, const double*,
                                   const double*, int32_t) {
    const BridgeError error("loft_polygons");
    return error.no_handle(-4, "OCCT backend not enabled");
}

} // extern "C"

#endif

extern "C" {

uint64_t occt_bridge_extrude_profile(
    int32_t plane_code,
    const OcctProfileSegment2D* segments,
    int32_t total_segment_count,
    const int32_t* loop_segment_counts,
    const int32_t* loop_is_outer,
    int32_t loop_count,
    double offset_mm,
    double height,
    int32_t symmetric) {
    return occt_bridge_extrude_profile_ex(
        plane_code, segments, total_segment_count, loop_segment_counts, loop_is_outer, loop_count,
        offset_mm, height, symmetric, nullptr);
}

} // extern "C"
