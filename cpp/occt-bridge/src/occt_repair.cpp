// Solid recognition (`occt_bridge_inspect_solids`) and shared-face / missing-face
// B-Rep solid repair (`occt_bridge_repair_solids`).
//
// Follows occt_bridge.cpp in the CMake `bridge_registry` unity group and shares
// its handle registry, kernel lock, and error reporting.
#include "occt_bridge.h"
#include "occt_canonical.h"
#include "occt_repair.h"

#if defined(AI_NATIVE_CAD_HAS_OCCT)

#include <BOPAlgo_MakerVolume.hxx>
#include <BRepAdaptor_Curve.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <BRepBndLib.hxx>
#include <BRepBuilderAPI_Copy.hxx>
#include <BRepBuilderAPI_MakeFace.hxx>
#include <BRepBuilderAPI_Sewing.hxx>
#include <BRepCheck_Analyzer.hxx>
#include <BRepCheck_Shell.hxx>
#include <BRepExtrema_DistShapeShape.hxx>
#include <BRepGProp.hxx>
#include <BRepLib.hxx>
#include <BRepOffsetAPI_MakeFilling.hxx>
#include <BRepTools.hxx>
#include <BRepTools_Modification.hxx>
#include <BRepTools_Modifier.hxx>
#include <BRepTools_ReShape.hxx>
#include <BRepTools_WireExplorer.hxx>
#include <BRep_Builder.hxx>
#include <BRep_Tool.hxx>
#include <BRep_TVertex.hxx>
#include <Bnd_Box.hxx>
#include <GCPnts_AbscissaPoint.hxx>
#include <GProp_GProps.hxx>
#include <Geom2d_Curve.hxx>
#include <GeomAPI_ProjectPointOnSurf.hxx>
#include <GeomProjLib.hxx>
#include <Geom_Curve.hxx>
#include <Geom_Line.hxx>
#include <Geom_SurfaceOfRevolution.hxx>
#include <Geom_Surface.hxx>
#include <Geom_TrimmedCurve.hxx>
#include <NCollection_HSequence.hxx>
#include <NCollection_IndexedDataMap.hxx>
#include <NCollection_IndexedMap.hxx>
#include <NCollection_List.hxx>
#include <ShapeAnalysis_FreeBounds.hxx>
#include <ShapeFix_Edge.hxx>
#include <ShapeFix_Face.hxx>
#include <ShapeFix_Wire.hxx>
#include <ShapeBuild_ReShape.hxx>
#include <ShapeFix_Shape.hxx>
#include <ShapeFix_Solid.hxx>
#include <ShapeUpgrade_UnifySameDomain.hxx>
#include <TopExp.hxx>
#include <TopExp_Explorer.hxx>
#include <TopTools_ShapeMapHasher.hxx>
#include <TopoDS.hxx>
#include <TopoDS_Compound.hxx>
#include <TopoDS_Edge.hxx>
#include <TopoDS_Face.hxx>
#include <TopoDS_Iterator.hxx>
#include <TopoDS_Shell.hxx>
#include <TopoDS_Solid.hxx>
#include <TopoDS_Vertex.hxx>
#include <TopoDS_Wire.hxx>
#include <gp_Pln.hxx>
#include <gp_Pnt.hxx>
#include <gp_Pnt2d.hxx>
#include <gp_Vec.hxx>

#include <algorithm>
#include <charconv>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <map>
#include <numeric>
#include <queue>
#include <set>
#include <string>
#include <unordered_map>
#include <utility>
#include <vector>

namespace occt_repair {
namespace {

using ShapeMap = NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher>;
using ShapeList = NCollection_List<TopoDS_Shape>;
using EdgeFaceMap = NCollection_IndexedDataMap<TopoDS_Shape, ShapeList, TopTools_ShapeMapHasher>;
using RepairClock = std::chrono::steady_clock;
using RepairDeadline = RepairClock::time_point;

constexpr double kMinSolidVolume = 1.0e-6;
constexpr size_t kMaxRepairWorkFaces = 5000;

std::chrono::milliseconds repair_budget(const char* name, int64_t fallback_ms) {
#if defined(_MSC_VER)
    // Read a copy to avoid MSVC's deprecated getenv and its borrowed storage.
    char* value = nullptr;
    size_t length = 0;
    if (_dupenv_s(&value, &length, name) != 0) return std::chrono::milliseconds(fallback_ms);
    const std::unique_ptr<char, decltype(&std::free)> storage(value, &std::free);
#else
    const char* value = std::getenv(name);
#endif
    if (value) {
        int64_t parsed = 0;
        const char* end = value + std::strlen(value);
        const auto result = std::from_chars(value, end, parsed);
        if (result.ec == std::errc{} && result.ptr == end && parsed > 0) {
            return std::chrono::milliseconds(parsed);
        }
    }
    return std::chrono::milliseconds(fallback_ms);
}

RepairDeadline repair_deadline(std::chrono::milliseconds budget,
                               RepairDeadline limit = RepairDeadline::max()) {
    const auto now = RepairClock::now();
    if (now >= limit || budget >= std::chrono::duration_cast<std::chrono::milliseconds>(limit - now)) {
        return limit;
    }
    return now + budget;
}

using DeadlineProgressGuard = BridgeProgressGuard;

double repair_volume(const TopoDS_Shape& shape) {
    GProp_GProps props;
    BRepGProp::VolumeProperties(shape, props, Standard_True);
    return props.Mass();
}

bool positive_solid_volume(double volume) {
    return std::isfinite(volume) && volume > kMinSolidVolume;
}

bool conserves_solid_volume(double before, double after) {
    return positive_solid_volume(after) &&
           std::abs(after - before) <= std::max(before * 1.0e-3, 1.0e-2);
}

bool is_degenerate_planar_pancake(const TopoDS_Shape& body) {
    if (body.IsNull()) return true;
    ShapeMap fm;
    TopExp::MapShapes(body, TopAbs_FACE, fm);
    if (fm.Extent() >= 4) return false;
    if (fm.Extent() == 0) return true;
    for (int i = 1; i <= fm.Extent(); ++i) {
        const TopoDS_Face face = TopoDS::Face(fm(i));
        if (BRepAdaptor_Surface(face).GetType() != GeomAbs_Plane &&
            occt_canonical::surface_kind(face) != 0) {
            return false;
        }
    }
    return true;
}

class RepairDisjointSets {
public:
    size_t add() {
        const size_t id = parents_.size();
        parents_.push_back(id);
        return id;
    }

    size_t root(size_t id) {
        while (parents_[id] != id) {
            parents_[id] = parents_[parents_[id]];
            id = parents_[id];
        }
        return id;
    }

    void join(size_t a, size_t b) {
        a = root(a);
        b = root(b);
        parents_[std::max(a, b)] = std::min(a, b);
    }

private:
    std::vector<size_t> parents_;
};

bool is_boundary_use(const TopoDS_Shape& shape) {
    return shape.Orientation() == TopAbs_FORWARD || shape.Orientation() == TopAbs_REVERSED;
}

// Each edge use contributes two nodes. Join them at wire corners and pair
// corresponding ends across two-use edges, including the two sides of a seam.
struct PinchVertexTopology {
    struct EdgeUse {
        size_t endpoint[2]; // Endpoints of the forward edge, even for reversed uses.
        size_t face;
    };
    struct EdgeUses {
        int vertex[2]{};
        bool degenerate = false;
        std::vector<EdgeUse> uses;
    };
    struct VertexFans {
        size_t first = 0;
        int boundary_uses = 0;
        bool seen = false;
        bool disconnected = false;
    };

    ShapeMap faces, edges, vertices;
    RepairDisjointSets face_parts, fans;
    std::vector<EdgeUses> edge_uses;
    std::vector<VertexFans> vertex_fans;
    bool complete = true;

    explicit PinchVertexTopology(const TopoDS_Shape& shape,
                                 RepairDeadline deadline = RepairDeadline::max()) {
        TopExp::MapShapes(shape, TopAbs_FACE, faces);
        for (int i = 1; i <= faces.Extent(); ++i) {
            if (RepairClock::now() >= deadline) {
                complete = false;
                return;
            }
            const size_t face_id = face_parts.add();
            const auto face = TopoDS::Face(faces(i).Oriented(TopAbs_FORWARD));
            for (TopoDS_Iterator it(face); it.More(); it.Next()) {
                if (it.Value().ShapeType() == TopAbs_WIRE && is_boundary_use(it.Value())) {
                    add_wire(TopoDS::Wire(it.Value().Oriented(TopAbs_FORWARD)), face, face_id);
                }
            }
        }

        vertex_fans.resize(static_cast<size_t>(vertices.Extent()) + 1);
        for (const auto& edge : edge_uses) {
            if (!edge.degenerate && edge.uses.size() == 2) {
                const auto& first = edge.uses.front();
                const auto& second = edge.uses.back();
                face_parts.join(first.face, second.face);
                for (int end = 0; end < 2; ++end) {
                    fans.join(first.endpoint[end], second.endpoint[end]);
                }
            }
        }
        for (const auto& edge : edge_uses) {
            for (const auto& use : edge.uses) {
                for (int end = 0; end < 2; ++end) {
                    auto& vertex = vertex_fans[edge.vertex[end]];
                    const size_t fan = fans.root(use.endpoint[end]);
                    if (vertex.seen) vertex.disconnected |= vertex.first != fan;
                    else vertex.first = fan;
                    vertex.seen = true;
                    if (!edge.degenerate && edge.uses.size() == 1) ++vertex.boundary_uses;
                }
            }
        }
    }

