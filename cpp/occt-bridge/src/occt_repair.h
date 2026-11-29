#pragma once

#if defined(AI_NATIVE_CAD_HAS_OCCT)

#include <TopoDS_Shape.hxx>
#include <cstdint>

namespace occt_repair {

// Count vertices with disconnected face fans or more than two boundary uses.
// Pass one body or one group of free faces. Inspect assembly bodies separately.
int32_t count_non_manifold_vertices(const TopoDS_Shape& shape);

// If `surfaces` contains non-manifold (>=3-face) shared-face junctions between
// touching bodies (e.g. 2 bodies sharing 1 exported face), split/duplicate the
// shared faces and recover independent closed solids. Returns a null shape if
// no non-manifold shared-face junction was found (caller proceeds with regular
// manifold sewing).
TopoDS_Shape try_repair_shared_face_surfaces(
    const TopoDS_Shape& combined_surfaces,
    double sewing_tol_mm,
    int32_t* out_duplicated_faces = nullptr,
    TopoDS_Shape* out_fallback_sewed = nullptr);

} // namespace occt_repair

#endif
