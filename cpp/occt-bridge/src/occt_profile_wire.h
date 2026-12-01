#pragma once

// Internal to the bridge_registry unity group. BridgeError is defined in occt_bridge.cpp.
#include "occt_bridge.h"

#include <BRepBuilderAPI_MakeEdge.hxx>
#include <BRepBuilderAPI_MakeWire.hxx>
#include <BRepLib.hxx>
#include <ElSLib.hxx>
#include <GC_MakeArcOfCircle.hxx>
#include <Geom2d_BSplineCurve.hxx>
#include <Geom2d_Ellipse.hxx>
#include <Geom2d_TrimmedCurve.hxx>
#include <Geom_Plane.hxx>
#include <Geom_TrimmedCurve.hxx>
#include <NCollection_Array1.hxx>
#include <Precision.hxx>
#include <ShapeCustom.hxx>
#include <Standard_Failure.hxx>
#include <TopExp.hxx>
#include <TopoDS_Vertex.hxx>
#include <TopoDS_Wire.hxx>
#include <gp_Ax2d.hxx>
#include <gp_Circ.hxx>
#include <gp_Elips2d.hxx>

#include <algorithm>
#include <cmath>
#include <numbers>
#include <numeric>
#include <utility>
#include <vector>

namespace {
namespace occt_profile_wire {

struct Pt2 {
    double u;
    double v;
};

inline double signed_area_2d(const std::vector<Pt2>& poly) {
    if (poly.size() < 3) return 0.0;
    const Pt2 origin = poly.front();
    double twice = 0.0;
    for (std::size_t i = 1; i + 1 < poly.size(); ++i) {
        const Pt2& a = poly[i];
        const Pt2& b = poly[i + 1];
        twice += (a.u - origin.u) * (b.v - origin.v) - (b.u - origin.u) * (a.v - origin.v);
    }
    return 0.5 * twice;
}

inline bool point_in_polygon_2d(Pt2 pt, const std::vector<Pt2>& poly) {
    if (poly.size() < 3) return false;
    bool inside = false;
    for (std::size_t i = 0, j = poly.size() - 1; i < poly.size(); j = i++) {
        const double xi = poly[i].u, yi = poly[i].v;
        const double xj = poly[j].u, yj = poly[j].v;
        if (((yi > pt.v) != (yj > pt.v)) &&
            (pt.u < (xj - xi) * (pt.v - yi) / ((yj - yi) + 1.0e-30) + xi)) {
            inside = !inside;
        }
    }
    return inside;
}

inline Pt2 interior_probe_2d(const std::vector<Pt2>& poly) {
    if (poly.empty()) return Pt2{0.0, 0.0};
    double su = 0.0, sv = 0.0;
    double vmin = poly[0].v, vmax = poly[0].v;
    for (const Pt2& p : poly) {
        su += p.u;
        sv += p.v;
        vmin = std::min(vmin, p.v);
        vmax = std::max(vmax, p.v);
    }
    const Pt2 centroid{su / static_cast<double>(poly.size()), sv / static_cast<double>(poly.size())};
    if (point_in_polygon_2d(centroid, poly)) return centroid;
    const double span_v = vmax - vmin;
    constexpr double kRatios[] = {0.5, 0.37, 0.63, 0.27, 0.73, 0.19, 0.81};
    Pt2 best_pt = centroid;
    double best_gap = -1.0;
    for (double ratio : kRatios) {
        const double scan_v = vmin + span_v * ratio;
        std::vector<double> xs;
        for (std::size_t i = 0; i < poly.size(); ++i) {
            const Pt2& a = poly[i];
            const Pt2& b = poly[(i + 1) % poly.size()];
            if ((a.v <= scan_v && b.v > scan_v) || (b.v <= scan_v && a.v > scan_v)) {
                const double t = (scan_v - a.v) / (b.v - a.v);
                xs.push_back(a.u + t * (b.u - a.u));
            }
        }
        std::sort(xs.begin(), xs.end());
        for (std::size_t k = 0; k + 1 < xs.size(); k += 2) {
            const double gap = xs[k + 1] - xs[k];
            const Pt2 cand{0.5 * (xs[k] + xs[k + 1]), scan_v};
            if (gap > best_gap && point_in_polygon_2d(cand, poly)) {
                best_gap = gap;
                best_pt = cand;
            }
        }
        if (best_gap > 0.0) {
            return best_pt;
        }
    }
    return best_pt;
}

inline bool has_range(const void* buffer, int32_t size, int32_t offset, int64_t count) {
    return buffer && offset >= 0 && size >= offset && count <= size - offset;
}

inline Handle(Geom2d_BSplineCurve) make_bspline(const OcctBSpline2DDesc& desc,
                                               const OcctProfileAuxBuffer& aux) {
    const bool periodic = desc.closed != 0;
    const bool rational = desc.rational != 0;
    if (desc.degree < 1 || desc.degree > Geom2d_BSplineCurve::MaxDegree() ||
        desc.pole_count <= desc.degree || desc.knot_count < 2 ||
        !has_range(aux.doubles, aux.double_count, desc.pole_offset, 2LL * desc.pole_count) ||
        !has_range(aux.doubles, aux.double_count, desc.knot_offset, desc.knot_count) ||
        !has_range(aux.ints, aux.int_count, desc.mult_offset, desc.knot_count) ||
        (rational && !has_range(aux.doubles, aux.double_count, desc.weight_offset, desc.pole_count))) {
        return {};
    }

    const double* knot_values = aux.doubles + desc.knot_offset;
    const int32_t* mult_values = aux.ints + desc.mult_offset;
    int64_t sum = 0;
    for (int32_t i = 0; i < desc.knot_count; ++i) {
        const bool at_end = i == 0 || i == desc.knot_count - 1;
        const int32_t max_mult = desc.degree + (!periodic && at_end ? 1 : 0);
        if (mult_values[i] < 1 || mult_values[i] > max_mult || !std::isfinite(knot_values[i]) ||
            (i > 0 && !(knot_values[i - 1] < knot_values[i]))) return {};
        sum += mult_values[i];
    }
    if (periodic && mult_values[0] != mult_values[desc.knot_count - 1]) return {};
    const int32_t excess = periodic ? mult_values[0] : desc.degree + 1;
    if (sum - excess != desc.pole_count ||
        !std::isfinite(knot_values[desc.knot_count - 1] - knot_values[0])) return {};

    const double* pole_values = aux.doubles + desc.pole_offset;
    NCollection_Array1<gp_Pnt2d> poles(1, desc.pole_count);
    for (int32_t i = 0; i < desc.pole_count; ++i) {
        const double u = pole_values[2LL * i];
        const double v = pole_values[2LL * i + 1];
        if (!std::isfinite(u) || !std::isfinite(v)) return {};
        poles.SetValue(i + 1, gp_Pnt2d(u, v));
    }
    NCollection_Array1<double> knots(1, desc.knot_count);
    NCollection_Array1<int> mults(1, desc.knot_count);
    for (int32_t i = 0; i < desc.knot_count; ++i) {
        knots.SetValue(i + 1, knot_values[i]);
        mults.SetValue(i + 1, mult_values[i]);
    }
    if (!rational) return new Geom2d_BSplineCurve(poles, knots, mults, desc.degree, periodic);

    const double* weight_values = aux.doubles + desc.weight_offset;
    NCollection_Array1<double> weights(1, desc.pole_count);
    for (int32_t i = 0; i < desc.pole_count; ++i) {
        const double weight = weight_values[i];
        if (!std::isfinite(weight) || weight <= 0.0) return {};
        weights.SetValue(i + 1, weight);
    }
    return new Geom2d_BSplineCurve(poles, weights, knots, mults, desc.degree, periodic);
}

inline Handle(Geom2d_Curve) make_ellipse(const OcctEllipse2DDesc& desc) {
    if (!std::isfinite(desc.center_u) || !std::isfinite(desc.center_v) ||
        !std::isfinite(desc.rx) || !std::isfinite(desc.ry) ||
        std::min(desc.rx, desc.ry) <= Precision::Confusion() ||
        !std::isfinite(desc.rotation_rad) || !std::isfinite(desc.start_rad) ||
        !std::isfinite(desc.end_rad)) return {};

    constexpr double half_pi = std::numbers::pi / 2.0;
    constexpr double period = 2.0 * std::numbers::pi;
    const double shift = desc.ry > desc.rx ? half_pi : 0.0;
    const double angle = std::remainder(desc.rotation_rad, period) + shift;
    const gp_Ax2d major(gp_Pnt2d(desc.center_u, desc.center_v), gp_Dir2d(std::cos(angle), std::sin(angle)));
    const bool ccw = desc.ccw != 0;
    Handle(Geom2d_Ellipse) ellipse = new Geom2d_Ellipse(
        gp_Elips2d(major, std::max(desc.rx, desc.ry), std::min(desc.rx, desc.ry), ccw));
    if (desc.full_ellipse != 0) return ellipse;

    // With an indirect axis, increasing parameter follows the clockwise arc.
    const double sense = ccw ? 1.0 : -1.0;
    const double start = sense * (std::remainder(desc.start_rad, period) - shift);
    const double end = sense * (std::remainder(desc.end_rad, period) - shift);
    double span = std::fmod(end - start, period);
    if (std::abs(span) <= Precision::Angular()) return {};
    if (span < 0.0) span += period;
    if (period - span <= Precision::Angular()) return {};
    return new Geom2d_TrimmedCurve(ellipse, start, start + span, Standard_True, Standard_False);
}

inline bool sample_curve(const Geom2d_Curve& curve, double first, double last, int steps,
                         std::vector<Pt2>& poly) {
    for (int i = 0; i < steps; ++i) {
        const gp_Pnt2d uv = curve.Value(std::lerp(first, last, static_cast<double>(i) / steps));
        if (!std::isfinite(uv.X()) || !std::isfinite(uv.Y())) return false;
        poly.push_back({uv.X(), uv.Y()});
    }
    return true;
}

inline bool sample_exact_segment(const Handle(Geom2d_Curve)& curve, std::vector<Pt2>& poly) {
    const auto spline = Handle(Geom2d_BSplineCurve)::DownCast(curve);
    if (spline.IsNull()) return sample_curve(*curve, curve->FirstParameter(), curve->LastParameter(), 64, poly);

    // Sample each active knot span so short spans still contribute to containment.
    const int first = spline->FirstUKnotIndex();
    const int last = spline->LastUKnotIndex();
    if (last <= first) return false;
    const int steps = std::max(4, 64 / (last - first));
    for (int i = first; i < last; ++i) {
        if (!sample_curve(*curve, spline->Knot(i), spline->Knot(i + 1), steps, poly)) return false;
    }
    return true;
}

// A non-null polygon requests winding/containment samples and enables the
// legacy multi-loop snapping rule. Single framed sections keep input winding.
inline TopoDS_Wire make_wire(const BridgeError& error, const gp_Pln& plane,
                             const OcctProfileSegment2D* segments, int32_t count,
                             const OcctProfileAuxBuffer* aux, std::vector<Pt2>* poly = nullptr) {
    const auto invalid = [&](const char* message) -> TopoDS_Wire {
        error.no_handle(-1, message);
        return {};
    };
    if (!segments || count <= 0) return invalid("Each profile loop must contain at least one segment");
    std::vector<OcctProfileSegment2D> chain(segments, segments + count);
    bool closed_segment = false;
    for (const auto& s : chain) {
        if (s.kind < 0 || s.kind > 4 || !std::isfinite(s.u0) || !std::isfinite(s.v0) ||
            !std::isfinite(s.u1) || !std::isfinite(s.v1) || !std::isfinite(s.u_mid) ||
            !std::isfinite(s.v_mid)) return invalid("Profile segment kind must be 0..4 with finite coordinates");
        if (s.kind == 3 && (!aux || !has_range(aux->ellipses, aux->ellipse_count, s.reserved, 1))) {
            return invalid("Missing or out-of-range ellipse descriptor");
        }
        if (s.kind == 4 && (!aux || !has_range(aux->bsplines, aux->bspline_count, s.reserved, 1))) {
            return invalid("Missing or out-of-range B-spline descriptor");
        }
        closed_segment = s.kind == 2 || (s.kind == 3 && aux->ellipses[s.reserved].full_ellipse != 0) ||
                         (s.kind == 4 && aux->bsplines[s.reserved].closed != 0);
        if (closed_segment && count != 1) {
            return invalid("A full conic or periodic spline must be the sole loop segment");
        }
    }

    const double tolerance = Precision::Confusion();
    if (!closed_segment) {
        for (int32_t i = 0; i < count; ++i) {
            auto& s = chain[i];
            auto& next = chain[(i + 1) % count];
            const bool snap_legacy = poly && s.kind < 3 && next.kind < 3;
            const double gap = std::hypot(s.u1 - next.u0, s.v1 - next.v0);
            if (gap > (snap_legacy ? 1.0e-2 : tolerance)) {
                return invalid("Profile segments in a loop do not form a closed chain");
            }
            if (snap_legacy && gap > 0.0) {
                s.u1 = next.u0 = std::midpoint(s.u1, next.u0);
                s.v1 = next.v0 = std::midpoint(s.v1, next.v0);
            }
        }
    }

    Handle(Geom_Plane) surface;
    BRepBuilderAPI_MakeWire wire;
    int32_t edge_count = 0;
    for (const auto& s : chain) {
        TopoDS_Edge edge;
        if (s.kind == 2) {
            if (s.u1 <= tolerance) return invalid("Circle profile radius must exceed OCCT confusion tolerance");
            const gp_Ax2 axes(ElSLib::Value(s.u0, s.v0, plane), plane.Axis().Direction(),
                              plane.Position().XDirection());
            BRepBuilderAPI_MakeEdge builder(gp_Circ(axes, s.u1));
            if (!builder.IsDone()) return invalid("OCCT could not construct profile circle");
            edge = builder.Edge();
            if (!poly && s.v1 < 0.0) edge.Reverse();
            if (poly) {
                constexpr int steps = 64;
                for (int i = 0; i < steps; ++i) {
                    const double angle = 2.0 * std::numbers::pi * i / steps;
                    poly->push_back({s.u0 + s.u1 * std::cos(angle), s.v0 + s.u1 * std::sin(angle)});
                }
            }
        } else if (s.kind < 2) {
            if (std::hypot(s.u1 - s.u0, s.v1 - s.v0) <= tolerance) {
                if (poly) continue; // Multi-loop callers historically drop zero-length legacy edges.
                return invalid("Profile loop contains a zero-length line or arc");
            }
            const gp_Pnt start = ElSLib::Value(s.u0, s.v0, plane);
            const gp_Pnt end = ElSLib::Value(s.u1, s.v1, plane);
            if (poly) poly->push_back({s.u0, s.v0});
            if (s.kind == 0) {
                BRepBuilderAPI_MakeEdge builder(start, end);
                if (!builder.IsDone()) return invalid("OCCT could not construct profile line");
                edge = builder.Edge();
            } else {
                const GC_MakeArcOfCircle arc(start, ElSLib::Value(s.u_mid, s.v_mid, plane), end);
                if (!arc.IsDone()) return invalid("OCCT could not construct 3-point arc of circle");
                const auto& curve = arc.Value();
                BRepBuilderAPI_MakeEdge builder(curve);
                if (!builder.IsDone()) return invalid("OCCT could not construct profile circular arc edge");
                edge = builder.Edge();
                if (poly) {
                    constexpr int steps = 16;
                    for (int i = 1; i < steps; ++i) {
                        const double param = std::lerp(curve->FirstParameter(), curve->LastParameter(),
                                                       static_cast<double>(i) / steps);
                        Pt2 uv{};
                        ElSLib::Parameters(plane, curve->Value(param), uv.u, uv.v);
                        poly->push_back(uv);
                    }
                }
            }
        } else {
            try {
                Handle(Geom2d_Curve) curve;
                if (s.kind == 3) curve = make_ellipse(aux->ellipses[s.reserved]);
                else curve = make_bspline(aux->bsplines[s.reserved], *aux);
                if (curve.IsNull()) return invalid("Invalid ellipse or B-spline descriptor");
                if (!closed_segment &&
                    (!curve->Value(curve->FirstParameter()).IsEqual(gp_Pnt2d(s.u0, s.v0), tolerance) ||
                     !curve->Value(curve->LastParameter()).IsEqual(gp_Pnt2d(s.u1, s.v1), tolerance))) {
                    return invalid("Exact profile curve endpoints do not match the segment");
                }
                if (surface.IsNull()) surface = new Geom_Plane(plane);
                BRepBuilderAPI_MakeEdge builder(curve, surface);
                if (!builder.IsDone()) return invalid("OCCT could not construct edge on the sketch plane");
                edge = builder.Edge();
                if (!BRepLib::BuildCurve3d(edge)) return invalid("OCCT could not build the 3D profile curve");
                if (poly && !sample_exact_segment(curve, *poly)) return invalid("Nonfinite profile curve sample");
                closed_segment = count == 1 && curve->IsClosed();
            } catch (const Standard_Failure&) {
                return invalid("OCCT rejected the ellipse or B-spline geometry");
            }
        }
        wire.Add(edge);
        if (!wire.IsDone()) return invalid("OCCT could not connect the profile edges");
        ++edge_count;
    }
    if (!wire.IsDone() || (edge_count < 2 && !closed_segment)) {
        return invalid("Profile wire requires a closed curve or at least two valid edges");
    }
    TopoDS_Vertex first, last;
    TopExp::Vertices(wire.Wire(), first, last);
    if (first.IsNull() || !first.IsSame(last)) return invalid("Profile wire failed topological closure check");
    return wire.Wire();
}

struct BuiltProfileLoop {
    TopoDS_Wire wire;       // CCW for outer, CW for hole (face boundary orientation)
    TopoDS_Wire solid_wire; // Always CCW (outward solid extrusion/sweep/loft orientation)
    std::vector<Pt2> poly;
    double abs_area;
    Pt2 probe;
};

inline bool build_profile_loop_2d(const BridgeError& error, const gp_Pln& plane,
                                  const OcctProfileSegment2D* segments, int32_t count,
                                  const OcctProfileAuxBuffer* aux, bool is_outer, BuiltProfileLoop* out) {
    BuiltProfileLoop built{};
    auto wire = make_wire(error, plane, segments, count, aux, &built.poly);
    if (wire.IsNull()) return false;

    if (count == 1 && segments[0].kind == 2) {
        const auto& circle = segments[0];
        built.abs_area = std::numbers::pi * circle.u1 * circle.u1;
        built.probe = {circle.u0, circle.v0};
    } else {
        const double area = signed_area_2d(built.poly);
        if (!std::isfinite(area) || std::abs(area) <= 1.0e-7) {
            error.no_handle(-1, "Profile loop has zero enclosed area");
            return false;
        }
        if (area < 0.0) wire.Reverse();
        built.abs_area = std::abs(area);
        built.probe = interior_probe_2d(built.poly);
    }
    built.solid_wire = wire;
    built.wire = wire;
    if (!is_outer) built.wire.Reverse();
    *out = std::move(built);
    return true;
}

// Keep swept spline faces in B-spline form for inspection and exchange without
// converting planar caps or elementary surfaces.
inline TopoDS_Shape convert_swept_splines(const TopoDS_Shape& shape,
                                         const OcctProfileSegment2D* segments, int32_t count,
                                         bool revolve) {
    if (std::any_of(segments, segments + count, [](const auto& s) { return s.kind == 4; })) {
        return ShapeCustom::ConvertToBSpline(shape, !revolve, revolve, Standard_False);
    }
    return shape;
}

} // namespace occt_profile_wire
} // namespace