    int32_t count() const {
        return static_cast<int32_t>(std::count_if(vertex_fans.begin(), vertex_fans.end(),
            [](const VertexFans& vertex) { return vertex.disconnected || vertex.boundary_uses > 2; }));
    }

private:
    void add_wire(const TopoDS_Wire& wire, const TopoDS_Face& face, size_t face_id) {
        struct WireUse {
            TopoDS_Edge edge;
            TopoDS_Vertex start, end;
        };
        std::vector<WireUse> ordered;
        auto add_use = [&](const TopoDS_Edge& edge) {
            TopoDS_Vertex start, end;
            TopExp::Vertices(edge, start, end, Standard_True);
            if (start.IsNull() || end.IsNull()) {
                complete = false;
                return;
            }
            ordered.push_back({edge, start, end});
        };
        for (TopoDS_Iterator it(wire); it.More(); it.Next()) {
            if (is_boundary_use(it.Value())) add_use(TopoDS::Edge(it.Value()));
        }
        if (ordered.empty()) return;

        // Preserve stored wire order when it already identifies repeated corners.
        // Some imported wires store their edges out of traversal order.
        const auto follows_wire = [&] {
            for (size_t i = 1; i < ordered.size(); ++i) {
                if (!ordered[i - 1].end.IsSame(ordered[i].start)) return false;
            }
            return true;
        };
        if (!follows_wire()) {
            auto stored = std::move(ordered);
            ordered.clear();
            for (BRepTools_WireExplorer it(wire, face); it.More(); it.Next()) add_use(it.Current());
            if (ordered.size() != stored.size() || !follows_wire()) {
                ordered = std::move(stored);
                complete = false;
            }
        }

        size_t first_start = 0;
        size_t previous_end = 0;
        for (size_t i = 0; i < ordered.size(); ++i) {
            const auto& use = ordered[i];
            const int start = vertices.Add(use.start);
            const int end = vertices.Add(use.end);
            const bool reversed = use.edge.Orientation() == TopAbs_REVERSED;
            const auto edge_id = static_cast<size_t>(edges.Add(use.edge)) - 1;
            if (edge_id == edge_uses.size()) {
                edge_uses.push_back({{reversed ? end : start, reversed ? start : end},
                                     BRep_Tool::Degenerated(use.edge), {}});
            }
            auto& edge = edge_uses[edge_id];
            const size_t start_fan = fans.add();
            const size_t end_fan = fans.add();
            edge.uses.push_back({{reversed ? end_fan : start_fan, reversed ? start_fan : end_fan}, face_id});
            if (edge.degenerate && start == end) fans.join(start_fan, end_fan);
            if (i == 0) first_start = start_fan;
            else if (ordered[i - 1].end.IsSame(use.start)) fans.join(previous_end, start_fan);
            previous_end = end_fan;
        }
        if (ordered.back().end.IsSame(ordered.front().start)) fans.join(previous_end, first_start);
    }
};

bool valid_watertight_solid(const TopoDS_Shape& shape) {
    return is_watertight(shape) && !is_degenerate_planar_pancake(shape) &&
           count_non_manifold_vertices(shape) == 0;
}

struct EdgeMultiplicityStats {
    int32_t edge_count = 0;
    int32_t free_edge_count = 0;
    int32_t manifold_edge_count = 0;
    int32_t non_manifold_edge_count = 0;
};

EdgeMultiplicityStats analyze_edge_multiplicity(const TopoDS_Shape& shape) {
    EdgeMultiplicityStats stats;
    EdgeFaceMap ef;
    TopExp::MapShapesAndUniqueAncestors(shape, TopAbs_EDGE, TopAbs_FACE, ef);
    stats.edge_count = ef.Extent();
    for (int i = 1; i <= ef.Extent(); ++i) {
        const TopoDS_Edge edge = TopoDS::Edge(ef.FindKey(i));
        if (BRep_Tool::Degenerated(edge)) continue;
        const ShapeList& faces = ef.FindFromIndex(i);
        const int cnt = faces.Extent();
        if (cnt == 1) {
            if (BRep_Tool::IsClosed(edge, TopoDS::Face(faces.First()))) {
                ++stats.manifold_edge_count;
            } else {
                ++stats.free_edge_count;
            }
        } else if (cnt == 2) {
            ++stats.manifold_edge_count;
        } else if (cnt >= 3) {
            ++stats.non_manifold_edge_count;
        }
    }
    return stats;
}

struct BodyTopoCounts {
    int32_t solids = 0;
    int32_t open_shells = 0;
    int32_t free_faces = 0;
    int32_t free_edges = 0;
    int32_t non_manifold_edges = 0;
};

void accumulate_body_counts(const TopoDS_Shape& shape, BodyTopoCounts& out) {
    if (shape.IsNull()) return;
    ShapeMap solids, shells, faces, owned_shells, owned_faces;
    TopExp::MapShapes(shape, TopAbs_SOLID, solids);
    TopExp::MapShapes(shape, TopAbs_SHELL, shells);
    TopExp::MapShapes(shape, TopAbs_FACE, faces);

    for (int i = 1; i <= solids.Extent(); ++i) {
        const TopoDS_Shape& sol = solids(i);
        TopExp::MapShapes(sol, TopAbs_SHELL, owned_shells);
        TopExp::MapShapes(sol, TopAbs_FACE, owned_faces);
        bool all_closed = true;
        bool has_shell = false;
        for (TopExp_Explorer exp(sol, TopAbs_SHELL); exp.More(); exp.Next()) {
            has_shell = true;
            const TopoDS_Shell sh = TopoDS::Shell(exp.Current());
            if (BRepCheck_Shell(sh).Closed() != BRepCheck_NoError || !has_manifold_edges(sh)) {
                all_closed = false;
                ++out.open_shells;
            }
        }
        if (has_shell && all_closed) {
            if (count_non_manifold_vertices(sol) != 0) {
                ++out.open_shells;
                continue;
            }
            GProp_GProps vp;
            BRepGProp::VolumeProperties(sol, vp, 1.0e-4, Standard_True);
            if (!is_degenerate_planar_pancake(sol) && std::isfinite(vp.Mass()) && vp.Mass() > 1.0e-6) {
                ++out.solids;
            } else {
                ++out.open_shells;
            }
        }
    }
    for (int i = 1; i <= shells.Extent(); ++i) {
        if (owned_shells.Contains(shells(i))) continue;
        TopExp::MapShapes(shells(i), TopAbs_FACE, owned_faces);
        const TopoDS_Shell sh = TopoDS::Shell(shells(i));
        bool positive_solid = false;
        if (!is_degenerate_planar_pancake(sh) && BRepCheck_Shell(sh).Closed() == BRepCheck_NoError &&
            has_manifold_edges(sh) && count_non_manifold_vertices(sh) == 0) {
            BRep_Builder b;
            TopoDS_Solid tmp;
            b.MakeSolid(tmp);
            b.Add(tmp, sh);
            GProp_GProps vp;
            BRepGProp::VolumeProperties(tmp, vp, 1.0e-4, Standard_True);
            positive_solid = std::isfinite(vp.Mass()) && std::abs(vp.Mass()) > 1.0e-6;
        }
        if (positive_solid) {
            ++out.solids;
        } else {
            ++out.open_shells;
        }
    }
    for (int i = 1; i <= faces.Extent(); ++i) {
        if (!owned_faces.Contains(faces(i))) {
            ++out.free_faces;
        }
    }
    const auto em = analyze_edge_multiplicity(shape);
    out.free_edges += em.free_edge_count;
    out.non_manifold_edges += em.non_manifold_edge_count;
}

void compute_shape_bbox(const TopoDS_Shape& shape, OcctBridgeBBox& out_box, int32_t face_hint = 0) {
    out_box = {};
    Bnd_Box box;
    if (face_hint > 250) {
        BRepBndLib::Add(shape, box);
    } else {
        BRepBndLib::AddOptimal(shape, box, Standard_False, Standard_False);
        if (box.IsVoid()) {
            BRepBndLib::Add(shape, box);
        }
    }
    if (!box.IsVoid()) {
        double xmin = 0.0, ymin = 0.0, zmin = 0.0, xmax = 0.0, ymax = 0.0, zmax = 0.0;
        box.Get(xmin, ymin, zmin, xmax, ymax, zmax);
        out_box.min[0] = xmin;
        out_box.min[1] = ymin;
        out_box.min[2] = zmin;
        out_box.max[0] = xmax;
        out_box.max[1] = ymax;
        out_box.max[2] = zmax;
    }
}

void transform_bbox_fast(const OcctBridgeBBox& local, const TopLoc_Location& world,
                         OcctBridgeBBox& out_box) {
    const gp_Trsf& tr = world.Transformation();
    double gmin[3]{std::numeric_limits<double>::infinity(),
                   std::numeric_limits<double>::infinity(),
                   std::numeric_limits<double>::infinity()};
    double gmax[3]{-std::numeric_limits<double>::infinity(),
                   -std::numeric_limits<double>::infinity(),
                   -std::numeric_limits<double>::infinity()};
    for (int ix = 0; ix < 2; ++ix) {
        const double x = ix == 0 ? local.min[0] : local.max[0];
        for (int iy = 0; iy < 2; ++iy) {
            const double y = iy == 0 ? local.min[1] : local.max[1];
            for (int iz = 0; iz < 2; ++iz) {
                const double z = iz == 0 ? local.min[2] : local.max[2];
                const gp_Pnt p = gp_Pnt(x, y, z).Transformed(tr);
                gmin[0] = std::min(gmin[0], p.X());
                gmin[1] = std::min(gmin[1], p.Y());
                gmin[2] = std::min(gmin[2], p.Z());
                gmax[0] = std::max(gmax[0], p.X());
                gmax[1] = std::max(gmax[1], p.Y());
                gmax[2] = std::max(gmax[2], p.Z());
            }
        }
    }
    for (int a = 0; a < 3; ++a) {
        out_box.min[a] = gmin[a];
        out_box.max[a] = gmax[a];
    }
}

struct PrototypeBodyTemplate {
    TopoDS_Shape local_shape;
    OcctSolidDescriptor local_desc{};
};

void extract_local_bodies(const TopoDS_Shape& shape, std::vector<PrototypeBodyTemplate>& out) {
    if (shape.IsNull()) return;
    ShapeMap solids, shells, faces, owned_shells, owned_faces;
    TopExp::MapShapes(shape, TopAbs_SOLID, solids);
    TopExp::MapShapes(shape, TopAbs_SHELL, shells);
    TopExp::MapShapes(shape, TopAbs_FACE, faces);

    auto add_body = [&](const TopoDS_Shape& body, int32_t kind) {
        PrototypeBodyTemplate tpl;
        tpl.local_shape = body;
        OcctSolidDescriptor& d = tpl.local_desc;
        d.topology_kind = kind;

        ShapeMap bf, bs;
        TopExp::MapShapes(body, TopAbs_FACE, bf);
        TopExp::MapShapes(body, TopAbs_SHELL, bs);
        d.face_count = bf.Extent();
        d.shell_count = bs.Extent();

        const auto em = analyze_edge_multiplicity(body);
        d.edge_count = em.edge_count;
        d.free_edge_count = em.free_edge_count;
        d.non_manifold_edge_count = em.non_manifold_edge_count;
        d.is_manifold = (em.non_manifold_edge_count == 0 && count_non_manifold_vertices(body) == 0) ? 1 : 0;

        for (int i = 1; i <= bf.Extent(); ++i) {
            const int32_t sk = occt_canonical::surface_kind(TopoDS::Face(bf(i)));
            switch (sk) {
                case 0: ++d.plane_face_count; break;
                case 1: ++d.cylinder_face_count; break;
                case 2: ++d.cone_face_count; break;
                case 3: ++d.sphere_face_count; break;
                case 4: ++d.torus_face_count; break;
                case 5: ++d.bspline_face_count; break;
                default: ++d.other_face_count; break;
            }
        }

        GProp_GProps surf_props;
        if (d.face_count > 128) {
            const double surf_eps = (d.face_count > 500) ? 1.0e-2 : 1.0e-3;
            BRepGProp::SurfaceProperties(body, surf_props, surf_eps, Standard_False);
        } else {
            BRepGProp::SurfaceProperties(body, surf_props);
        }
        if (std::isfinite(surf_props.Mass()) && surf_props.Mass() > 0.0) {
            d.surface_area_mm2 = surf_props.Mass();
        }

        const bool closed_topology =
            (kind == 0) && d.free_edge_count == 0 && d.non_manifold_edge_count == 0 &&
            d.shell_count > 0;
        // Full geometric BRepCheck_Analyzer is needed only for closed solids; for open shells
        // and giant free-face groups (tens of thousands of loose IGES faces), pure topological
        // checking avoids minutes of redundant curve-on-surface tolerance checks.
        const Standard_Boolean geom_controls =
            (closed_topology && d.face_count <= 5000) ? Standard_True : Standard_False;
        d.is_valid_brep = BRepCheck_Analyzer(body, geom_controls).IsValid() ? 1 : 0;
        if (closed_topology) {
            GProp_GProps vol_props;
            if (body.ShapeType() == TopAbs_SHELL) {
                BRep_Builder b;
                TopoDS_Solid tmp;
                b.MakeSolid(tmp);
                b.Add(tmp, TopoDS::Shell(body));
                BRepGProp::VolumeProperties(tmp, vol_props, 1.0e-4, Standard_True);
            } else {
                BRepGProp::VolumeProperties(body, vol_props, 1.0e-4, Standard_True);
            }
            if (!is_degenerate_planar_pancake(body) &&
                std::isfinite(vol_props.Mass()) && vol_props.Mass() > 1.0e-6) {
                d.volume_mm3 = vol_props.Mass();
            } else {
                // Reject zero-thickness or <4-face all-planar degenerate pancake shells
                // (e.g. 2-face planar slivers) so they are never classified/exported as solids.
                d.topology_kind = 1;
            }
        }
        d.is_watertight = (d.topology_kind == 0 && closed_topology && d.is_manifold == 1 && d.is_valid_brep == 1 &&
                           d.volume_mm3 > 1.0e-6)
                              ? 1
                              : 0;
        compute_shape_bbox(body, d.bbox, d.face_count);
        out.push_back(std::move(tpl));
    };

    for (int i = 1; i <= solids.Extent(); ++i) {
        const TopoDS_Shape& sol = solids(i);
        TopExp::MapShapes(sol, TopAbs_SHELL, owned_shells);
        TopExp::MapShapes(sol, TopAbs_FACE, owned_faces);
        bool all_closed = true;
        for (TopExp_Explorer exp(sol, TopAbs_SHELL); exp.More(); exp.Next()) {
            const TopoDS_Shell sh = TopoDS::Shell(exp.Current());
            if (BRepCheck_Shell(sh).Closed() != BRepCheck_NoError || !has_manifold_edges(sh)) {
                all_closed = false;
                break;
            }
        }
        add_body(sol, all_closed ? 0 : 1);
    }

    for (int i = 1; i <= shells.Extent(); ++i) {
        if (owned_shells.Contains(shells(i))) continue;
        TopExp::MapShapes(shells(i), TopAbs_FACE, owned_faces);
        const TopoDS_Shell sh = TopoDS::Shell(shells(i));
        const bool closed =
            BRepCheck_Shell(sh).Closed() == BRepCheck_NoError && has_manifold_edges(sh);
        add_body(sh, closed ? 0 : 1);
    }

    std::vector<TopoDS_Shape> unowned_faces;
    for (int i = 1; i <= faces.Extent(); ++i) {
        if (!owned_faces.Contains(faces(i))) {
            unowned_faces.push_back(faces(i));
        }
    }
    if (!unowned_faces.empty()) {
        add_body(combine_shapes(unowned_faces), 2);
    }
}

bool try_promote_shell_to_solid(const TopoDS_Shell& shell, double tol, double max_tol,
                                TopoDS_Solid& out_solid) {
    if (shell.IsNull() || is_degenerate_planar_pancake(shell)) return false;
    if (BRepCheck_Shell(shell).Closed() != BRepCheck_NoError || !has_manifold_edges(shell) ||
        count_non_manifold_vertices(shell) != 0) {
        return false;
    }
    auto make_oriented_solid = [](const TopoDS_Shell& sh) -> TopoDS_Solid {
        BRep_Builder builder;
        TopoDS_Solid sol;
        builder.MakeSolid(sol);
        builder.Add(sol, sh);
        BRepLib::OrientClosedSolid(sol);
        GProp_GProps props;
        BRepGProp::VolumeProperties(sol, props, Standard_True);
        if (std::isfinite(props.Mass()) && props.Mass() < 0.0) {
            TopoDS_Solid rev;
            builder.MakeSolid(rev);
            builder.Add(rev, sh.Reversed());
            BRepLib::OrientClosedSolid(rev);
            GProp_GProps rev_props;
            BRepGProp::VolumeProperties(rev, rev_props, Standard_True);
            if (std::isfinite(rev_props.Mass()) && rev_props.Mass() > 0.0) {
                return rev;
            }
        }
        return sol;
    };

    const TopoDS_Solid solid = make_oriented_solid(shell);
    const double before = repair_volume(solid);
    if (!positive_solid_volume(before)) return false;

    ShapeMap shell_faces;
    TopExp::MapShapes(shell, TopAbs_FACE, shell_faces);
    const bool can_heal = shell_faces.Extent() <= 500;
    try {
        bool excessive_tolerance = false;
        if (can_heal) {
            ShapeMap edges, vertices;
            TopExp::MapShapes(shell, TopAbs_EDGE, edges);
            TopExp::MapShapes(shell, TopAbs_VERTEX, vertices);
            double max_edge_vertex_tol = 0.0;
            double min_edge_len = std::numeric_limits<double>::infinity();
            for (int i = 1; i <= edges.Extent(); ++i) {
                const auto edge = TopoDS::Edge(edges(i));
                max_edge_vertex_tol = std::max(max_edge_vertex_tol, BRep_Tool::Tolerance(edge));
                TopLoc_Location loc;
                double first = 0.0, last = 0.0;
                if (BRep_Tool::Degenerated(edge) || BRep_Tool::Curve(edge, loc, first, last).IsNull()) continue;
                const double length = GCPnts_AbscissaPoint::Length(BRepAdaptor_Curve(edge));
                if (length > Precision::Confusion()) min_edge_len = std::min(min_edge_len, length);
            }
            for (int i = 1; i <= vertices.Extent(); ++i) {
                max_edge_vertex_tol = std::max(max_edge_vertex_tol,
                    BRep_Tool::Tolerance(TopoDS::Vertex(vertices(i))));
            }
            excessive_tolerance = max_edge_vertex_tol > std::max(0.02, max_tol) ||
                                  max_edge_vertex_tol > 0.25 * min_edge_len;
        }
        if (!excessive_tolerance && is_watertight(solid)) {
            out_solid = solid;
            return true;
        }
        if (!can_heal) return false;

        // The original shell may be stored or needed as a fallback.
        const TopoDS_Shape copy = BRepBuilderAPI_Copy(solid).Shape();
        BRepLib::SameParameter(copy, std::min(tol, 1.0e-3), Standard_True);
        ShapeFix_Shape fixer(copy);
        fixer.SetPrecision(tol);
        fixer.SetMaxTolerance(max_tol);
        fixer.FixSameParameterMode() = 1;
        fixer.FixFaceTool()->FixSmallAreaWireMode() = 1;
        fixer.FixWireTool()->FixDegeneratedMode() = 1;
        fixer.Perform();
        const TopoDS_Shape healed = fixer.Shape();
        if (healed.IsNull()) return false;

        TopoDS_Solid fixed;
        if (healed.ShapeType() == TopAbs_SOLID) {
            fixed = TopoDS::Solid(healed);
        } else if (healed.ShapeType() == TopAbs_SHELL) {
            fixed = make_oriented_solid(TopoDS::Shell(healed));
        } else {
            return false;
        }
        ShapeFix_Solid solid_fixer(fixed);
        solid_fixer.SetPrecision(tol);
        solid_fixer.SetMaxTolerance(max_tol);
        solid_fixer.Perform();
        const TopoDS_Shape result = solid_fixer.Solid();
        if (result.IsNull() || result.ShapeType() != TopAbs_SOLID) return false;
        fixed = TopoDS::Solid(result);
        BRepLib::OrientClosedSolid(fixed);
        if (valid_watertight_solid(fixed) && conserves_solid_volume(before, repair_volume(fixed))) {
            out_solid = fixed;
            return true;
        }
    } catch (...) {
    }
    return false;
}

// Split pinched face fans without sewing, which could weld their coincident vertices again.
// Adopt the result only if every face belongs to a valid recovered solid.
std::vector<TopoDS_Shape> split_pinch_shells(const TopoDS_Shape& shape, double tol,
                                           double max_tol, RepairDeadline deadline) {
    try {
        if (RepairClock::now() >= deadline || !has_manifold_edges(shape)) return {};
        PinchVertexTopology topology(shape, deadline);
        if (!topology.complete || topology.count() == 0 || RepairClock::now() >= deadline) return {};

        BRep_Builder builder;
        BRepTools_ReShape substitutions;
        std::map<size_t, TopoDS_Vertex> copies;
        for (size_t i = 0; i < topology.edge_uses.size(); ++i) {
            if (RepairClock::now() >= deadline) return {};
            const auto& uses = topology.edge_uses[i];
            TopoDS_Vertex replacements[2];
            for (int end = 0; end < 2; ++end) {
                const int vertex_id = uses.vertex[end];
                if (!topology.vertex_fans[vertex_id].disconnected) continue;
                const size_t fan = topology.fans.root(uses.uses.front().endpoint[end]);
                for (const auto& use : uses.uses) {
                    if (topology.fans.root(use.endpoint[end]) != fan) return {};
                }
                auto [copy, inserted] = copies.try_emplace(fan);
                if (inserted) {
                    const auto& vertex = topology.vertices(vertex_id);
                    copy->second = TopoDS::Vertex(vertex.EmptyCopied());
                    const auto from = Handle(BRep_TVertex)::DownCast(vertex.TShape());
                    const auto to = Handle(BRep_TVertex)::DownCast(copy->second.TShape());
                    to->ChangePoints() = from->Points();
                }
                replacements[end] = copy->second;
            }
            if (replacements[0].IsNull() && replacements[1].IsNull()) continue;

            const auto edge = TopoDS::Edge(topology.edges(static_cast<int>(i) + 1).Oriented(TopAbs_FORWARD));
            auto replacement = TopoDS::Edge(edge.EmptyCopied());
            for (TopoDS_Iterator it(edge); it.More(); it.Next()) {
                const auto& vertex = it.Value();
                TopoDS_Shape child = vertex;
                if (is_boundary_use(vertex)) {
                    const auto& split_vertex = replacements[vertex.Orientation() == TopAbs_REVERSED ? 1 : 0];
                    if (!split_vertex.IsNull()) child = split_vertex.Oriented(vertex.Orientation());
                }
                builder.Add(replacement, child);
            }
            replacement.Closed(BRep_Tool::IsClosed(replacement));
            substitutions.Replace(edge, replacement);
        }

        std::map<size_t, TopoDS_Shell> parts;
        for (int i = 1; i <= topology.faces.Extent(); ++i) {
            const size_t part = topology.face_parts.root(static_cast<size_t>(i) - 1);
            auto [it, inserted] = parts.try_emplace(part);
            if (inserted) builder.MakeShell(it->second);
            const TopoDS_Shape face = substitutions.Apply(topology.faces(i), TopAbs_EDGE);
            if (face.IsNull() || face.ShapeType() != TopAbs_FACE) return {};
            builder.Add(it->second, face);
        }

        // Shell flags on the input can be stale, so integrate its original faces directly.
        GProp_GProps before;
        BRepGProp::VolumeProperties(shape, before, Standard_False);
        double after = 0.0;
        std::vector<TopoDS_Shape> solids;
        for (auto& part : parts) {
            if (RepairClock::now() >= deadline) return {};
            auto& rebuilt = part.second;
            rebuilt.Closed(BRepCheck_Shell(rebuilt).Closed() == BRepCheck_NoError);
            TopoDS_Solid solid;
            if (!try_promote_shell_to_solid(rebuilt, tol, max_tol, solid)) return {};
            after += repair_volume(solid);
            solids.push_back(std::move(solid));
        }
        if (RepairClock::now() >= deadline || !std::isfinite(before.Mass()) ||
            !conserves_solid_volume(std::abs(before.Mass()), after)) return {};
        return solids;
    } catch (const Standard_Failure&) {
        return {};
    }
}

TopoDS_Shape filter_local_watertight_solids(const TopoDS_Shape& shape) {
    if (shape.IsNull()) return {};
    ShapeMap solids, owned_shells, shells;
    TopExp::MapShapes(shape, TopAbs_SOLID, solids);
    TopExp::MapShapes(shape, TopAbs_SHELL, shells);
    std::vector<TopoDS_Shape> kept;
    for (int i = 1; i <= solids.Extent(); ++i) {
        const TopoDS_Shape& solid = solids(i);
        TopExp::MapShapes(solid, TopAbs_SHELL, owned_shells);
        if (valid_watertight_solid(solid) && positive_solid_volume(repair_volume(solid))) {
            kept.push_back(solid);
        }
    }
    for (int i = 1; i <= shells.Extent(); ++i) {
        if (owned_shells.Contains(shells(i))) continue;
        TopoDS_Solid solid;
        if (try_promote_shell_to_solid(TopoDS::Shell(shells(i)), 0.01, 0.05, solid)) {
            kept.push_back(solid);
        }
    }
    return combine_shapes(kept);
}

// Compute 2D polygon and signed area of a closed wire projected onto a plane.
struct PlanarWire2D {
    TopoDS_Wire wire;
    gp_Pln plane;
    std::vector<gp_Pnt2d> poly;
    double abs_area = 0.0;
    bool from_shared_host = false;
};

bool project_wire_to_plane(const TopoDS_Wire& wire, const gp_Pln& plane, PlanarWire2D& out) {
    out.wire = wire;
    out.plane = plane;
    out.poly.clear();
    const gp_Ax3& ax = plane.Position();
    const gp_Pnt& origin = ax.Location();
    const gp_Dir& xdir = ax.XDirection();
    const gp_Dir& ydir = ax.YDirection();

    ShapeMap edges;
    TopExp::MapShapes(wire, TopAbs_EDGE, edges);
    if (edges.Extent() == 0) return false;

    // Walk edges in wire order using BRepTools_WireExplorer-like traversal via TopoDS_Iterator.
    std::vector<gp_Pnt> pts3d;
    for (TopoDS_Iterator it(wire); it.More(); it.Next()) {
        if (it.Value().ShapeType() != TopAbs_EDGE) continue;
        const TopoDS_Edge e = TopoDS::Edge(it.Value());
        if (BRep_Tool::Degenerated(e)) continue;
        try {
            BRepAdaptor_Curve c(e);
            const double u0 = c.FirstParameter();
            const double u1 = c.LastParameter();
            if (!std::isfinite(u0) || !std::isfinite(u1)) continue;
            const bool rev = (e.Orientation() == TopAbs_REVERSED);
            const int samples = (c.GetType() == GeomAbs_Line) ? 2 : 12;
            for (int k = 0; k < samples; ++k) {
                const double t = static_cast<double>(k) / static_cast<double>(samples);
                const double u = rev ? (u1 + (u0 - u1) * t) : (u0 + (u1 - u0) * t);
                pts3d.push_back(c.Value(u));
            }
        } catch (...) {
            return false;
        }
    }
    if (pts3d.size() < 3) return false;

    out.poly.reserve(pts3d.size());
    for (const gp_Pnt& p : pts3d) {
        const gp_Vec d(origin, p);
        out.poly.emplace_back(d.Dot(gp_Vec(xdir)), d.Dot(gp_Vec(ydir)));
    }
    double area2 = 0.0;
    const size_t n = out.poly.size();
    for (size_t i = 0; i < n; ++i) {
        const gp_Pnt2d& a = out.poly[i];
        const gp_Pnt2d& b = out.poly[(i + 1) % n];
        area2 += a.X() * b.Y() - b.X() * a.Y();
    }
    out.abs_area = 0.5 * std::abs(area2);
    return std::isfinite(out.abs_area) && out.abs_area > 1.0e-8;
}

bool point_in_poly_2d(const gp_Pnt2d& pt, const std::vector<gp_Pnt2d>& poly) {
    bool inside = false;
    const size_t n = poly.size();
    for (size_t i = 0, j = n - 1; i < n; j = i++) {
        const double xi = poly[i].X(), yi = poly[i].Y();
        const double xj = poly[j].X(), yj = poly[j].Y();
        const bool intersect = ((yi > pt.Y()) != (yj > pt.Y())) &&
            (pt.X() < (xj - xi) * (pt.Y() - yi) / ((yj - yi) + 1.0e-30) + xi);
        if (intersect) inside = !inside;
    }
    return inside;
}

bool wire_inside_wire_2d(const PlanarWire2D& inner, const PlanarWire2D& outer) {
    if (inner.abs_area >= outer.abs_area || inner.poly.empty()) return false;
    // Test multiple sample vertices to avoid edge-grazing ambiguity.
    int inside_votes = 0;
    const size_t step = std::max<size_t>(1, inner.poly.size() / 5);
    int total = 0;
    for (size_t i = 0; i < inner.poly.size() && total < 5; i += step, ++total) {
        if (point_in_poly_2d(inner.poly[i], outer.poly)) ++inside_votes;
    }
    return inside_votes * 2 > total;
}

bool planes_coplanar(const gp_Pln& a, const gp_Pln& b, double dist_tol) {
    const gp_Dir na = a.Axis().Direction();
    const gp_Dir nb = b.Axis().Direction();
    if (std::abs(na.Dot(nb)) < 0.9999) return false;
    return a.Distance(b.Axis().Location()) <= dist_tol;
}

struct RefFaceEntry {
    TopoDS_Face face;
    Bnd_Box bbox;
    bool is_planar = false;
    gp_Pln plane;
};

RefFaceEntry make_ref_face_entry(const TopoDS_Face& face, double tol_pad) {
    RefFaceEntry entry;
    entry.face = face;
    BRepBndLib::Add(entry.face, entry.bbox);
    entry.bbox.Enlarge(tol_pad);
    try {
        const BRepAdaptor_Surface surf(face);
        if (surf.GetType() == GeomAbs_Plane) {
            entry.is_planar = true;
            entry.plane = surf.Plane();
        }
    } catch (...) {
    }
    return entry;
}

std::vector<gp_Pnt> sample_wire_points(const TopoDS_Wire& wire, size_t max_points = 8) {
    std::vector<gp_Pnt> pts;
    ShapeMap edges;
    TopExp::MapShapes(wire, TopAbs_EDGE, edges);
    for (int i = 1; i <= edges.Extent() && pts.size() < max_points; ++i) {
        const TopoDS_Edge e = TopoDS::Edge(edges(i));
        if (BRep_Tool::Degenerated(e)) continue;
        try {
            BRepAdaptor_Curve c(e);
            const double u0 = c.FirstParameter();
            const double u1 = c.LastParameter();
            if (!std::isfinite(u0) || !std::isfinite(u1)) continue;
            pts.push_back(c.Value(u0));
            if (pts.size() < max_points) pts.push_back(c.Value(0.5 * (u0 + u1)));
        } catch (...) {
        }
    }
    return pts;
}

// Find an existing reference face (from another solid or shell) that contains
// all sampled points of `wire` within `tol`.
int find_matching_ref_face(const TopoDS_Wire& wire, const std::vector<RefFaceEntry>& refs,
                           const ShapeMap& exclude_faces, double tol) {
    if (refs.empty()) return -1;
    Bnd_Box wbb;
    BRepBndLib::Add(wire, wbb);
    if (wbb.IsVoid()) return -1;
    const auto pts = sample_wire_points(wire, 8);
    if (pts.empty()) return -1;

    int best_idx = -1;
    double best_dist = tol;
    BRep_Builder bb;
    for (size_t i = 0; i < refs.size(); ++i) {
        if (refs[i].bbox.IsOut(wbb)) continue;
        if (exclude_faces.Contains(refs[i].face)) continue;
        // Fast analytical planar pre-filter before calling BRepExtrema_DistShapeShape.
        if (refs[i].is_planar) {
            bool plane_ok = true;
            for (const gp_Pnt& pt : pts) {
                if (refs[i].plane.Distance(pt) > best_dist) {
                    plane_ok = false;
                    break;
                }
            }
            if (!plane_ok) continue;
        }
        double max_d = 0.0;
        bool ok = true;
        for (const gp_Pnt& pt : pts) {
            TopoDS_Vertex v;
            bb.MakeVertex(v, pt, 1.0e-7);
            BRepExtrema_DistShapeShape dss(v, refs[i].face);
            if (!dss.IsDone() || dss.NbSolution() == 0) {
                ok = false;
                break;
            }
            max_d = std::max(max_d, dss.Value());
            if (max_d > best_dist) {
                ok = false;
                break;
            }
        }
        if (ok && max_d <= best_dist) {
            best_dist = max_d;
            best_idx = static_cast<int>(i);
        }
    }
    return best_idx;
}

struct RepairCounters {
    int32_t duplicated_shared_faces = 0;
    int32_t synthesized_cap_faces = 0;
    int32_t canonical_faces_converted = 0;
};

// Stage 1a + 1b: Split non-manifold shared-face junctions (3-face / 4-face edges)
// into independent closed solids. Returns true if any non-manifold junctions existed.
// When no non-manifold edges exist, stores the already-sewn manifold shape in
// `out_presewed` (if provided) so Stage 2 does not run BRepBuilderAPI_Sewing twice.
bool split_non_manifold_shared_faces(
    const std::vector<TopoDS_Shape>& input_faces,
    double sew_tol,
    double max_tol,
    bool allow_maker_volume,
    bool local_tolerances_mode,
    std::vector<TopoDS_Shape>& out_solids,
    std::vector<TopoDS_Shape>& out_remaining_faces,
    RepairCounters& counters,
    TopoDS_Shape* out_presewed = nullptr,
    RepairDeadline deadline = RepairDeadline::max()) {
    out_remaining_faces.clear();
    if (out_presewed) out_presewed->Nullify();
    if (input_faces.empty() || RepairClock::now() >= deadline) return false;

    BRepBuilderAPI_Sewing nm_sew(sew_tol);
    nm_sew.SetNonManifoldMode(Standard_True);
    nm_sew.SetLocalTolerancesMode(local_tolerances_mode ? Standard_True : Standard_False);
    nm_sew.SetMaxTolerance(max_tol);
    for (const auto& f : input_faces) {
        if (RepairClock::now() >= deadline) return false;
        nm_sew.Add(BRepBuilderAPI_Copy(f).Shape());
    }
    {
        const DeadlineProgressGuard nm_progress(deadline);
        nm_sew.Perform(nm_progress.start());
    }
    if (RepairClock::now() >= deadline) return false;
    const TopoDS_Shape sewed = nm_sew.SewedShape();
    if (sewed.IsNull()) {
        out_remaining_faces = input_faces;
        return false;
    }

    ShapeMap sfaces;
    TopExp::MapShapes(sewed, TopAbs_FACE, sfaces);
    EdgeFaceMap ef;
    TopExp::MapShapesAndUniqueAncestors(sewed, TopAbs_EDGE, TopAbs_FACE, ef);

    int nm_edge_count = 0;
    const int nf = sfaces.Extent();
    std::vector<std::vector<int>> adj2(static_cast<size_t>(nf) + 1);
    std::vector<std::set<int>> face_nm_edges(static_cast<size_t>(nf) + 1);
    std::vector<int> face_free_edges(static_cast<size_t>(nf) + 1, 0);

    for (int e = 1; e <= ef.Extent(); ++e) {
        const TopoDS_Edge edge = TopoDS::Edge(ef.FindKey(e));
        if (BRep_Tool::Degenerated(edge)) continue;
        const ShapeList& fl = ef.FindFromIndex(e);
        const int cnt = fl.Extent();
        if (cnt == 1) {
            const int fi = sfaces.FindIndex(fl.First());
            if (!BRep_Tool::IsClosed(edge, TopoDS::Face(fl.First()))) {
                ++face_free_edges[fi];
            }
        } else if (cnt == 2) {
            const int f1 = sfaces.FindIndex(fl.First());
            const int f2 = sfaces.FindIndex(fl.Last());
            if (f1 != f2) {
                adj2[f1].push_back(f2);
                adj2[f2].push_back(f1);
            }
        } else if (cnt >= 3) {
            ++nm_edge_count;
            for (const auto& f : fl) {
                face_nm_edges[sfaces.FindIndex(f)].insert(e);
            }
        }
    }

    if (nm_edge_count == 0) {
        if (out_presewed) *out_presewed = sewed;
        out_remaining_faces = input_faces;
        return false;
    }

    // Partition faces into manifold-connected patches (connected ONLY via 2-face edges).
    std::vector<int> patch_of(static_cast<size_t>(nf) + 1, -1);
    struct Patch {
        std::vector<int> faces;
        std::set<int> nm_edges;
        int free_edges = 0;
        bool is_separator = false;
        bool resolved = false;
        int separator_uses = 0;
    };
    std::vector<Patch> patches;
    for (int f = 1; f <= nf; ++f) {
        if (patch_of[f] != -1) continue;
        const int pid = static_cast<int>(patches.size());
        Patch patch;
        std::queue<int> q;
        q.push(f);
        patch_of[f] = pid;
        while (!q.empty()) {
            const int u = q.front();
            q.pop();
            patch.faces.push_back(u);
            patch.free_edges += face_free_edges[u];
            patch.nm_edges.insert(face_nm_edges[u].begin(), face_nm_edges[u].end());
            for (int v : adj2[u]) {
                if (patch_of[v] == -1) {
                    patch_of[v] = pid;
                    q.push(v);
                }
            }
        }
        patches.push_back(std::move(patch));
    }

    // Map each non-manifold edge to the set of distinct patches incident to it.
    std::map<int, std::set<int>> edge_patches;
    for (size_t pid = 0; pid < patches.size(); ++pid) {
        for (int e : patches[pid].nm_edges) {
            edge_patches[e].insert(static_cast<int>(pid));
        }
    }

    // First, any patch with zero free edges and zero non-manifold edges is already closed.
    for (auto& patch : patches) {
        if (RepairClock::now() >= deadline) return false;
        if (patch.free_edges == 0 && patch.nm_edges.empty()) {
            BRepBuilderAPI_Sewing sew(sew_tol);
            sew.SetMaxTolerance(max_tol);
            for (int fi : patch.faces) sew.Add(BRepBuilderAPI_Copy(sfaces(fi)).Shape());
            {
                const DeadlineProgressGuard sew_progress(deadline);
                sew.Perform(sew_progress.start());
            }
            if (RepairClock::now() >= deadline) return false;
            ShapeMap shs;
            TopExp::MapShapes(sew.SewedShape(), TopAbs_SHELL, shs);
            bool all_ok = shs.Extent() > 0;
            std::vector<TopoDS_Shape> made;
            for (int si = 1; si <= shs.Extent(); ++si) {
                TopoDS_Solid sol;
                if (try_promote_shell_to_solid(TopoDS::Shell(shs(si)), sew_tol, max_tol, sol)) {
                    made.push_back(sol);
                } else {
                    all_ok = false;
                }
            }
            if (all_ok && !made.empty()) {
                for (auto& s : made) out_solids.push_back(std::move(s));
                patch.resolved = true;
            }
        }
    }

    // Also try sewing each individual body patch on its own if it already has all its
    // faces (e.g., 4-face contact between two complete touching solids like Patch #0 & #14
    // in AH4412 where every patch boundary edge occurs twice within the same patch!).
    for (size_t pid = 0; pid < patches.size(); ++pid) {
        auto& patch = patches[pid];
        if (RepairClock::now() >= deadline) return false;
        if (patch.resolved || patch.faces.size() < 4 || patch.free_edges > 0) continue;
        BRepBuilderAPI_Sewing sew(sew_tol);
        sew.SetMaxTolerance(max_tol);
        for (int fi : patch.faces) sew.Add(BRepBuilderAPI_Copy(sfaces(fi)).Shape());
        {
            const DeadlineProgressGuard sew_progress(deadline);
            sew.Perform(sew_progress.start());
        }
        if (RepairClock::now() >= deadline) return false;
        if (sew.NbFreeEdges() == 0 && sew.NbMultipleEdges() == 0) {
            ShapeMap shs;
            TopExp::MapShapes(sew.SewedShape(), TopAbs_SHELL, shs);
            bool all_ok = shs.Extent() > 0;
            std::vector<TopoDS_Shape> made;
            for (int si = 1; si <= shs.Extent(); ++si) {
                TopoDS_Solid sol;
                if (try_promote_shell_to_solid(TopoDS::Shell(shs(si)), sew_tol, max_tol, sol)) {
                    made.push_back(sol);
                } else {
                    all_ok = false;
                }
            }
            if (all_ok && !made.empty()) {
                for (auto& s : made) out_solids.push_back(std::move(s));
                patch.resolved = true;
            }
        }
    }

    // Identify shared separator patches: open patches whose non-manifold edges connect
    // >= 2 distinct unresolved body patches (e.g., the single shared face between 2 cubes,
    // or a multi-face shared partition between 2 touching bodies).
    for (size_t pid = 0; pid < patches.size(); ++pid) {
        auto& patch = patches[pid];
        if (patch.resolved || patch.nm_edges.empty() || patch.free_edges > 0) continue;
        std::set<int> neighbor_bodies;
        bool every_nm_edge_shared = true;
        for (int e : patch.nm_edges) {
            int other_count = 0;
            for (int op : edge_patches[e]) {
                if (op != static_cast<int>(pid) && !patches[op].resolved) {
                    neighbor_bodies.insert(op);
                    ++other_count;
                }
            }
            if (other_count < 2) {
                every_nm_edge_shared = false;
                break;
            }
        }
        // A separator patch is typically much smaller than the enclosing body shells
        // (1 face or a shared face strip) and every nm edge meets >= 2 other patches.
        if (every_nm_edge_shared && neighbor_bodies.size() >= 2) {
            patch.is_separator = true;
        }
    }

    // For each unresolved non-separator patch, attach fresh copies of all separator
    // patches whose non-manifold edges are subsets of (or overlap with) this body patch's
    // non-manifold boundary, then sew independently into a closed solid!
    for (size_t pid = 0; pid < patches.size(); ++pid) {
        auto& body = patches[pid];
        if (RepairClock::now() >= deadline) return false;
        if (body.resolved || body.is_separator || body.nm_edges.empty()) continue;

        std::vector<int> matched_seps;
        for (size_t sid = 0; sid < patches.size(); ++sid) {
            if (!patches[sid].is_separator) continue;
            // Check if all nm_edges of separator lie on body's nm_edges.
            bool all_on_body = true;
            for (int e : patches[sid].nm_edges) {
                if (!body.nm_edges.count(e)) {
                    all_on_body = false;
                    break;
                }
            }
            if (all_on_body) {
                matched_seps.push_back(static_cast<int>(sid));
            }
        }
        if (matched_seps.empty()) continue;

        BRepBuilderAPI_Sewing sew(sew_tol);
        sew.SetMaxTolerance(max_tol);
        for (int fi : body.faces) sew.Add(BRepBuilderAPI_Copy(sfaces(fi)).Shape());
        for (int sid : matched_seps) {
            for (int fi : patches[sid].faces) {
                sew.Add(BRepBuilderAPI_Copy(sfaces(fi)).Shape());
            }
        }
        {
            const DeadlineProgressGuard sew_progress(deadline);
            sew.Perform(sew_progress.start());
        }
        if (RepairClock::now() >= deadline) return false;
        if (sew.NbFreeEdges() == 0 && sew.NbMultipleEdges() == 0) {
            ShapeMap shs;
            TopExp::MapShapes(sew.SewedShape(), TopAbs_SHELL, shs);
            std::vector<TopoDS_Shape> made;
            bool all_ok = shs.Extent() > 0;
            for (int si = 1; si <= shs.Extent(); ++si) {
                TopoDS_Solid sol;
                if (try_promote_shell_to_solid(TopoDS::Shell(shs(si)), sew_tol, max_tol, sol)) {
                    made.push_back(sol);
                } else {
                    all_ok = false;
                }
            }
            if (all_ok && !made.empty()) {
                for (auto& s : made) out_solids.push_back(std::move(s));
                body.resolved = true;
                for (int sid : matched_seps) {
                    patches[sid].separator_uses += 1;
                }
            }
        }
    }

    // Account for duplicated shared separator faces and mark consumed separators resolved.
    for (auto& patch : patches) {
        if (patch.is_separator && patch.separator_uses > 0) {
            patch.resolved = true;
            if (patch.separator_uses > 1) {
                counters.duplicated_shared_faces +=
                    (patch.separator_uses - 1) * static_cast<int32_t>(patch.faces.size());
            }
        }
    }

    // Gather unresolved faces.
    std::vector<TopoDS_Shape> unresolved;
    bool unresolved_has_nm = false;
    for (const auto& patch : patches) {
        if (patch.resolved) continue;
        if (!patch.nm_edges.empty()) unresolved_has_nm = true;
        for (int fi : patch.faces) unresolved.push_back(sfaces(fi));
    }

    // Stage 1b: If complex touching-body non-manifold junctions still remain (e.g.,
    // 45-degree miter joints with overlapping 3-face and 4-face edges), run
    // BOPAlgo_MakerVolume on modest unresolved non-manifold clusters (bounded to
    // <= 400 faces to prevent O(N^2) intersection blowup on giant IGES components).
    if (RepairClock::now() >= deadline) return false;
    if (allow_maker_volume && unresolved_has_nm && !unresolved.empty() && unresolved.size() <= 400) {
        try {
            BOPAlgo_MakerVolume mv;
            mv.SetRunParallel(should_run_occt_parallel() ? Standard_True : Standard_False);
            mv.SetIntersect(Standard_True);
            mv.SetFuzzyValue(sew_tol);
            for (const auto& f : unresolved) {
                if (RepairClock::now() >= deadline) return false;
                mv.AddArgument(BRepBuilderAPI_Copy(f).Shape());
            }
            {
                const DeadlineProgressGuard mv_progress(deadline);
                mv.Perform(mv_progress.start());
            }
            if (RepairClock::now() >= deadline) return false;
            if (!mv.HasErrors() && !mv.Shape().IsNull()) {
                ShapeMap mv_solids;
                TopExp::MapShapes(mv.Shape(), TopAbs_SOLID, mv_solids);
                std::vector<TopoDS_Shape> valid_mv_solids;
                std::vector<RefFaceEntry> mv_solid_faces;
                for (int i = 1; i <= mv_solids.Extent(); ++i) {
                    TopoDS_Solid sol = TopoDS::Solid(mv_solids(i));
                    if (!is_watertight(sol)) {
                        ShapeFix_Solid sfs(sol);
                        sfs.SetPrecision(sew_tol);
                        sfs.SetMaxTolerance(max_tol);
                        sfs.Perform();
                        if (!sfs.Solid().IsNull() && sfs.Solid().ShapeType() == TopAbs_SOLID) {
                            sol = TopoDS::Solid(sfs.Solid());
                        }
                    }
                    GProp_GProps vp;
                    BRepGProp::VolumeProperties(sol, vp, Standard_True);
                    if (valid_watertight_solid(sol) && positive_solid_volume(vp.Mass())) {
                        valid_mv_solids.push_back(sol);
                        ShapeMap sf;
                        TopExp::MapShapes(sol, TopAbs_FACE, sf);
                        for (int fi = 1; fi <= sf.Extent(); ++fi) {
                            RefFaceEntry entry;
                            entry.face = TopoDS::Face(sf(fi));
                            BRepBndLib::Add(entry.face, entry.bbox);
                            entry.bbox.Enlarge(max_tol * 2.0);
                            mv_solid_faces.push_back(std::move(entry));
                        }
                    }
                }
                if (!valid_mv_solids.empty()) {
                    // Check how many unresolved input faces are now represented in the
                    // recovered solids; keep any uncovered faces for Stage 2/3.
                    std::vector<TopoDS_Shape> still_left;
                    BRep_Builder bb;
                    for (const auto& f : unresolved) {
                        GProp_GProps sp;
                        BRepGProp::SurfaceProperties(f, sp);
                        const gp_Pnt c = sp.CentreOfMass();
                        bool covered = false;
                        TopoDS_Vertex v;
                        bb.MakeVertex(v, c, 1.0e-7);
                        for (const auto& rf : mv_solid_faces) {
                            if (rf.bbox.IsOut(c)) continue;
                            BRepExtrema_DistShapeShape dss(v, rf.face);
                            if (dss.IsDone() && dss.NbSolution() > 0 && dss.Value() <= max_tol * 2.0) {
                                covered = true;
                                break;
                            }
                        }
                        if (!covered) still_left.push_back(f);
                    }
                    // Accept MakerVolume result if it recovered valid solids and reduced face count.
                    if (still_left.size() < unresolved.size()) {
                        for (auto& s : valid_mv_solids) out_solids.push_back(std::move(s));
                        if (valid_mv_solids.size() >= 2) {
                            // Count shared faces split across recovered solids.
                            counters.duplicated_shared_faces +=
                                static_cast<int32_t>(valid_mv_solids.size() - 1);
                        }
                        unresolved = std::move(still_left);
                    }
                }
            }
        } catch (...) {
            // Keep unresolved faces for Stage 2/3 fallback.
        }
    }

    out_remaining_faces = std::move(unresolved);
    return true;
}

// Stage 3: Reconstruct missing faces on an open shell from its closed free-edge wires
// (supporting shared faces from reference bodies, coplanar outer+inner hole loops,
// curved host faces, and plate filling), then re-sew and promote to solid.
bool try_cap_and_close_open_shell(
    const TopoDS_Shell& shell,
    const std::vector<RefFaceEntry>& ref_faces,
    double sew_tol,
    double max_tol,
    TopoDS_Shape& out_repaired,
    int32_t& out_shared_caps,
    int32_t& out_synth_caps,
    RepairDeadline deadline = RepairDeadline::max()) {
    out_shared_caps = 0;
    out_synth_caps = 0;
    if (RepairClock::now() >= deadline) return false;

    ShapeMap sh_faces;
    TopExp::MapShapes(shell, TopAbs_FACE, sh_faces);
    EdgeFaceMap ef;
    TopExp::MapShapesAndUniqueAncestors(shell, TopAbs_EDGE, TopAbs_FACE, ef);

    Handle(NCollection_HSequence<TopoDS_Shape>) free_edges = new NCollection_HSequence<TopoDS_Shape>();
    for (int i = 1; i <= ef.Extent(); ++i) {
        const TopoDS_Edge e = TopoDS::Edge(ef.FindKey(i));
        if (BRep_Tool::Degenerated(e)) continue;
        const ShapeList& fl = ef.FindFromIndex(i);
        if (fl.Extent() == 1 && !BRep_Tool::IsClosed(e, TopoDS::Face(fl.First()))) {
            free_edges->Append(e);
        }
    }
    if (free_edges->IsEmpty()) return false;

    const double connect_tol = std::max(sew_tol * 2.0, std::min(max_tol, 0.05));
    Handle(NCollection_HSequence<TopoDS_Shape>) wires;
    ShapeAnalysis_FreeBounds::ConnectEdgesToWires(free_edges, connect_tol, Standard_False, wires);
    if (wires.IsNull() || wires->IsEmpty()) return false;

    std::vector<TopoDS_Wire> closed_wires;
    std::vector<std::vector<gp_Pnt>> wire_pts;
    std::vector<Bnd_Box> wire_bbs;
    for (int wi = 1; wi <= wires->Length(); ++wi) {
        const TopoDS_Wire w = TopoDS::Wire(wires->Value(wi));
        TopoDS_Vertex vf, vl;
        TopExp::Vertices(w, vf, vl);
        const bool closed = BRep_Tool::IsClosed(w) ||
            (!vf.IsNull() && !vl.IsNull() && BRep_Tool::Pnt(vf).Distance(BRep_Tool::Pnt(vl)) <= connect_tol);
        if (!closed) continue;
        Bnd_Box wbb;
        BRepBndLib::Add(w, wbb);
        if (wbb.IsVoid()) continue;
        auto pts = sample_wire_points(w, 8);
        if (pts.empty()) continue;
        closed_wires.push_back(w);
        wire_pts.push_back(std::move(pts));
        wire_bbs.push_back(wbb);
    }
    if (closed_wires.empty() || closed_wires.size() > 64) return false;

    Bnd_Box shell_bb;
    for (const auto& wbb : wire_bbs) shell_bb.Add(wbb);
    const double match_tol = std::max(sew_tol * 2.0, max_tol);
    if (!shell_bb.IsVoid()) shell_bb.Enlarge(match_tol);

    // Pre-filter ref_faces to only the faces whose bbox touches this open shell's
    // free-wire bounds (turns O(S * R * W) into O(S * R_local * W) on huge IGES assemblies).
    std::vector<RefFaceEntry> local_refs;
    local_refs.reserve(64);
    for (const auto& ref : ref_faces) {
        if (sh_faces.Contains(ref.face)) continue;
        if (!shell_bb.IsVoid() && ref.bbox.IsOut(shell_bb)) continue;
        local_refs.push_back(ref);
        if (local_refs.size() >= 256) break;
    }

    std::vector<PlanarWire2D> planar_wires;
    std::vector<TopoDS_Shape> direct_caps;
    int32_t direct_shared_caps = 0;
    int32_t direct_synth_caps = 0;
    std::vector<bool> wire_consumed(closed_wires.size(), false);

    // Exact shared-face recovery pass (handles curved multi-loop faces such as a
    // full cylindrical/conical/toroidal wall bounded by 2 circular free rims, as well
    // as exact-match curved patches where every boundary edge of the host face coincides
    // with the matched open wires).
    if (!local_refs.empty()) {
        BRep_Builder bb;
        for (const auto& ref : local_refs) {
            if (RepairClock::now() >= deadline) return false;
            std::vector<size_t> matched_wires;
            for (size_t k = 0; k < closed_wires.size(); ++k) {
                if (wire_consumed[k]) continue;
                if (ref.bbox.IsOut(wire_bbs[k])) continue;
                if (ref.is_planar) {
                    bool plane_ok = true;
                    for (const gp_Pnt& pt : wire_pts[k]) {
                        if (ref.plane.Distance(pt) > match_tol) {
                            plane_ok = false;
                            break;
                        }
                    }
                    if (!plane_ok) continue;
                }
                bool on_face = true;
                for (const gp_Pnt& pt : wire_pts[k]) {
                    TopoDS_Vertex v;
                    bb.MakeVertex(v, pt, 1.0e-7);
                    BRepExtrema_DistShapeShape dss(v, ref.face);
                    if (!dss.IsDone() || dss.NbSolution() == 0 || dss.Value() > match_tol) {
                        on_face = false;
                        break;
                    }
                }
                if (on_face) {
                    matched_wires.push_back(k);
                }
            }
            if (matched_wires.empty()) continue;
            // Require either multi-wire match (e.g. cylinder/cone wall with 2 rims or planar
            // face with holes) or a non-planar curved single-wire exact match.
            if (matched_wires.size() == 1 && ref.is_planar) continue;

            // Bidirectional boundary verification: every non-seam, non-degenerate edge
            // midpoint of `ref.face` must lie on the union of `matched_wires`.
            TopoDS_Compound wire_union;
            bb.MakeCompound(wire_union);
            for (size_t k : matched_wires) bb.Add(wire_union, closed_wires[k]);

            ShapeMap ref_edges;
            TopExp::MapShapes(ref.face, TopAbs_EDGE, ref_edges);
            bool boundary_matches = ref_edges.Extent() > 0;
            int checked_edges = 0;
            for (int ei = 1; ei <= ref_edges.Extent() && boundary_matches; ++ei) {
                const TopoDS_Edge re = TopoDS::Edge(ref_edges(ei));
                if (BRep_Tool::Degenerated(re) || BRep_Tool::IsClosed(re, ref.face)) continue;
                try {
                    BRepAdaptor_Curve rc(re);
                    const double u0 = rc.FirstParameter();
                    const double u1 = rc.LastParameter();
                    if (!std::isfinite(u0) || !std::isfinite(u1)) {
                        boundary_matches = false;
                        break;
                    }
                    const gp_Pnt mid = rc.Value(0.5 * (u0 + u1));
                    TopoDS_Vertex mv;
                    bb.MakeVertex(mv, mid, 1.0e-7);
                    BRepExtrema_DistShapeShape dss(mv, wire_union);
                    if (!dss.IsDone() || dss.NbSolution() == 0 || dss.Value() > match_tol) {
                        boundary_matches = false;
                        break;
                    }
                    ++checked_edges;
                } catch (...) {
                    boundary_matches = false;
                    break;
                }
            }
            if (boundary_matches && checked_edges > 0) {
                direct_caps.push_back(BRepBuilderAPI_Copy(ref.face).Shape());
                ++direct_shared_caps;
                for (size_t k : matched_wires) wire_consumed[k] = true;
            }
        }
    }

    for (size_t wi = 0; wi < closed_wires.size(); ++wi) {
        if (wire_consumed[wi]) continue;
        const TopoDS_Wire& w = closed_wires[wi];

        // First check if this closed free boundary lies directly on an existing face
        // of another solid/shell (the 2-bodies-sharing-1-face case!).
        const int host_idx = find_matching_ref_face(w, local_refs, sh_faces, match_tol);
        bool handled = false;
        if (host_idx >= 0) {
            const TopoDS_Face& host = local_refs[host_idx].face;
            const BRepAdaptor_Surface host_surf(host);
            const auto canon = occt_canonical::classify_face(host, host_surf);
            if (canon.surface_kind == 0) {
                gp_Pln pln(gp_Pnt(canon.origin_or_center[0], canon.origin_or_center[1], canon.origin_or_center[2]),
                           gp_Dir(canon.normal_or_axis[0], canon.normal_or_axis[1], canon.normal_or_axis[2]));
                PlanarWire2D pw;
                if (project_wire_to_plane(w, pln, pw)) {
                    pw.from_shared_host = true;
                    planar_wires.push_back(std::move(pw));
                    handled = true;
                }
            } else {
                // Curved shared host face (cylinder/cone/sphere/torus/BSpline): trim a copy
                // of the exact supporting Geom_Surface with the free boundary wire!
                try {
                    TopLoc_Location loc;
                    Handle(Geom_Surface) s = BRep_Tool::Surface(host, loc);
                    if (!s.IsNull()) {
                        Handle(Geom_Surface) s_copy =
                            Handle(Geom_Surface)::DownCast(s->Transformed(loc.Transformation()));
                        if (!s_copy.IsNull()) {
                            BRepBuilderAPI_MakeFace mf(s_copy, w, Standard_True);
                            if (mf.IsDone() && !mf.Face().IsNull()) {
                                ShapeFix_Face sff(mf.Face());
                                sff.SetPrecision(sew_tol);
                                sff.SetMaxTolerance(max_tol);
                                sff.Perform();
                                const TopoDS_Face fixed = sff.Face();
                                GProp_GProps sp;
                                BRepGProp::SurfaceProperties(fixed, sp);
                                if (std::isfinite(sp.Mass()) && sp.Mass() > 1.0e-8) {
                                    direct_caps.push_back(fixed);
                                    ++direct_shared_caps;
                                    handled = true;
                                }
                            }
                        }
                    }
                } catch (...) {
                }
            }
        }
        if (handled) continue;

        // Try planar face construction directly from the closed wire.
        try {
            BRepBuilderAPI_MakeFace mf(w, Standard_True);
            if (mf.IsDone() && !mf.Face().IsNull()) {
                const BRepAdaptor_Surface surf(mf.Face());
                if (surf.GetType() == GeomAbs_Plane) {
                    PlanarWire2D pw;
                    if (project_wire_to_plane(w, surf.Plane(), pw)) {
                        pw.from_shared_host = false;
                        planar_wires.push_back(std::move(pw));
                        continue;
                    }
                }
            }
        } catch (...) {
        }

        // Non-planar closed loop fallback: fast bounded C0 plate filling on simple
        // 2..4-edge non-planar loops of modest open shells (avoids pathological Plate
        // solver stalls on twisted multi-edge BSpline contours in giant IGES assemblies).
        ShapeMap we;
        TopExp::MapShapes(w, TopAbs_EDGE, we);
        if (sh_faces.Extent() <= 64 && we.Extent() >= 2 && we.Extent() <= 4) {
            try {
                BRepOffsetAPI_MakeFilling fill(2, 8, 2, Standard_False, sew_tol, max_tol);
                for (int ei = 1; ei <= we.Extent(); ++ei) {
                    fill.Add(TopoDS::Edge(we(ei)), GeomAbs_C0);
                }
                fill.Build();
                if (fill.IsDone() && !fill.Shape().IsNull()) {
                    GProp_GProps sp;
                    BRepGProp::SurfaceProperties(fill.Shape(), sp);
                    if (std::isfinite(sp.Mass()) && sp.Mass() > 1.0e-8) {
                        direct_caps.push_back(fill.Shape());
                        ++direct_synth_caps;
                    }
                }
            } catch (...) {
            }
        }
    }

    // Group coplanar closed wires so outer boundaries + inner hole loops form ONE face
    // with holes preserved (never overlapping disks!).
    std::vector<bool> used_pw(planar_wires.size(), false);
    const double coplanar_tol = std::max(sew_tol * 2.0, std::min(max_tol, 0.05));
    for (size_t i = 0; i < planar_wires.size(); ++i) {
        if (used_pw[i]) continue;
        used_pw[i] = true;
        std::vector<PlanarWire2D> group;
        group.push_back(planar_wires[i]);
        const gp_Pln ref_pln = planar_wires[i].plane;
        for (size_t j = i + 1; j < planar_wires.size(); ++j) {
            if (used_pw[j]) continue;
            if (planes_coplanar(ref_pln, planar_wires[j].plane, coplanar_tol)) {
                PlanarWire2D reprojected;
                if (project_wire_to_plane(planar_wires[j].wire, ref_pln, reprojected)) {
                    reprojected.from_shared_host = planar_wires[j].from_shared_host;
                    group.push_back(std::move(reprojected));
                    used_pw[j] = true;
                }
            }
        }

        // Sort largest area first so outer wires precede inner hole wires.
        std::sort(group.begin(), group.end(), [](const PlanarWire2D& a, const PlanarWire2D& b) {
            return a.abs_area > b.abs_area;
        });

        // Compute immediate parent in containment hierarchy.
        std::vector<int> parent(group.size(), -1);
        std::vector<int> depth(group.size(), 0);
        for (size_t k = 0; k < group.size(); ++k) {
            for (int p = static_cast<int>(k) - 1; p >= 0; --p) {
                if (wire_inside_wire_2d(group[k], group[p])) {
                    parent[k] = p;
                    depth[k] = depth[p] + 1;
                    break;
                }
            }
        }

        for (size_t k = 0; k < group.size(); ++k) {
            if (depth[k] % 2 != 0) continue; // Inner hole wire; attached to its outer parent.
            try {
                BRepBuilderAPI_MakeFace mf(ref_pln, group[k].wire, Standard_True);
                if (!mf.IsDone() || mf.Face().IsNull()) continue;
                TopoDS_Face face = mf.Face();
                bool any_shared = group[k].from_shared_host;
                BRep_Builder builder;
                for (size_t c = k + 1; c < group.size(); ++c) {
                    if (parent[c] == static_cast<int>(k)) {
                        builder.Add(face, group[c].wire);
                        any_shared = any_shared || group[c].from_shared_host;
                    }
                }
                // Always normalize wire orientation on synthesized planar caps (even without holes)
                // so reversed free-edge wires cannot create inverted infinite/negative-area faces.
                ShapeFix_Face sff(face);
                sff.SetPrecision(sew_tol);
                sff.SetMaxTolerance(max_tol);
                sff.FixOrientationMode() = 1;
                sff.Perform();
                if (!sff.Face().IsNull()) face = sff.Face();
                GProp_GProps sp;
                BRepGProp::SurfaceProperties(face, sp);
                const gp_XYZ com = sp.CentreOfMass().XYZ();
                if (std::isfinite(sp.Mass()) && sp.Mass() > 1.0e-8 &&
                    std::isfinite(com.X()) && std::isfinite(com.Y()) && std::isfinite(com.Z()) &&
                    BRepCheck_Analyzer(face).IsValid()) {
                    direct_caps.push_back(face);
                    if (any_shared) ++direct_shared_caps;
                    else ++direct_synth_caps;
                }
            } catch (...) {
            }
        }
    }

    if (direct_caps.empty()) return false;

    // Re-sew the open shell with all synthesized/recovered cap faces.
    auto attempt_resew = [&](double tol, double mtol) -> TopoDS_Shape {
        BRepBuilderAPI_Sewing resew(tol);
        resew.SetMaxTolerance(mtol);
        resew.Add(BRepBuilderAPI_Copy(shell).Shape());
        for (const auto& cap : direct_caps) {
            resew.Add(BRepBuilderAPI_Copy(cap).Shape());
        }
        const DeadlineProgressGuard resew_progress(deadline);
        resew.Perform(resew_progress.start());
        return resew.SewedShape();
    };

    const int32_t before_free = free_edges->Length();
    TopoDS_Shape best_result;
    int32_t best_free = before_free;
    bool best_closed = false;

    for (const double try_tol : {sew_tol, std::max(sew_tol, max_tol)}) {
        if (RepairClock::now() >= deadline) return false;
        const TopoDS_Shape sewed = attempt_resew(try_tol, std::max(try_tol, max_tol));
        if (RepairClock::now() >= deadline) return false;
        if (sewed.IsNull()) continue;
        ShapeMap rshells;
        TopExp::MapShapes(sewed, TopAbs_SHELL, rshells);
        std::vector<TopoDS_Shape> parts;
        bool all_solid = rshells.Extent() > 0;
        for (int ri = 1; ri <= rshells.Extent(); ++ri) {
            TopoDS_Solid sol;
            if (try_promote_shell_to_solid(TopoDS::Shell(rshells(ri)), try_tol, std::max(try_tol, max_tol), sol)) {
                parts.push_back(sol);
            } else {
                all_solid = false;
                parts.push_back(rshells(ri));
            }
        }
        const TopoDS_Shape candidate = combine_shapes(parts);
        const auto em = analyze_edge_multiplicity(candidate);
        if (all_solid && em.free_edge_count == 0 && em.non_manifold_edge_count == 0) {
            best_result = candidate;
            best_free = 0;
            best_closed = true;
            break;
        }
        if (!best_closed && em.free_edge_count < best_free) {
            best_result = candidate;
            best_free = em.free_edge_count;
        }
        if (max_tol <= sew_tol) break;
    }

    if (best_result.IsNull() || (!best_closed && best_free >= before_free)) {
        return false;
    }

    out_repaired = best_result;
    out_shared_caps = direct_shared_caps;
    out_synth_caps = direct_synth_caps;
    return true;
}

bool is_canonical_candidate(GeomAbs_SurfaceType type) {
    return type == GeomAbs_BSplineSurface || type == GeomAbs_BezierSurface ||
           type == GeomAbs_SurfaceOfRevolution || type == GeomAbs_SurfaceOfExtrusion;
}

bool has_periodic_boundary(const TopoDS_Face& face) {
    for (TopExp_Explorer it(face, TopAbs_EDGE); it.More(); it.Next()) {
        const auto& edge = TopoDS::Edge(it.Current());
        if (BRep_Tool::Degenerated(edge) || BRep_Tool::IsClosed(edge, face)) return true;
    }
    return false;
}

// Safe, pre-validated canonical analytic surface replacement modification.
// Unlike ShapeCustom::SweptToElementary (which can dereference null handles on
// trimmed IGES surfaces), this modifier pre-validates every surface conversion
// and every 2D edge pcurve projection before BRepTools_Modifier runs.
class SafeCanonicalSurfMod final : public BRepTools_Modification {
public:
    struct FacePlan {
        Handle(Geom_Surface) surface;
        TopLoc_Location location;
        double tolerance = 1.0e-3;
        bool rev_face = false;
        std::map<const void*, Handle(Geom2d_Curve)> pcurves;
    };

