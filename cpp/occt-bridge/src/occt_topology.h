#pragma once

#include "occt_bridge.h"

class BRepAdaptor_Surface;
class TopoDS_Face;
class TopoDS_Shape;

namespace occt_topology {
void describe_face(const TopoDS_Face& face, const BRepAdaptor_Surface& surface, OcctFaceDescriptor& out);
void extract(const TopoDS_Shape& shape, OcctTopologyResult& out);
void release(OcctTopologyResult& result);
}
