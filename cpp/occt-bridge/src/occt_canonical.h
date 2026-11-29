#pragma once

#if defined(AI_NATIVE_CAD_HAS_OCCT)

#include <BRepAdaptor_Surface.hxx>
#include <BRepTools.hxx>
#include <BRep_Tool.hxx>
#include <GeomConvert_SurfToAnaSurf.hxx>
#include <Geom_BSplineSurface.hxx>
#include <Geom_BezierSurface.hxx>
#include <Geom_ConicalSurface.hxx>
#include <Geom_CylindricalSurface.hxx>
#include <Geom_Plane.hxx>
#include <Geom_SphericalSurface.hxx>
#include <Geom_Surface.hxx>
#include <Geom_ToroidalSurface.hxx>
#include <ShapeAnalysis_CanonicalRecognition.hxx>
#include <TopAbs_Orientation.hxx>
#include <TopLoc_Location.hxx>
#include <TopoDS_Face.hxx>
#include <gp_Ax1.hxx>
#include <gp_Cone.hxx>
#include <gp_Cylinder.hxx>
#include <gp_Dir.hxx>
#include <gp_Pln.hxx>
#include <gp_Pnt.hxx>
#include <gp_Sphere.hxx>
#include <gp_Torus.hxx>
#include <gp_Vec.hxx>

#include <cmath>
#include <cstdint>