    int32_t prepare(const TopoDS_Shape& shape, double tol, RepairDeadline deadline, bool periodic = false) {
        ShapeMap fm;
        TopExp::MapShapes(shape, TopAbs_FACE, fm);
        int32_t planned = 0;
        for (int i = 1; i <= fm.Extent(); ++i) {
            if (RepairClock::now() >= deadline) return 0;
            const TopoDS_Face face = TopoDS::Face(fm(i));
            if (plans_.count(face.TShape().get())) continue;
            TopLoc_Location floc;
            Handle(Geom_Surface) raw = BRep_Tool::Surface(face, floc);
            if (raw.IsNull()) continue;

            const BRepAdaptor_Surface adapt(face);
            const GeomAbs_SurfaceType st = adapt.GetType();
            if (!is_canonical_candidate(st) || (periodic && !has_periodic_boundary(face))) continue;

            double u1 = 0.0, u2 = 0.0, v1 = 0.0, v2 = 0.0;
            BRepTools::UVBounds(face, u1, u2, v1, v2);
            if (!std::isfinite(u1) || !std::isfinite(u2) || !std::isfinite(v1) || !std::isfinite(v2) ||
                u2 <= u1 || v2 <= v1) {
                continue;
            }

            Handle(Geom_Surface) ana;
            try {
                GeomConvert_SurfToAnaSurf conv(raw);
                ana = conv.ConvertToAnalytical(tol, u1, u2, v1, v2);
            } catch (...) {
                continue;
            }
            if (ana.IsNull() && st == GeomAbs_SurfaceOfRevolution) {
                // The full-period fit can fail for an exact line swept parallel to its
                // axis (including TrimmedCurve generatrices). Recognize analytically first.
                const auto revolution = Handle(Geom_SurfaceOfRevolution)::DownCast(raw);
                if (!revolution.IsNull()) {
                    Handle(Geom_Curve) basis_curve = revolution->BasisCurve();
                    if (const auto trimmed = Handle(Geom_TrimmedCurve)::DownCast(basis_curve);
                        !trimmed.IsNull()) {
                        basis_curve = trimmed->BasisCurve();
                    }
                    const auto basis = Handle(Geom_Line)::DownCast(basis_curve);
                    const auto& axis = revolution->Axis();
                    if (!basis.IsNull()) {
                        const gp_Lin line = basis->Lin();
                        const gp_Vec radial(axis.Location(), line.Location());
                        const gp_Vec z(axis.Direction());
                        const gp_Vec x = radial - z * radial.Dot(z);
                        const double radius = x.Magnitude();
                        if (line.Direction().IsParallel(axis.Direction(), Precision::Angular()) &&
                            radius > Precision::Confusion()) {
                            const gp_Pnt origin = line.Location().Translated(-x);
                            ana = new Geom_CylindricalSurface(gp_Ax3(origin, line.Direction(), gp_Dir(x)), radius);
                        }
                    }
                }
            }
            if (ana.IsNull()) {
                try {
                    ShapeAnalysis_CanonicalRecognition rec(face);
                    const gp_Trsf inv_trsf = floc.IsIdentity() ? gp_Trsf() : floc.Inverted().Transformation();
                    gp_Pln pln;
                    gp_Cylinder cyl;
                    gp_Cone cone;
                    gp_Sphere sph;
                    if (!periodic && rec.IsPlane(tol, pln)) {
                        ana = new Geom_Plane(pln.Transformed(inv_trsf));
                    } else if ((rec.ClearStatus(), rec.IsCylinder(tol, cyl))) {
                        ana = new Geom_CylindricalSurface(cyl.Transformed(inv_trsf));
                    } else if ((rec.ClearStatus(), rec.IsCone(tol, cone))) {
                        ana = new Geom_ConicalSurface(cone.Transformed(inv_trsf));
                    } else if ((rec.ClearStatus(), rec.IsSphere(tol, sph))) {
                        ana = new Geom_SphericalSurface(sph.Transformed(inv_trsf));
                    }
                } catch (...) {
                }
            }
            if (ana.IsNull()) continue;
            const bool is_ana =
                (!periodic && !Handle(Geom_Plane)::DownCast(ana).IsNull()) ||
                !Handle(Geom_CylindricalSurface)::DownCast(ana).IsNull() ||
                !Handle(Geom_ConicalSurface)::DownCast(ana).IsNull() ||
                !Handle(Geom_SphericalSurface)::DownCast(ana).IsNull() ||
                !Handle(Geom_ToroidalSurface)::DownCast(ana).IsNull();
            if (!is_ana) continue;

            // Check orientation parity between old and new surfaces at domain midpoint.
            bool rev_face = false;
            try {
                const double um = 0.5 * (u1 + u2);
                const double vm = 0.5 * (v1 + v2);
                gp_Pnt p_old;
                gp_Vec du_old, dv_old;
                raw->D1(um, vm, p_old, du_old, dv_old);
                const gp_Vec n_old = du_old.Crossed(dv_old);
                if (n_old.Magnitude() <= 1.0e-12) continue;

                GeomAPI_ProjectPointOnSurf proj(p_old, ana);
                if (!proj.IsDone() || proj.NbPoints() == 0 || proj.LowerDistance() > tol * 2.0) {
                    continue;
                }
                double ua = 0.0, va = 0.0;
                proj.LowerDistanceParameters(ua, va);
                gp_Pnt p_new;
                gp_Vec du_new, dv_new;
                ana->D1(ua, va, p_new, du_new, dv_new);
                const gp_Vec n_new = du_new.Crossed(dv_new);
                if (n_new.Magnitude() <= 1.0e-12) continue;
                rev_face = (n_old.Dot(n_new) < 0.0);
            } catch (...) {
                continue;
            }

            // Pre-project the regular edges; periodic special edges are rebuilt after substitution.
            FacePlan plan;
            plan.surface = ana;
            plan.location = floc;
            plan.tolerance = std::max(BRep_Tool::Tolerance(face), tol);
            plan.rev_face = rev_face;

            bool all_edges_ok = true;
            ShapeMap em;
            TopExp::MapShapes(face, TopAbs_EDGE, em);
            for (int ei = 1; ei <= em.Extent(); ++ei) {
                const TopoDS_Edge e = TopoDS::Edge(em(ei));
                if (BRep_Tool::Degenerated(e) || BRep_Tool::IsClosed(e, face)) {
                    if (periodic) continue;
                    all_edges_ok = false;
                    break;
                }
                TopLoc_Location eloc;
                double f = 0.0, l = 0.0;
                Handle(Geom_Curve) c3d = BRep_Tool::Curve(e, eloc, f, l);
                if (c3d.IsNull() || !std::isfinite(f) || !std::isfinite(l) || l <= f) {
                    all_edges_ok = false;
                    break;
                }
                try {
                    Handle(Geom_Curve) local_c = c3d;
                    const TopLoc_Location rel = floc.IsIdentity() ? eloc : (floc.Inverted() * eloc);
                    if (!rel.IsIdentity()) {
                        local_c = Handle(Geom_Curve)::DownCast(c3d->Transformed(rel.Transformation()));
                    }
                    if (local_c.IsNull()) {
                        all_edges_ok = false;
                        break;
                    }
                    Handle(Geom_TrimmedCurve) trimmed = new Geom_TrimmedCurve(local_c, f, l);
                    double proj_tol = plan.tolerance;
                    Handle(Geom2d_Curve) pc = GeomProjLib::Curve2d(trimmed, f, l, ana, proj_tol);
                    if (pc.IsNull()) {
                        all_edges_ok = false;
                        break;
                    }
                    plan.pcurves[e.TShape().get()] = pc;
                } catch (...) {
                    all_edges_ok = false;
                    break;
                }
            }
            if (all_edges_ok && (periodic || !plan.pcurves.empty())) {
                plans_.emplace(face.TShape().get(), std::move(plan));
                ++planned;
            }
        }
        return planned;
    }

