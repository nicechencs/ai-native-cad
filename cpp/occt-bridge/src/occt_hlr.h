#pragma once

#include "occt_bridge.h"

class TopoDS_Shape;

namespace occt_hlr {
int32_t compute(const TopoDS_Shape& shape, const double toward_eye[3], const double view_x[3],
                double deflection_mm, OcctHlrResult& out);
void release(OcctHlrResult& out);
uint32_t analytic_curves(const OcctHlrResult& result, const OcctHlrAnalyticCurve** out_curves);
int32_t compute_section(const TopoDS_Shape& shape, const double plane_origin_mm[3],
                        const double plane_normal[3], const double view_x[3],
                        double deflection_mm, bool section_only, OcctSectionHlrResult& out);
void release_section(OcctSectionHlrResult& out);
uint32_t section_analytic_curves(const OcctSectionHlrResult& result,
                                 const OcctHlrAnalyticCurve** out_curves);
}