namespace occt_canonical {

// Tight tolerance (1 micron = 1e-3 mm) for canonical analytic recognition on
// IGES BSpline / SurfaceOfRevolution faces without misclassifying freeform NURBS.
constexpr double kCanonicalToleranceMm = 1.0e-3;

struct CanonicalSurfaceInfo {
    int32_t surface_kind = 6; // 0=Plane, 1=Cylinder, 2=Cone, 3=Sphere, 4=Torus, 5=BSpline, 6=Other
    bool has_axis = false;
    bool has_origin = false;
    bool converted_from_non_analytic = false;
    double normal_or_axis[3]{0.0, 0.0, 0.0};
    double origin_or_center[3]{0.0, 0.0, 0.0};
    double radius_mm = 0.0;
};

inline void copy_xyz_canonical(const gp_XYZ& xyz, double out[3]) noexcept {
    out[0] = xyz.X();
    out[1] = xyz.Y();
    out[2] = xyz.Z();
}

inline bool face_outward_normal_at_mid(const TopoDS_Face& face, const BRepAdaptor_Surface& surf,
                                       gp_Dir& out_dir) {
    try {
        const double u_mid = 0.5 * (surf.FirstUParameter() + surf.LastUParameter());
        const double v_mid = 0.5 * (surf.FirstVParameter() + surf.LastVParameter());
        if (!std::isfinite(u_mid) || !std::isfinite(v_mid)) return false;
        gp_Pnt p;
        gp_Vec du, dv;
        surf.D1(u_mid, v_mid, p, du, dv);
        gp_Vec n = du.Crossed(dv);
        if (n.Magnitude() <= 1.0e-12) return false;
        if (face.Orientation() == TopAbs_REVERSED) n.Reverse();
        out_dir = gp_Dir(n);
        return true;
    } catch (...) {
        return false;
    }
}

inline CanonicalSurfaceInfo classify_face(const TopoDS_Face& face,
                                          const BRepAdaptor_Surface& surface,
                                          double canonical_tol = kCanonicalToleranceMm) {
    CanonicalSurfaceInfo info;
    const auto set_axis = [&](const gp_Ax1& axis) {
        copy_xyz_canonical(axis.Direction().XYZ(), info.normal_or_axis);
        copy_xyz_canonical(axis.Location().XYZ(), info.origin_or_center);
        info.has_axis = true;
        info.has_origin = true;
    };

    const GeomAbs_SurfaceType kind = surface.GetType();
    switch (kind) {
        case GeomAbs_Plane: {
            info.surface_kind = 0;
            set_axis(surface.Plane().Axis());
            gp_Pnt p;
            gp_Vec du, dv;
            surface.D1(0.0, 0.0, p, du, dv);
            gp_Vec n = du.Crossed(dv);
            if (n.Magnitude() > 1.0e-12) {
                gp_Dir normal(n);
                if (face.Orientation() == TopAbs_REVERSED) normal.Reverse();
                copy_xyz_canonical(normal.XYZ(), info.normal_or_axis);
            }
            return info;
        }
        case GeomAbs_Cylinder: {
            info.surface_kind = 1;
            const auto cylinder = surface.Cylinder();
            set_axis(cylinder.Axis());
            info.radius_mm = cylinder.Radius();
            return info;
        }
        case GeomAbs_Cone: {
            info.surface_kind = 2;
            const auto cone = surface.Cone();
            set_axis(cone.Axis());
            const double v_mid = 0.5 * (surface.FirstVParameter() + surface.LastVParameter());
            const double r = std::isfinite(v_mid)
                ? std::abs(cone.RefRadius() + v_mid * std::sin(cone.SemiAngle()))
                : std::abs(cone.RefRadius());
            if (std::isfinite(r) && r > 0.0) info.radius_mm = r;
            return info;
        }
        case GeomAbs_Sphere: {
            info.surface_kind = 3;
            const auto sphere = surface.Sphere();
            set_axis(sphere.Position().Axis());
            info.radius_mm = sphere.Radius();
            return info;
        }
        case GeomAbs_Torus: {
            info.surface_kind = 4;
            const auto torus = surface.Torus();
            set_axis(torus.Axis());
            info.radius_mm = torus.MajorRadius();
            return info;
        }
        default:
            break;
    }

    // Attempt exact canonical analytic recognition on BSpline / Bezier /
    // SurfaceOfRevolution / SurfaceOfExtrusion / Offset surfaces (common in
    // SolidWorks/Creo IGES exports).
    const bool candidate =
        kind == GeomAbs_BSplineSurface || kind == GeomAbs_BezierSurface ||
        kind == GeomAbs_SurfaceOfRevolution || kind == GeomAbs_SurfaceOfExtrusion ||
        kind == GeomAbs_OffsetSurface;
    if (candidate && canonical_tol > 0.0) {
        TopLoc_Location raw_loc;
        Handle(Geom_Surface) raw_surf = BRep_Tool::Surface(face, raw_loc);

        // Ultra-fast path for bilinear (degree 1x1) planar BSpline patches exported by
        // SolidWorks IGES: verify pole coplanarity directly in nanoseconds.
        if (kind == GeomAbs_BSplineSurface && !raw_surf.IsNull()) {
            if (auto bs = Handle(Geom_BSplineSurface)::DownCast(raw_surf);
                !bs.IsNull() && bs->UDegree() == 1 && bs->VDegree() == 1 &&
                !bs->IsURational() && !bs->IsVRational() &&
                bs->NbUPoles() <= 8 && bs->NbVPoles() <= 8) {
                const gp_Trsf trsf = raw_loc.Transformation();
                const gp_Pnt p0 = bs->Pole(1, 1).Transformed(trsf);
                gp_Vec v1, normal;
                bool has_v1 = false, has_normal = false;
                for (int iu = 1; iu <= bs->NbUPoles() && !has_normal; ++iu) {
                    for (int iv = 1; iv <= bs->NbVPoles() && !has_normal; ++iv) {
                        const gp_Vec d(p0, bs->Pole(iu, iv).Transformed(trsf));
                        if (d.Magnitude() <= 1.0e-7) continue;
                        if (!has_v1) {
                            v1 = d;
                            has_v1 = true;
                        } else {
                            const gp_Vec cr = v1.Crossed(d);
                            if (cr.Magnitude() > 1.0e-7) {
                                normal = cr;
                                has_normal = true;
                            }
                        }
                    }
                }
                if (has_normal) {
                    const gp_Dir ndir(normal);
                    bool coplanar = true;
                    for (int iu = 1; iu <= bs->NbUPoles() && coplanar; ++iu) {
                        for (int iv = 1; iv <= bs->NbVPoles(); ++iv) {
                            const gp_Vec d(p0, bs->Pole(iu, iv).Transformed(trsf));
                            if (std::abs(d.Dot(gp_Vec(ndir))) > canonical_tol) {
                                coplanar = false;
                                break;
                            }
                        }
                    }
                    if (coplanar) {
                        info.surface_kind = 0;
                        info.converted_from_non_analytic = true;
                        gp_Dir pln_dir = ndir;
                        gp_Dir outward;
                        if (face_outward_normal_at_mid(face, surface, outward) &&
                            pln_dir.Dot(outward) < 0.0) {
                            pln_dir.Reverse();
                        }
                        copy_xyz_canonical(pln_dir.XYZ(), info.normal_or_axis);
                        copy_xyz_canonical(p0.XYZ(), info.origin_or_center);
                        info.has_axis = true;
                        info.has_origin = true;
                        return info;
                    }
                }
            }
        }

        try {
            ShapeAnalysis_CanonicalRecognition rec(face);
            gp_Pln pln;
            if (rec.IsPlane(canonical_tol, pln)) {
                info.surface_kind = 0;
                info.converted_from_non_analytic = true;
                set_axis(pln.Axis());
                gp_Dir outward;
                if (face_outward_normal_at_mid(face, surface, outward)) {
                    gp_Dir pln_dir = pln.Axis().Direction();
                    if (pln_dir.Dot(outward) < 0.0) pln_dir.Reverse();
                    copy_xyz_canonical(pln_dir.XYZ(), info.normal_or_axis);
                }
                return info;
            }
            rec.ClearStatus();
            gp_Cylinder cyl;
            if (rec.IsCylinder(canonical_tol, cyl)) {
                info.surface_kind = 1;
                info.converted_from_non_analytic = true;
                set_axis(cyl.Axis());
                info.radius_mm = cyl.Radius();
                return info;
            }
            rec.ClearStatus();
            gp_Cone cone;
            if (rec.IsCone(canonical_tol, cone)) {
                info.surface_kind = 2;
                info.converted_from_non_analytic = true;
                set_axis(cone.Axis());
                const double r = std::abs(cone.RefRadius());
                if (std::isfinite(r) && r > 0.0) info.radius_mm = r;
                return info;
            }
            rec.ClearStatus();
            gp_Sphere sph;
            if (rec.IsSphere(canonical_tol, sph)) {
                info.surface_kind = 3;
                info.converted_from_non_analytic = true;
                set_axis(sph.Position().Axis());
                info.radius_mm = sph.Radius();
                return info;
            }
        } catch (...) {
            // Fall through to GeomConvert / non-analytic classification.
        }

        // Check torus (and any swept revolution missed above) via GeomConvert_SurfToAnaSurf.
        // Only swept surfaces or low-order rational NURBS/Bezier can represent exact tori;
        // skipping dense non-rational freeform BSplines avoids 10-50ms/face nonlinear fitting.
        bool try_ana_convert =
            (kind == GeomAbs_SurfaceOfRevolution || kind == GeomAbs_SurfaceOfExtrusion);
        if (!try_ana_convert && !raw_surf.IsNull()) {
            if (auto bs = Handle(Geom_BSplineSurface)::DownCast(raw_surf); !bs.IsNull()) {
                try_ana_convert = (bs->IsURational() || bs->IsVRational()) &&
                    bs->NbUPoles() <= 25 && bs->NbVPoles() <= 25;
            } else if (auto bz = Handle(Geom_BezierSurface)::DownCast(raw_surf); !bz.IsNull()) {
                try_ana_convert = (bz->IsURational() || bz->IsVRational()) &&
                    bz->NbUPoles() <= 25 && bz->NbVPoles() <= 25;
            }
        }
        if (try_ana_convert && !raw_surf.IsNull()) {
            try {
                double u1 = 0.0, u2 = 0.0, v1 = 0.0, v2 = 0.0;
                BRepTools::UVBounds(face, u1, u2, v1, v2);
                if (std::isfinite(u1) && std::isfinite(u2) && std::isfinite(v1) && std::isfinite(v2) &&
                    u2 > u1 && v2 > v1) {
                    GeomConvert_SurfToAnaSurf conv(raw_surf);
                    Handle(Geom_Surface) ana = conv.ConvertToAnalytical(canonical_tol, u1, u2, v1, v2);
                    if (!ana.IsNull()) {
                        const gp_Trsf trsf = raw_loc.Transformation();
                        if (auto tor = Handle(Geom_ToroidalSurface)::DownCast(ana); !tor.IsNull()) {
                            gp_Torus t = tor->Torus().Transformed(trsf);
                            info.surface_kind = 4;
                            info.converted_from_non_analytic = true;
                            set_axis(t.Axis());
                            info.radius_mm = t.MajorRadius();
                            return info;
                        }
                        if (auto cyl = Handle(Geom_CylindricalSurface)::DownCast(ana); !cyl.IsNull()) {
                            gp_Cylinder c = cyl->Cylinder().Transformed(trsf);
                            info.surface_kind = 1;
                            info.converted_from_non_analytic = true;
                            set_axis(c.Axis());
                            info.radius_mm = c.Radius();
                            return info;
                        }
                        if (auto sph = Handle(Geom_SphericalSurface)::DownCast(ana); !sph.IsNull()) {
                            gp_Sphere s = sph->Sphere().Transformed(trsf);
                            info.surface_kind = 3;
                            info.converted_from_non_analytic = true;
                            set_axis(s.Position().Axis());
                            info.radius_mm = s.Radius();
                            return info;
                        }
                        if (auto con = Handle(Geom_ConicalSurface)::DownCast(ana); !con.IsNull()) {
                            gp_Cone c = con->Cone().Transformed(trsf);
                            info.surface_kind = 2;
                            info.converted_from_non_analytic = true;
                            set_axis(c.Axis());
                            if (std::isfinite(c.RefRadius()) && c.RefRadius() > 0.0) {
                                info.radius_mm = std::abs(c.RefRadius());
                            }
                            return info;
                        }
                        if (auto pln = Handle(Geom_Plane)::DownCast(ana); !pln.IsNull()) {
                            gp_Pln p = pln->Pln().Transformed(trsf);
                            info.surface_kind = 0;
                            info.converted_from_non_analytic = true;
                            set_axis(p.Axis());
                            gp_Dir outward;
                            if (face_outward_normal_at_mid(face, surface, outward)) {
                                gp_Dir pln_dir = p.Axis().Direction();
                                if (pln_dir.Dot(outward) < 0.0) pln_dir.Reverse();
                                copy_xyz_canonical(pln_dir.XYZ(), info.normal_or_axis);
                            }
                            return info;
                        }
                    }
                }
            } catch (...) {
                // Keep original non-analytic surface classification.
            }
        }
    }

    info.surface_kind = (kind == GeomAbs_BSplineSurface) ? 5 : 6;
    return info;
}

inline int32_t surface_kind(const TopoDS_Face& face, double canonical_tol = kCanonicalToleranceMm) {
    TopLoc_Location location;
    if (BRep_Tool::Surface(face, location).IsNull()) return 6;
    const BRepAdaptor_Surface surface(face);
    return classify_face(face, surface, canonical_tol).surface_kind;
}

} // namespace occt_canonical

#endif