    Standard_Boolean NewSurface(const TopoDS_Face& F,
                                Handle(Geom_Surface)& S,
                                TopLoc_Location& L,
                                Standard_Real& Tol,
                                Standard_Boolean& RevWires,
                                Standard_Boolean& RevFace) override {
        const auto it = plans_.find(F.TShape().get());
        if (it == plans_.end()) return Standard_False;
        S = it->second.surface;
        L = it->second.location;
        Tol = it->second.tolerance;
        RevWires = Standard_False;
        RevFace = it->second.rev_face ? Standard_True : Standard_False;
        return Standard_True;
    }

    Standard_Boolean NewCurve(const TopoDS_Edge&, Handle(Geom_Curve)&,
                              TopLoc_Location&, Standard_Real&) override {
        return Standard_False;
    }

    Standard_Boolean NewPoint(const TopoDS_Vertex&, gp_Pnt&, Standard_Real&) override {
        return Standard_False;
    }

    Standard_Boolean NewCurve2d(const TopoDS_Edge& E,
                                const TopoDS_Face& F,
                                const TopoDS_Edge&,
                                const TopoDS_Face&,
                                Handle(Geom2d_Curve)& C,
                                Standard_Real& Tol) override {
        const auto fit = plans_.find(F.TShape().get());
        if (fit == plans_.end()) return Standard_False;
        const auto eit = fit->second.pcurves.find(E.TShape().get());
        if (eit == fit->second.pcurves.end()) return Standard_False;
        C = eit->second;
        Tol = fit->second.tolerance;
        return Standard_True;
    }

    Standard_Boolean NewParameter(const TopoDS_Vertex&, const TopoDS_Edge&,
                                  Standard_Real&, Standard_Real&) override {
        return Standard_False;
    }

    GeomAbs_Shape Continuity(const TopoDS_Edge& E, const TopoDS_Face& F1, const TopoDS_Face& F2,
                             const TopoDS_Edge&, const TopoDS_Face&, const TopoDS_Face&) override {
        return BRep_Tool::Continuity(E, F1, F2);
    }

    bool rebuild_periodic_faces(const TopoDS_Shape& original, const BRepTools_Modifier& modifier,
                                double tol, double max_tol, RepairDeadline deadline, TopoDS_Shape& modified) const {
        Handle(ShapeBuild_ReShape) context = new ShapeBuild_ReShape();
        ShapeMap faces;
        TopExp::MapShapes(original, TopAbs_FACE, faces);
        for (int i = 1; i <= faces.Extent(); ++i) {
            const auto old_face = TopoDS::Face(faces(i).Oriented(TopAbs_FORWARD));
            if (!plans_.count(old_face.TShape().get())) continue;
            if (RepairClock::now() >= deadline) return false;
            const auto new_face = TopoDS::Face(modifier.ModifiedShape(old_face).Oriented(TopAbs_FORWARD));
            ShapeMap edges;
            TopExp::MapShapes(old_face, TopAbs_EDGE, edges);
            ShapeFix_Edge edge_fixer;
            for (int j = 1; j <= edges.Extent(); ++j) {
                const auto edge = TopoDS::Edge(edges(j));
                if (!BRep_Tool::Degenerated(edge) && BRep_Tool::IsClosed(edge, old_face)) {
                    const auto seam = TopoDS::Edge(modifier.ModifiedShape(edge));
                    edge_fixer.FixAddPCurve(seam, new_face, Standard_True, tol);
                    if (!BRep_Tool::IsClosed(seam, new_face)) return false;
                }
            }
            ShapeFix_Face face_fixer(new_face);
            face_fixer.SetContext(context);
            face_fixer.SetPrecision(tol);
            face_fixer.SetMaxTolerance(max_tol);
            face_fixer.FixMissingSeamMode() = 1;
            face_fixer.FixPeriodicDegeneratedMode() = 1;
            face_fixer.FixOrientationMode() = 1;
            face_fixer.FixAddNaturalBoundMode() = 0;
            face_fixer.Perform();
            const auto fixed = face_fixer.Result();
            if (fixed.IsNull() || fixed.ShapeType() != TopAbs_FACE) return false;
            if (!fixed.IsEqual(new_face)) context->Replace(new_face, fixed);
        }
        modified = context->Apply(modified);
        return !modified.IsNull();
    }

private:
    std::map<const void*, FacePlan> plans_;
};

TopoDS_Shape upgrade_non_seam_surfaces(const TopoDS_Shape& shape, double tol,
                                       RepairDeadline deadline, int32_t& out_converted) {
    out_converted = 0;
    if (shape.IsNull()) return shape;
    // Skip monolithic giant parts (>1500 faces) to keep large-assembly repair fast.
    ShapeMap face_check;
    TopExp::MapShapes(shape, TopAbs_FACE, face_check);
    if (face_check.Extent() > 1500) return shape;

    const bool was_watertight = is_watertight(shape);
    double before_vol = 0.0;
    if (was_watertight) {
        GProp_GProps vp;
        BRepGProp::VolumeProperties(shape, vp, 1.0e-4, Standard_True);
        if (std::isfinite(vp.Mass()) && vp.Mass() > 0.0) before_vol = vp.Mass();
    }
    try {
        Handle(SafeCanonicalSurfMod) mod = new SafeCanonicalSurfMod();
        const int32_t planned = mod->prepare(shape, std::min(tol, occt_canonical::kCanonicalToleranceMm), deadline);
        if (planned <= 0 || RepairClock::now() >= deadline) return shape;

        BRepTools_Modifier modifier(shape, mod);
        if (!modifier.IsDone()) return shape;
        TopoDS_Shape modified = modifier.ModifiedShape(shape);
        if (modified.IsNull()) return shape;

        BRepLib::SameParameter(modified, std::max(tol, 1.0e-3), Standard_True);
        if (was_watertight) {
            // Re-orient closed solids if surface substitution inverted face parity.
            if (modified.ShapeType() == TopAbs_SOLID) {
                TopoDS_Solid sol = TopoDS::Solid(modified);
                BRepLib::OrientClosedSolid(sol);
                GProp_GProps vp;
                BRepGProp::VolumeProperties(sol, vp, 1.0e-4, Standard_True);
                if (std::isfinite(vp.Mass()) && vp.Mass() < 0.0) {
                    sol.Reverse();
                    BRepLib::OrientClosedSolid(sol);
                }
                modified = sol;
            }
            if (!is_watertight(modified)) {
                return shape;
            }
            if (before_vol > 1.0e-6) {
                GProp_GProps vp_after;
                BRepGProp::VolumeProperties(modified, vp_after, 1.0e-4, Standard_True);
                const double after_vol = vp_after.Mass();
                if (!std::isfinite(after_vol) || after_vol <= 1.0e-6 ||
                    std::abs(after_vol - before_vol) > std::max(before_vol * 1.0e-3, 1.0e-2)) {
                    return shape;
                }
            }
        } else if (!BRepCheck_Analyzer(modified).IsValid()) {
            return shape;
        }
        out_converted = planned;
        return modified;
    } catch (...) {
        return shape;
    }
}

TopoDS_Shape upgrade_canonical_surfaces_safe(const TopoDS_Shape& shape, double tol,
                                            double max_tol, RepairDeadline deadline,
                                            int32_t& out_converted) {
    const TopoDS_Shape tier_one = upgrade_non_seam_surfaces(shape, tol, deadline, out_converted);
    if (tier_one.IsNull() || RepairClock::now() >= deadline) return tier_one;
    try {
        ShapeMap faces;
        TopExp::MapShapes(tier_one, TopAbs_FACE, faces);
        if (faces.Extent() > 1500) return tier_one;

        bool has_candidate = false;
        for (int i = 1; i <= faces.Extent() && RepairClock::now() < deadline; ++i) {
            const auto& face = TopoDS::Face(faces(i));
            if (is_canonical_candidate(BRepAdaptor_Surface(face).GetType()) && has_periodic_boundary(face)) {
                has_candidate = true;
                break;
            }
        }
        if (!has_candidate) return tier_one;

        // Isolate all in-place pcurve and tolerance fixes from the rollback body.
        const TopoDS_Shape copy = BRepBuilderAPI_Copy(tier_one).Shape();
        Handle(SafeCanonicalSurfMod) mod = new SafeCanonicalSurfMod();
        const int32_t planned = mod->prepare(copy,
            std::min(tol, occt_canonical::kCanonicalToleranceMm), deadline, true);
        if (planned == 0 || RepairClock::now() >= deadline) return tier_one;
        BRepTools_Modifier modifier(copy, mod);
        if (!modifier.IsDone()) return tier_one;
        TopoDS_Shape modified = modifier.ModifiedShape(copy);
        if (modified.IsNull() || !mod->rebuild_periodic_faces(copy, modifier, tol, max_tol, deadline, modified)) {
            return tier_one;
        }

        BRepLib::SameParameter(modified, std::min(tol, 1.0e-3), Standard_True);
        if (tier_one.ShapeType() == TopAbs_SOLID) {
            const double before = repair_volume(tier_one);
            TopoDS_Solid solid = TopoDS::Solid(modified);
            if (!BRepLib::OrientClosedSolid(solid) || !positive_solid_volume(before) ||
                !valid_watertight_solid(solid) || !conserves_solid_volume(before, repair_volume(solid))) {
                return tier_one;
            }
            modified = solid;
        } else if (!BRepCheck_Analyzer(modified, Standard_True).IsValid()) {
            return tier_one;
        }
        out_converted += planned;
        return modified;
    } catch (...) {
        return tier_one;
    }
}

TopoDS_Shape repair_prototype_shape(
    const TopoDS_Shape& input,
    const OcctRepairOptions& opts,
    RepairDeadline deadline,
    RepairCounters& counters,
    bool& can_cross_repair) {
    can_cross_repair = false;
    if (input.IsNull() || RepairClock::now() >= deadline) return input;
    const double sew_tol = opts.sewing_tol_mm > 0.0 ? opts.sewing_tol_mm : 0.01;
    const double max_tol = opts.max_tol_mm > 0.0 ? std::max(opts.max_tol_mm, sew_tol) : std::max(0.05, 5.0 * sew_tol);
    const double ref_pad = std::max(sew_tol * 2.0, max_tol);

    // Stage 0: Preserve already-watertight positive-volume solids; gather all other faces.
    std::vector<TopoDS_Shape> good_solids;
    std::vector<TopoDS_Shape> unrepaired_solids;
    std::vector<TopoDS_Shape> work_faces;
    std::vector<RefFaceEntry> ref_faces;
    std::vector<TopoDS_Shape> ref_hosts;
    auto has_time = [&] { return RepairClock::now() < deadline; };
    auto recover_closed_shell = [&](const TopoDS_Shell& shell) {
        TopoDS_Solid solid;
        if (try_promote_shell_to_solid(shell, sew_tol, max_tol, solid)) {
            good_solids.push_back(solid);
            ref_hosts.push_back(solid);
            return true;
        }
        const auto pieces = split_pinch_shells(shell, sew_tol, max_tol, deadline);
        good_solids.insert(good_solids.end(), pieces.begin(), pieces.end());
        ref_hosts.insert(ref_hosts.end(), pieces.begin(), pieces.end());
        return !pieces.empty();
    };

    auto register_ref_faces = [&](const TopoDS_Shape& s) {
        ShapeMap fm;
        TopExp::MapShapes(s, TopAbs_FACE, fm);
        for (int i = 1; i <= fm.Extent(); ++i) {
            ref_faces.push_back(make_ref_face_entry(TopoDS::Face(fm(i)), ref_pad));
        }
    };

    ShapeMap solids, shells, faces, owned_shells, owned_faces, preserved_solid_faces;
    TopExp::MapShapes(input, TopAbs_SOLID, solids);
    TopExp::MapShapes(input, TopAbs_SHELL, shells);
    TopExp::MapShapes(input, TopAbs_FACE, faces);

    for (int i = 1; i <= solids.Extent(); ++i) {
        const TopoDS_Shape& sol = solids(i);
        TopExp::MapShapes(sol, TopAbs_SHELL, owned_shells);
        TopExp::MapShapes(sol, TopAbs_FACE, owned_faces);
        if (!has_time()) return input;
        const bool pinched = PinchVertexTopology(sol, deadline).count() != 0;
        if (!has_time()) return input;
        if (!pinched && !is_degenerate_planar_pancake(sol) &&
            positive_solid_volume(repair_volume(sol)) && is_watertight(sol)) {
            TopExp::MapShapes(sol, TopAbs_FACE, preserved_solid_faces);
            good_solids.push_back(BRepBuilderAPI_Copy(sol).Shape());
            ref_hosts.push_back(sol);
            continue;
        }

        if (pinched) {
            const auto pieces = split_pinch_shells(sol, sew_tol, max_tol, deadline);
            if (!pieces.empty()) {
                TopExp::MapShapes(sol, TopAbs_FACE, preserved_solid_faces);
                good_solids.insert(good_solids.end(), pieces.begin(), pieces.end());
                ref_hosts.insert(ref_hosts.end(), pieces.begin(), pieces.end());
                continue;
            }
            // Treat a failed multi-shell split conservatively. The signed
            // volume check rejects turning an inward cavity into a solid.
            ShapeMap solid_shells;
            TopExp::MapShapes(sol, TopAbs_SHELL, solid_shells);
            if (solid_shells.Extent() > 1) {
                unrepaired_solids.push_back(sol);
                continue;
            }
        }
        ShapeMap sf;
        TopExp::MapShapes(sol, TopAbs_FACE, sf);
        for (int fi = 1; fi <= sf.Extent(); ++fi) work_faces.push_back(sf(fi));
    }
    for (int i = 1; i <= shells.Extent(); ++i) {
        if (owned_shells.Contains(shells(i))) continue;
        if (!has_time()) return input;
        TopExp::MapShapes(shells(i), TopAbs_FACE, owned_faces);
        if (!recover_closed_shell(TopoDS::Shell(shells(i)))) {
            ShapeMap sf;
            TopExp::MapShapes(shells(i), TopAbs_FACE, sf);
            for (int fi = 1; fi <= sf.Extent(); ++fi) work_faces.push_back(sf(fi));
        }
    }
    for (int i = 1; i <= faces.Extent(); ++i) {
        if (!owned_faces.Contains(faces(i))) {
            work_faces.push_back(faces(i));
        }
    }

    const bool modest_prototype =
        static_cast<size_t>(faces.Extent() - preserved_solid_faces.Extent()) <= kMaxRepairWorkFaces;

    // Stage 1: Clean manifold sewing FIRST!
    // Complete touching bodies that already possess both copies of their contact faces
    // close cleanly into watertight solids here without non-manifold interference.
    std::vector<TopoDS_Shell> open_shells;
    std::vector<TopoDS_Shape> free_leftover;
    if (!has_time()) return input;
    if (modest_prototype && !work_faces.empty()) {
        BRepBuilderAPI_Sewing sew(sew_tol);
        sew.SetMaxTolerance(max_tol);
        for (const auto& f : work_faces) {
            if (!has_time()) return input;
            sew.Add(BRepBuilderAPI_Copy(f).Shape());
        }
        {
            const DeadlineProgressGuard sew_progress(deadline);
            sew.Perform(sew_progress.start());
        }
        if (!has_time()) return input;
        const TopoDS_Shape sewed = sew.SewedShape();
        if (!sewed.IsNull()) {
            ShapeMap shs, sh_faces, all_f;
            TopExp::MapShapes(sewed, TopAbs_SHELL, shs);
            TopExp::MapShapes(sewed, TopAbs_FACE, all_f);
            for (int si = 1; si <= shs.Extent(); ++si) {
                const TopoDS_Shell sh = TopoDS::Shell(shs(si));
                TopExp::MapShapes(sh, TopAbs_FACE, sh_faces);
                if (!has_time() || !recover_closed_shell(sh)) {
                    open_shells.push_back(sh);
                }
            }
            for (int fi = 1; fi <= all_f.Extent(); ++fi) {
                if (!sh_faces.Contains(all_f(fi))) {
                    free_leftover.push_back(all_f(fi));
                }
            }
        } else {
            free_leftover = work_faces;
        }
    } else if (!work_faces.empty()) {
        free_leftover = work_faces;
    }

    // Stage 2: Non-manifold shared-face splitting + MakerVolume ONLY on modest clusters
    // of faces (<= 1500) that failed to close cleanly in Stage 1 (e.g., welded multi-body
    // miter clusters or touching bodies where shared faces tangled manifold sewing).
    if (modest_prototype && has_time() && opts.split_shared_faces != 0 &&
        (!open_shells.empty() || !free_leftover.empty())) {
        std::vector<TopoDS_Shape> failed_faces;
        for (const auto& sh : open_shells) {
            ShapeMap sf;
            TopExp::MapShapes(sh, TopAbs_FACE, sf);
            for (int fi = 1; fi <= sf.Extent(); ++fi) failed_faces.push_back(sf(fi));
        }
        for (const auto& f : free_leftover) failed_faces.push_back(f);

        std::vector<TopoDS_Shape> split_solids;
        std::vector<TopoDS_Shape> leftover;
        RepairCounters split_counters{};
        if (failed_faces.size() <= 1500 && split_non_manifold_shared_faces(
                failed_faces, sew_tol, max_tol, /*allow_maker_volume=*/true,
                /*local_tolerances_mode=*/true,
                split_solids, leftover, split_counters, nullptr, deadline) && has_time()) {
            if (!split_solids.empty()) {
                // Re-sew any leftover faces with manifold sewing and accept Stage 2
                // strictly because it recovered valid positive-volume closed solids.
                std::vector<TopoDS_Shell> new_open_shells;
                std::vector<TopoDS_Shape> new_free_leftover;
                if (!leftover.empty()) {
                    BRepBuilderAPI_Sewing sew2(sew_tol);
                    sew2.SetMaxTolerance(max_tol);
                    for (const auto& f : leftover) sew2.Add(BRepBuilderAPI_Copy(f).Shape());
                    {
                        const DeadlineProgressGuard sew2_progress(deadline);
                        sew2.Perform(sew2_progress.start());
                    }
                    if (!has_time()) return input;
                    const TopoDS_Shape sewed2 = sew2.SewedShape();
                    if (!sewed2.IsNull()) {
                        ShapeMap shs, sh_faces, all_f;
                        TopExp::MapShapes(sewed2, TopAbs_SHELL, shs);
                        TopExp::MapShapes(sewed2, TopAbs_FACE, all_f);
                        for (int si = 1; si <= shs.Extent(); ++si) {
                            const TopoDS_Shell sh = TopoDS::Shell(shs(si));
                            TopExp::MapShapes(sh, TopAbs_FACE, sh_faces);
                            TopoDS_Solid sol;
                            if (try_promote_shell_to_solid(sh, sew_tol, max_tol, sol)) {
                                split_solids.push_back(sol);
                            } else {
                                new_open_shells.push_back(sh);
                            }
                        }
                        for (int fi = 1; fi <= all_f.Extent(); ++fi) {
                            if (!sh_faces.Contains(all_f(fi))) {
                                new_free_leftover.push_back(all_f(fi));
                            }
                        }
                    } else {
                        new_free_leftover = std::move(leftover);
                    }
                }
                if (has_time()) {
                    for (auto& s : split_solids) {
                        ref_hosts.push_back(s);
                        good_solids.push_back(std::move(s));
                    }
                    counters.duplicated_shared_faces += split_counters.duplicated_shared_faces;
                    open_shells = std::move(new_open_shells);
                    free_leftover = std::move(new_free_leftover);
                }
            }
        }
    }

    // Include remaining open shells and free faces as reference hosts for siblings.
    if (modest_prototype && has_time() && opts.fill_missing_faces != 0 && !open_shells.empty()) {
        ref_hosts.insert(ref_hosts.end(), open_shells.begin(), open_shells.end());
        ref_hosts.insert(ref_hosts.end(), free_leftover.begin(), free_leftover.end());
        for (const auto& host : ref_hosts) {
            if (!has_time()) break;
            register_ref_faces(host);
        }
    }

    // Stage 3: Missing-face recovery & re-sewing on open shells.
    std::vector<TopoDS_Shape> final_parts = std::move(good_solids);
    for (const TopoDS_Shell& open_sh : open_shells) {
        if (modest_prototype && has_time() && opts.fill_missing_faces != 0) {
            TopoDS_Shape capped;
            int32_t shared_caps = 0, synth_caps = 0;
            if (try_cap_and_close_open_shell(
                    open_sh, ref_faces, sew_tol, max_tol, capped, shared_caps, synth_caps, deadline)) {
                counters.duplicated_shared_faces += shared_caps;
                counters.synthesized_cap_faces += synth_caps;
                final_parts.push_back(std::move(capped));
                continue;
            }
        }
        final_parts.push_back(open_sh);
    }
    for (auto& f : free_leftover) final_parts.push_back(std::move(f));

    // Stage 4: Optional safe canonical analytic surface upgrade (per-part so one
    // tricky body cannot block converting all valid solids) & same-domain unification.
    if (modest_prototype && opts.convert_canonical != 0) {
        for (auto& part : final_parts) {
            if (!has_time()) break;
            int32_t conv = 0;
            part = upgrade_canonical_surfaces_safe(part, sew_tol, max_tol, deadline, conv);
            counters.canonical_faces_converted += conv;
        }
    }

    TopoDS_Shape result = combine_shapes(final_parts);
    if (result.IsNull() && unrepaired_solids.empty()) return input;

    if (!result.IsNull() && modest_prototype && has_time() && opts.unify_same_domain != 0) {
        try {
            const bool was_watertight = is_watertight(result);
            ShapeUpgrade_UnifySameDomain unify(result, Standard_True, Standard_True);
            unify.Build();
            const TopoDS_Shape unified = unify.Shape();
            if (!unified.IsNull() && (!was_watertight || is_watertight(unified))) {
                result = unified;
            }
        } catch (...) {
        }
    }

    can_cross_repair = modest_prototype && has_time();
    if (unrepaired_solids.empty()) return result;
    if (!result.IsNull()) unrepaired_solids.push_back(result);
    return combine_shapes(unrepaired_solids);
}

} // namespace

int32_t count_non_manifold_vertices(const TopoDS_Shape& shape) {
    return shape.IsNull() ? 0 : PinchVertexTopology(shape).count();
}

TopoDS_Shape try_repair_shared_face_surfaces(
    const TopoDS_Shape& combined_surfaces,
    double sewing_tol_mm,
    int32_t* out_duplicated_faces,
    TopoDS_Shape* out_fallback_sewed) {
    if (out_duplicated_faces) *out_duplicated_faces = 0;
    if (out_fallback_sewed) out_fallback_sewed->Nullify();
    if (combined_surfaces.IsNull()) return {};

    // First run exact manifold sewing with the caller's strict tolerance.
    // If every shell closes cleanly (e.g. gap.igs at 0.00501 or complete multi-body
    // hinges), return the manifold sewing result immediately without non-manifold splitting.
    BRepBuilderAPI_Sewing man_sew(sewing_tol_mm);
    man_sew.SetLocalTolerancesMode(Standard_False);
    man_sew.SetMaxTolerance(sewing_tol_mm);
    man_sew.Add(BRepBuilderAPI_Copy(combined_surfaces).Shape());
    man_sew.Perform();
    const TopoDS_Shape man_sewed = man_sew.SewedShape();
    if (man_sewed.IsNull()) return {};

    const TopoDS_Shape promoted = promote_closed_shells(man_sewed);
    if (is_watertight(promoted)) {
        if (out_fallback_sewed) *out_fallback_sewed = man_sewed;
        return {};
    }

    // Only attempt shared-face non-manifold splitting on faces that failed to close!
    ShapeMap fm;
    TopExp::MapShapes(combined_surfaces, TopAbs_FACE, fm);
    if (fm.Extent() < 4) {
        if (out_fallback_sewed) *out_fallback_sewed = man_sewed;
        return {};
    }

    std::vector<TopoDS_Shape> faces;
    faces.reserve(static_cast<size_t>(fm.Extent()));
    for (int i = 1; i <= fm.Extent(); ++i) faces.push_back(fm(i));

    std::vector<TopoDS_Shape> solids;
    std::vector<TopoDS_Shape> leftover;
    RepairCounters counters;
    if (!split_non_manifold_shared_faces(
            faces, sewing_tol_mm, sewing_tol_mm, /*allow_maker_volume=*/true,
            /*local_tolerances_mode=*/false,
            solids, leftover, counters)) {
        if (out_fallback_sewed) *out_fallback_sewed = man_sewed;
        return {};
    }
    if (solids.empty()) {
        if (out_fallback_sewed) *out_fallback_sewed = man_sewed;
        return {};
    }

    std::vector<TopoDS_Shape> all_parts = std::move(solids);
    if (!leftover.empty()) {
        BRepBuilderAPI_Sewing sew(sewing_tol_mm);
        sew.SetLocalTolerancesMode(Standard_False);
        sew.SetMaxTolerance(sewing_tol_mm);
        for (const auto& f : leftover) sew.Add(BRepBuilderAPI_Copy(f).Shape());
        sew.Perform();
        const TopoDS_Shape sewed = sew.SewedShape();
        all_parts.push_back(promote_closed_shells(sewed.IsNull() ? combine_shapes(leftover) : sewed));
    }
    if (out_duplicated_faces) *out_duplicated_faces = counters.duplicated_shared_faces;
    return combine_shapes(all_parts);
}

} // namespace occt_repair

#endif // AI_NATIVE_CAD_HAS_OCCT

extern "C" {

#if defined(AI_NATIVE_CAD_HAS_OCCT)

    const auto ensure_solid_inspect_cache = [](const ShapeRecord& record) {
        std::lock_guard<std::mutex> cache_lock(record.solid_cache->mutex);
        if (record.solid_cache->ready) {
            return;
        }
        struct ProtoCacheKey {
            const void* tshape = nullptr;
            int orientation = 0;
            bool operator<(const ProtoCacheKey& other) const {
                if (tshape != other.tshape) return tshape < other.tshape;
                return orientation < other.orientation;
            }
        };

        std::map<ProtoCacheKey, std::vector<occt_repair::PrototypeBodyTemplate>> proto_cache;
        std::vector<std::pair<OcctSolidDescriptor, TopoDS_Shape>> results;

        if (!record.components.empty()) {
            const int64_t total_comps = static_cast<int64_t>(record.components.size());
            auto last_emit = BridgeClock::now() - std::chrono::milliseconds(200);
            for (size_t ci = 0; ci < record.components.size(); ++ci) {
                const auto& comp = record.components[ci];
                const ProtoCacheKey key{
                    comp.local_shape.TShape().get(),
                    static_cast<int>(comp.local_shape.Orientation())
                };
                auto it = proto_cache.find(key);
                if (it == proto_cache.end()) {
                    std::vector<occt_repair::PrototypeBodyTemplate> templates;
                    occt_repair::extract_local_bodies(comp.local_shape, templates);
                    it = proto_cache.emplace(key, std::move(templates)).first;
                }
                const bool is_identity = comp.world.IsIdentity();
                for (const auto& tpl : it->second) {
                    OcctSolidDescriptor desc = tpl.local_desc;
                    desc.solid_index = static_cast<int32_t>(results.size());
                    desc.component_index = static_cast<int32_t>(ci);
                    copy_utf8(desc.part_name, sizeof desc.part_name, comp.descriptor.part_name);
                    TopoDS_Shape placed = is_identity
                        ? tpl.local_shape
                        : tpl.local_shape.Moved(comp.world, Standard_False);
                    if (!is_identity) {
                        if (record.components.size() > 64 || tpl.local_desc.face_count > 250) {
                            occt_repair::transform_bbox_fast(tpl.local_desc.bbox, comp.world, desc.bbox);
                        } else {
                            occt_repair::compute_shape_bbox(placed, desc.bbox, tpl.local_desc.face_count);
                        }
                    }
                    desc.shape_handle = 0;
                    results.emplace_back(desc, std::move(placed));
                }
                if (g_progress_cb) {
                    const auto now = BridgeClock::now();
                    if (ci + 1 == record.components.size() || (now - last_emit) >= std::chrono::milliseconds(120)) {
                        last_emit = now;
                        const int64_t cur = static_cast<int64_t>(ci + 1);
                        const auto detail = "component " + std::to_string(cur) + "/" + std::to_string(total_comps);
                        emit_bridge_progress(
                            "inspect_solids",
                            detail.c_str(),
                            static_cast<double>(cur) / static_cast<double>(total_comps),
                            cur,
                            total_comps);
                    }
                }
            }
        } else {
            emit_bridge_progress("inspect_solids", "shape", 0.0, 0, 1);
            std::vector<occt_repair::PrototypeBodyTemplate> templates;
            occt_repair::extract_local_bodies(record.shape, templates);
            for (auto& tpl : templates) {
                OcctSolidDescriptor desc = tpl.local_desc;
                desc.solid_index = static_cast<int32_t>(results.size());
                desc.component_index = -1;
                desc.part_name[0] = '\0';
                desc.shape_handle = 0;
                results.emplace_back(desc, std::move(tpl.local_shape));
            }
            emit_bridge_progress("inspect_solids", "shape", 1.0, 1, 1);
        }

        record.solid_cache->entries = std::move(results);
        record.solid_cache->ready = true;
    };

int32_t occt_bridge_inspect_solids(
    uint64_t handle,
    int32_t include_handles,
    OcctSolidDescriptor* out_items,
    int32_t max_items) {
    const BridgeError error("inspect_solids");
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.fail(-2, "Invalid shape handle");

        ensure_solid_inspect_cache(*record);
        const auto& results = record->solid_cache->entries;

        const int32_t count = static_cast<int32_t>(results.size());
        if (!out_items || max_items == 0) return count;
        if (max_items < count) {
            return error.fail(OCCT_ERR_BUFFER_TOO_SMALL, "Solid output capacity is too small");
        }

        std::vector<OcctSolidDescriptor> items;
        items.reserve(results.size());
        try {
            for (const auto& [desc, placed] : results) {
                OcctSolidDescriptor copy = desc;
                if (include_handles != 0) {
                    copy.shape_handle = store_shape(placed, record->mesh_defaults);
                }
                items.push_back(copy);
            }
        } catch (...) {
            for (const auto& item : items) {
                if (item.shape_handle != 0) free_shape_locked(item.shape_handle);
            }
            throw;
        }
        if (!items.empty()) {
            std::copy(items.begin(), items.end(), out_items);
        }
        return count;
    } catch (...) {
        return error.exception(-3);
    }
}

uint64_t occt_bridge_extract_solid_handle(uint64_t handle, int32_t solid_index) {
    const BridgeError error("extract_solid_handle");
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.no_handle(-2, "Invalid shape handle");
        ensure_solid_inspect_cache(*record);
        const auto& entries = record->solid_cache->entries;
        if (solid_index < 0 || static_cast<size_t>(solid_index) >= entries.size()) {
            return error.no_handle(-1, "Solid index out of range");
        }
        const auto& [desc, placed] = entries[static_cast<size_t>(solid_index)];
        const int32_t cached_wt = (desc.topology_kind == 0 && desc.is_watertight == 1) ? 1 : -1;
        return error.handle_result(
            store_shape(placed, record->mesh_defaults, {}, cached_wt),
            "OCCT could not store extracted solid");
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_filter_watertight_solids(uint64_t handle) {
    const BridgeError error("filter_watertight_solids");
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.no_handle(-1, "Invalid shape handle");

        TopoDS_Shape filtered_root;
        std::vector<Component> kept_components;
        if (record->components.empty()) {
            filtered_root = occt_repair::filter_local_watertight_solids(record->shape);
        } else {
            std::map<PreparedProtoKey, TopoDS_Shape> filtered_prototypes;
            std::vector<TopoDS_Shape> placed;
            for (const auto& comp : record->components) {
                const PreparedProtoKey key{comp.local_shape.TShape().get(),
                                           static_cast<int>(comp.local_shape.Orientation())};
                auto [it, inserted] = filtered_prototypes.try_emplace(key);
                if (inserted) it->second = occt_repair::filter_local_watertight_solids(comp.local_shape);
                if (it->second.IsNull()) continue;
                Component kept = comp;
                kept.local_shape = it->second;
                placed.push_back(kept.local_shape.Moved(kept.world, Standard_False));
                kept_components.push_back(std::move(kept));
            }
            filtered_root = combine_shapes(placed);
        }
        if (filtered_root.IsNull()) {
            return error.no_handle(-3, "No watertight solids remain after filtering");
        }
        return store_shape(std::move(filtered_root), record->mesh_defaults,
                           std::move(kept_components), /*imported_watertight=*/1);
    } catch (...) {
        return error.handle_exception();
    }
}

uint64_t occt_bridge_repair_solids(
    uint64_t handle,
    const OcctRepairOptions* opts,
    OcctRepairReport* out_report) {
    const BridgeError error("repair_solids");
    if (out_report) *out_report = {};
    try {
        ActiveOcctOpGuard op_guard;
        const auto record = get_record(handle);
        if (!record) return error.no_handle(-1, "Invalid shape handle");

        OcctRepairOptions effective{};
        effective.sewing_tol_mm = 0.01;
        effective.max_tol_mm = 0.05;
        effective.split_shared_faces = 1;
        effective.fill_missing_faces = 1;
        effective.convert_canonical = 1;
        effective.unify_same_domain = 0;
        if (opts) {
            if (!std::isfinite(opts->sewing_tol_mm) || opts->sewing_tol_mm < 0.0 ||
                !std::isfinite(opts->max_tol_mm) || opts->max_tol_mm < 0.0) {
                return error.no_handle(-1, "Repair tolerances must be finite and non-negative");
            }
            if (opts->sewing_tol_mm > 0.0) effective.sewing_tol_mm = opts->sewing_tol_mm;
            if (opts->max_tol_mm > 0.0) {
                effective.max_tol_mm = std::max(opts->max_tol_mm, effective.sewing_tol_mm);
            } else {
                effective.max_tol_mm = std::max(0.05, 5.0 * effective.sewing_tol_mm);
            }
            effective.split_shared_faces = opts->split_shared_faces != 0 ? 1 : 0;
            effective.fill_missing_faces = opts->fill_missing_faces != 0 ? 1 : 0;
            effective.convert_canonical = opts->convert_canonical != 0 ? 1 : 0;
            effective.unify_same_domain = opts->unify_same_domain != 0 ? 1 : 0;
        }

        const auto total_deadline = occt_repair::repair_deadline(
            occt_repair::repair_budget("AICAD_REPAIR_TOTAL_BUDGET_MS", 300000));
        const auto proto_budget = occt_repair::repair_budget("AICAD_REPAIR_PROTO_BUDGET_MS", 15000);
        const auto has_total_time = [&] { return occt_repair::RepairClock::now() < total_deadline; };

        occt_repair::BodyTopoCounts before_counts{};
        occt_repair::BodyTopoCounts after_counts{};
        occt_repair::RepairCounters counters{};
        std::vector<Component> new_components;
        TopoDS_Shape repaired_root;

        if (!record->components.empty()) {
            // Repair once per unique prototype, preserving component hierarchy and transforms.
            std::map<PreparedProtoKey, TopoDS_Shape> repaired_protos;
            std::map<PreparedProtoKey, occt_repair::BodyTopoCounts> proto_before_map;
            std::map<PreparedProtoKey, occt_repair::BodyTopoCounts> proto_after_map;
            std::map<PreparedProtoKey, occt_repair::RepairCounters> proto_counters_map;
            std::map<PreparedProtoKey, occt_repair::RepairDeadline> cross_deadline_map;
            std::vector<occt_repair::RepairDeadline> cross_deadlines;

            new_components.reserve(record->components.size());
            BRep_Builder builder;
            TopoDS_Compound compound;
            builder.MakeCompound(compound);

            int64_t total_protos = 0;
            if (g_progress_cb) {
                std::set<PreparedProtoKey> unique_protos;
                for (const auto& comp : record->components) {
                    unique_protos.insert(PreparedProtoKey{
                        comp.local_shape.TShape().get(),
                        static_cast<int>(comp.local_shape.Orientation())
                    });
                }
                total_protos = static_cast<int64_t>(unique_protos.size());
                emit_bridge_progress("repair_solids", "starting", 0.0, 0, total_protos);
            }
            int64_t done_protos = 0;
            int64_t recovered_solids = 0;

            for (const auto& comp : record->components) {
                const PreparedProtoKey key{
                    comp.local_shape.TShape().get(),
                    static_cast<int>(comp.local_shape.Orientation())
                };
                auto it = repaired_protos.find(key);
                if (it == repaired_protos.end()) {
                    occt_repair::BodyTopoCounts pb{};
                    occt_repair::accumulate_body_counts(comp.local_shape, pb);
                    proto_before_map[key] = pb;

                    occt_repair::RepairCounters pc{};
                    const auto deadline = occt_repair::repair_deadline(proto_budget, total_deadline);
                    bool can_cross_repair = false;
                    TopoDS_Shape repaired_local = occt_repair::repair_prototype_shape(
                        comp.local_shape, effective, deadline, pc, can_cross_repair);
                    cross_deadline_map[key] = can_cross_repair ? deadline : occt_repair::RepairDeadline::min();
                    proto_counters_map[key] = pc;

                    occt_repair::BodyTopoCounts pa = pb;
                    if (!repaired_local.IsEqual(comp.local_shape)) {
                        pa = {};
                        occt_repair::accumulate_body_counts(repaired_local, pa);
                    }
                    proto_after_map[key] = pa;

                    it = repaired_protos.emplace(key, std::move(repaired_local)).first;
                    ++done_protos;
                    recovered_solids += pa.solids;
                    if (g_progress_cb && total_protos > 0) {
                        const auto detail = "prototype " + std::to_string(done_protos) + "/" +
                            std::to_string(total_protos) + " (solids=" +
                            std::to_string(recovered_solids) + ")";
                        emit_bridge_progress(
                            "repair_solids",
                            detail.c_str(),
                            static_cast<double>(done_protos) / static_cast<double>(total_protos),
                            done_protos,
                            total_protos);
                    }
                }
                const auto& pb = proto_before_map[key];
                before_counts.solids += pb.solids;
                before_counts.open_shells += pb.open_shells;
                before_counts.free_faces += pb.free_faces;
                before_counts.free_edges += pb.free_edges;
                before_counts.non_manifold_edges += pb.non_manifold_edges;

                const auto& pa = proto_after_map[key];
                after_counts.solids += pa.solids;
                after_counts.open_shells += pa.open_shells;
                after_counts.free_faces += pa.free_faces;
                after_counts.free_edges += pa.free_edges;
                after_counts.non_manifold_edges += pa.non_manifold_edges;

                const auto& pc = proto_counters_map[key];
                counters.duplicated_shared_faces += pc.duplicated_shared_faces;
                counters.synthesized_cap_faces += pc.synthesized_cap_faces;
                counters.canonical_faces_converted += pc.canonical_faces_converted;

                cross_deadlines.push_back(cross_deadline_map.at(key));
                Component copy_comp = comp;
                copy_comp.local_shape = it->second;
                builder.Add(compound, copy_comp.local_shape.Moved(copy_comp.world, Standard_False));
                new_components.push_back(std::move(copy_comp));
            }

            // Cross-component shared-face recovery pass: when a modest assembly still has
            // open shells (e.g., Component A is solid and Component B is missing the shared
            // curved/planar contact face owned by Component A), directly test ONLY each
            // open shell against bbox-overlapping closed faces from neighboring components.
            if (new_components.size() >= 2 && new_components.size() <= 64 &&
                after_counts.open_shells > 0 && effective.fill_missing_faces != 0 && has_total_time() &&
                std::any_of(cross_deadlines.begin(), cross_deadlines.end(), [](auto deadline) {
                    return occt_repair::RepairClock::now() < deadline;
                })) {
                emit_bridge_progress("repair_cross_component", "open shells", -1.0);
                struct CompRefFace {
                    size_t comp_idx = 0;
                    occt_repair::RefFaceEntry entry;
                };
                std::vector<CompRefFace> world_refs;
                const double ref_tol = std::max(effective.sewing_tol_mm * 2.0, effective.max_tol_mm);
                // Compute the union bbox of open shells first so we only collect nearby closed faces.
                Bnd_Box open_union_bb;
                for (size_t ci = 0; ci < new_components.size() && has_total_time(); ++ci) {
                    if (occt_repair::RepairClock::now() >= cross_deadlines[ci]) continue;
                    const auto& c = new_components[ci];
                    occt_repair::BodyTopoCounts cur{};
                    occt_repair::accumulate_body_counts(c.local_shape, cur);
                    if (cur.open_shells == 0) continue;
                    BRepBndLib::Add(c.local_shape.Moved(c.world, Standard_False), open_union_bb);
                }
                if (!open_union_bb.IsVoid()) {
                    open_union_bb.Enlarge(ref_tol);
                    for (size_t ci = 0; ci < new_components.size() && has_total_time(); ++ci) {
                        const TopoDS_Shape placed =
                            new_components[ci].local_shape.Moved(new_components[ci].world, Standard_False);
                        Bnd_Box comp_bb;
                        BRepBndLib::Add(placed, comp_bb);
                        if (comp_bb.IsVoid() || comp_bb.IsOut(open_union_bb)) continue;
                        occt_repair::ShapeMap sol_map;
                        TopExp::MapShapes(placed, TopAbs_SOLID, sol_map);
                        for (int si = 1; si <= sol_map.Extent(); ++si) {
                            occt_repair::ShapeMap fm;
                            TopExp::MapShapes(sol_map(si), TopAbs_FACE, fm);
                            for (int fi = 1; fi <= fm.Extent(); ++fi) {
                                auto entry = occt_repair::make_ref_face_entry(TopoDS::Face(fm(fi)), ref_tol);
                                if (!entry.bbox.IsOut(open_union_bb)) {
                                    world_refs.push_back({ci, std::move(entry)});
                                }
                            }
                        }
                    }
                }
                if (!world_refs.empty()) {
                    bool any_cross_repaired = false;
                    for (size_t ci = 0; ci < new_components.size() && has_total_time(); ++ci) {
                        if (occt_repair::RepairClock::now() >= cross_deadlines[ci]) continue;
                        auto& c = new_components[ci];
                        occt_repair::BodyTopoCounts cur{};
                        occt_repair::accumulate_body_counts(c.local_shape, cur);
                        if (cur.open_shells == 0) continue;

                        const TopoDS_Shape placed = c.local_shape.Moved(c.world, Standard_False);
                        occt_repair::ShapeMap solids_m, shells_m, faces_m, owned_sh, owned_f;
                        TopExp::MapShapes(placed, TopAbs_SOLID, solids_m);
                        TopExp::MapShapes(placed, TopAbs_SHELL, shells_m);
                        TopExp::MapShapes(placed, TopAbs_FACE, faces_m);

                        std::vector<TopoDS_Shape> rebuilt_parts;
                        bool comp_changed = false;
                        for (int si = 1; si <= solids_m.Extent(); ++si) {
                            TopExp::MapShapes(solids_m(si), TopAbs_SHELL, owned_sh);
                            TopExp::MapShapes(solids_m(si), TopAbs_FACE, owned_f);
                            rebuilt_parts.push_back(solids_m(si));
                        }
                        for (int si = 1; si <= shells_m.Extent(); ++si) {
                            if (owned_sh.Contains(shells_m(si))) continue;
                            TopExp::MapShapes(shells_m(si), TopAbs_FACE, owned_f);
                            const TopoDS_Shell open_sh = TopoDS::Shell(shells_m(si));
                            Bnd_Box sh_bb;
                            BRepBndLib::Add(open_sh, sh_bb);
                            sh_bb.Enlarge(ref_tol);
                            std::vector<occt_repair::RefFaceEntry> nearby;
                            for (const auto& wr : world_refs) {
                                if (wr.comp_idx == ci) continue;
                                if (!wr.entry.bbox.IsOut(sh_bb)) {
                                    nearby.push_back(wr.entry);
                                }
                            }
                            TopoDS_Shape capped;
                            int32_t sc = 0, syn = 0;
                            if (!nearby.empty() && occt_repair::RepairClock::now() < cross_deadlines[ci] &&
                                occt_repair::try_cap_and_close_open_shell(
                                    open_sh, nearby, effective.sewing_tol_mm, effective.max_tol_mm,
                                    capped, sc, syn, cross_deadlines[ci])) {
                                rebuilt_parts.push_back(std::move(capped));
                                counters.duplicated_shared_faces += sc;
                                counters.synthesized_cap_faces += syn;
                                comp_changed = true;
                            } else {
                                rebuilt_parts.push_back(open_sh);
                            }
                        }
                        for (int fi = 1; fi <= faces_m.Extent(); ++fi) {
                            if (!owned_f.Contains(faces_m(fi))) {
                                rebuilt_parts.push_back(faces_m(fi));
                            }
                        }
                        if (comp_changed) {
                            const TopoDS_Shape fixed_world = combine_shapes(rebuilt_parts);
                            c.local_shape = c.world.IsIdentity()
                                ? fixed_world
                                : fixed_world.Moved(c.world.Inverted(), Standard_False);
                            any_cross_repaired = true;
                        }
                    }
                    if (any_cross_repaired) {
                        after_counts = {};
                        TopoDS_Compound rebuilt;
                        builder.MakeCompound(rebuilt);
                        for (const auto& c : new_components) {
                            occt_repair::accumulate_body_counts(c.local_shape, after_counts);
                            builder.Add(rebuilt, c.local_shape.Moved(c.world, Standard_False));
                        }
                        compound = rebuilt;
                    }
                }
            }

            repaired_root = (new_components.size() == 1)
                ? new_components.front().local_shape.Moved(new_components.front().world, Standard_False)
                : TopoDS_Shape(compound);
        } else {
            occt_repair::accumulate_body_counts(record->shape, before_counts);
            bool can_cross_repair = false;
            repaired_root = occt_repair::repair_prototype_shape(
                record->shape, effective, occt_repair::repair_deadline(proto_budget, total_deadline),
                counters, can_cross_repair);
            if (repaired_root.IsEqual(record->shape)) {
                after_counts = before_counts;
            } else {
                occt_repair::accumulate_body_counts(repaired_root, after_counts);
            }
        }

        if (repaired_root.IsNull()) {
            return error.no_handle(-3, "Solid repair produced no geometry");
        }

        // A budget fallback can retain the original topology, including closed but
        // sub-threshold solids. Do not advertise that fallback as watertight.
        const bool closed_candidates =
            after_counts.solids > 0 && after_counts.open_shells == 0 && after_counts.free_faces == 0;
        int32_t wt = 0;
        if (closed_candidates && new_components.size() > 64) {
            std::map<PreparedProtoKey, bool> wt_cache;
            bool all_wt = true;
            for (const auto& c : new_components) {
                const PreparedProtoKey key{
                    c.local_shape.TShape().get(),
                    static_cast<int>(c.local_shape.Orientation())
                };
                auto it = wt_cache.find(key);
                if (it == wt_cache.end()) {
                    it = wt_cache.emplace(key, is_watertight(c.local_shape)).first;
                }
                all_wt = all_wt && it->second;
            }
            wt = all_wt ? 1 : 0;
        } else if (closed_candidates) {
            wt = is_watertight(repaired_root) ? 1 : 0;
        }
        const uint64_t new_handle = store_shape(
            std::move(repaired_root), record->mesh_defaults, std::move(new_components), wt);
        if (new_handle == 0) {
            return error.no_handle(-3, "OCCT could not store repaired shape");
        }

        if (out_report) {
            out_report->solids_before = before_counts.solids;
            out_report->solids_after = after_counts.solids;
            out_report->open_shells_before = before_counts.open_shells;
            out_report->open_shells_after = after_counts.open_shells;
            out_report->free_faces_before = before_counts.free_faces;
            out_report->free_faces_after = after_counts.free_faces;
            out_report->free_edges_before = before_counts.free_edges;
            out_report->free_edges_after = after_counts.free_edges;
            out_report->non_manifold_edges_before = before_counts.non_manifold_edges;
            out_report->non_manifold_edges_after = after_counts.non_manifold_edges;
            out_report->duplicated_shared_faces = counters.duplicated_shared_faces;
            out_report->synthesized_cap_faces = counters.synthesized_cap_faces;
            out_report->canonical_faces_converted = counters.canonical_faces_converted;
            out_report->repaired_watertight = wt;
        }
        return new_handle;
    } catch (...) {
        return error.handle_exception();
    }
}

#else

uint64_t occt_bridge_filter_watertight_solids(uint64_t) {
    const BridgeError error("filter_watertight_solids");
    return error.no_handle(-4, "OCCT backend not enabled");
}

int32_t occt_bridge_inspect_solids(uint64_t, int32_t, OcctSolidDescriptor*, int32_t) {
    const BridgeError error("inspect_solids");
    return error.fail(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_extract_solid_handle(uint64_t, int32_t) {
    const BridgeError error("extract_solid_handle");
    return error.no_handle(-4, "OCCT backend not enabled");
}

uint64_t occt_bridge_repair_solids(uint64_t, const OcctRepairOptions*, OcctRepairReport* out_report) {
    const BridgeError error("repair_solids");
    if (out_report) *out_report = {};
    return error.no_handle(-4, "OCCT backend not enabled");
}

#endif

} // extern "C"
