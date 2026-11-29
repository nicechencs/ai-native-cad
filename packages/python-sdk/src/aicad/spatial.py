"""Spatial math for right-handed, Z-up CAD models in millimetres and degrees.

Matrices store rows and act on column vectors. Euler angles are ``(rx, ry, rz)``
and apply X, then Y, then Z rotation (``Rz @ Ry @ Rx``).
"""

import math
from dataclasses import dataclass
from typing import Sequence, cast

Vec3 = tuple[float, float, float]
Matrix3 = tuple[Vec3, Vec3, Vec3]
Row4 = tuple[float, float, float, float]
Matrix4 = tuple[Row4, Row4, Row4, Row4]

_ZERO: Vec3 = (0.0, 0.0, 0.0)
_X: Vec3 = (1.0, 0.0, 0.0)
_Y: Vec3 = (0.0, 1.0, 0.0)
_Z: Vec3 = (0.0, 0.0, 1.0)
_AXES: Matrix3 = (_X, _Y, _Z)
_AFFINE_ROW: Row4 = (0.0, 0.0, 0.0, 1.0)
_EPS = 1e-12
_RIGID_TOL = 1e-9


def _vec(values: Sequence[float]) -> Vec3:
    x, y, z = map(float, values)
    if not all(map(math.isfinite, (x, y, z))):
        raise ValueError("vector components must be finite")
    return x, y, z


def _add(a: Sequence[float], b: Sequence[float]) -> Vec3:
    return a[0] + b[0], a[1] + b[1], a[2] + b[2]


def _sub(a: Sequence[float], b: Sequence[float]) -> Vec3:
    return a[0] - b[0], a[1] - b[1], a[2] - b[2]


def _scale(v: Sequence[float], factor: float) -> Vec3:
    return v[0] * factor, v[1] * factor, v[2] * factor


def _dot(a: Sequence[float], b: Sequence[float]) -> float:
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _cross(a: Sequence[float], b: Sequence[float]) -> Vec3:
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def _unit(v: Sequence[float], message: str = "expected a nonzero vector") -> Vec3:
    x, y, z = _vec(v)
    largest = max(abs(x), abs(y), abs(z))
    if largest == 0.0:
        raise ValueError(message)
    scaled = (x / largest, y / largest, z / largest)
    return _scale(scaled, 1.0 / math.hypot(*scaled))


def _unit_cross(a: Sequence[float], b: Sequence[float]) -> Vec3:
    cross = _cross(_unit(a), _unit(b))
    if math.hypot(*cross) <= _EPS:
        raise ValueError("expected non-collinear vectors")
    return _unit(cross)


def _least_aligned_axis(v: Vec3) -> Vec3:
    return min(_AXES, key=lambda axis: abs(_dot(axis, v)))


def _transpose(m: Matrix3) -> Matrix3:
    a, b, c = m
    return (a[0], b[0], c[0]), (a[1], b[1], c[1]), (a[2], b[2], c[2])


def _apply(m: Matrix3, v: Sequence[float]) -> Vec3:
    return _dot(m[0], v), _dot(m[1], v), _dot(m[2], v)


def _is_rotation(m: Matrix3, tol: float) -> bool:
    return (
        all(abs(_dot(row, row) - 1.0) <= tol for row in m)
        and all(abs(_dot(m[i], m[j])) <= tol for i, j in ((0, 1), (0, 2), (1, 2)))
        and abs(_dot(m[0], _cross(m[1], m[2])) - 1.0) <= tol
    )


def _euler_from_rotation(r: Matrix3) -> Vec3:
    cos_y = max(math.hypot(r[2][1], r[2][2]), math.hypot(r[0][0], r[1][0]))
    ry = math.atan2(-r[2][0], cos_y)
    if abs(r[2][0]) >= 1.0 - _EPS and cos_y < 1e-15:
        rx, rz = 0.0, math.atan2(-r[0][1], r[1][1])
    else:
        # Undo yaw on the second row, as in the Rust assembly pose conversion.
        cz, sz = r[0][0], r[1][0]
        rz = math.atan2(sz, cz)
        rx = math.atan2(sz * r[0][2] - cz * r[1][2], cz * r[1][1] - sz * r[0][1])
    return math.degrees(rx), math.degrees(ry), math.degrees(rz)


@dataclass(frozen=True)
class Quat:
    """Quaternion in vector-first order ``(x, y, z, w)``."""

    x: float
    y: float
    z: float
    w: float

    @classmethod
    def identity(cls) -> "Quat":
        """Return the identity rotation."""
        return cls(0.0, 0.0, 0.0, 1.0)

    @classmethod
    def from_axis_angle(cls, axis: Sequence[float], angle_deg: float) -> "Quat":
        """Build a right-hand rotation about a nonzero axis."""
        half = math.radians(angle_deg) * 0.5
        return cls(*_scale(_unit(axis), math.sin(half)), math.cos(half))

    @classmethod
    def from_euler_zyx_deg(cls, rotation_deg: Sequence[float]) -> "Quat":
        """Build a rotation from ``(rx, ry, rz)`` in degrees."""
        rx, ry, rz = _vec(rotation_deg)
        return cls.from_axis_angle(_Z, rz).mul(cls.from_axis_angle(_Y, ry)).mul(
            cls.from_axis_angle(_X, rx)
        ).normalize()

    @classmethod
    def from_matrix3(cls, rows: Sequence[Sequence[float]]) -> "Quat":
        """Convert a proper orthonormal, row-major 3×3 rotation matrix."""
        a, b, c = map(_vec, rows)
        if not _is_rotation((a, b, c), _RIGID_TOL):
            raise ValueError("expected a proper orthonormal rotation matrix")
        trace = a[0] + b[1] + c[2]
        # Divide by the largest component to stay stable near half turns.
        if trace > 0.0:
            s = 2.0 * math.sqrt(1.0 + trace)
            q = cls((c[1] - b[2]) / s, (a[2] - c[0]) / s, (b[0] - a[1]) / s, s / 4.0)
        elif a[0] >= max(b[1], c[2]):
            s = 2.0 * math.sqrt(1.0 + a[0] - b[1] - c[2])
            q = cls(s / 4.0, (a[1] + b[0]) / s, (a[2] + c[0]) / s, (c[1] - b[2]) / s)
        elif b[1] >= c[2]:
            s = 2.0 * math.sqrt(1.0 + b[1] - a[0] - c[2])
            q = cls((a[1] + b[0]) / s, s / 4.0, (b[2] + c[1]) / s, (a[2] - c[0]) / s)
        else:
            s = 2.0 * math.sqrt(1.0 + c[2] - a[0] - b[1])
            q = cls((a[2] + c[0]) / s, (b[2] + c[1]) / s, s / 4.0, (b[0] - a[1]) / s)
        return q.normalize()

    @classmethod
    def from_rotation_arc(cls, v_from: Sequence[float], v_to: Sequence[float]) -> "Quat":
        """Return the shortest rotation between two nonzero directions."""
        a, b = _unit(v_from), _unit(v_to)
        axis = _cross(a, b)
        sine, cosine = math.hypot(*axis), _dot(a, b)
        if sine == 0.0:
            if cosine >= 0.0:
                return cls.identity()
            return cls(*_unit(_cross(a, _least_aligned_axis(a))), 0.0)
        half = 0.5 * math.atan2(sine, cosine)
        return cls(*_scale(_unit(axis), math.sin(half)), math.cos(half))

    def _components(self) -> Row4:
        return self.x, self.y, self.z, self.w

    def _scaled(self) -> tuple[Row4, float]:
        components = self._components()
        largest = max(map(abs, components))
        if largest == 0.0 or not all(map(math.isfinite, components)):
            raise ValueError("expected a finite, nonzero quaternion")
        return cast(Row4, tuple(v / largest for v in components)), largest

    def norm(self) -> float:
        """Return the Euclidean norm of the four components."""
        return math.hypot(*self._components())

    def normalize(self) -> "Quat":
        """Return a unit quaternion, raising ValueError for zero or nonfinite input."""
        scaled, _ = self._scaled()
        length = math.hypot(*scaled)
        return Quat(*(v / length for v in scaled))

    def conjugate(self) -> "Quat":
        """Negate the vector part."""
        return Quat(-self.x, -self.y, -self.z, self.w)

    def inverse(self) -> "Quat":
        """Return the multiplicative inverse of a nonzero quaternion."""
        (x, y, z, w), largest = self._scaled()
        norm_sq = x * x + y * y + z * z + w * w
        return Quat(-x / norm_sq / largest, -y / norm_sq / largest,
                    -z / norm_sq / largest, w / norm_sq / largest)

    def mul(self, other: "Quat") -> "Quat":
        """Return the Hamilton product, applying ``other`` first for rotations."""
        a, b = (self.x, self.y, self.z), (other.x, other.y, other.z)
        vector = _add(_add(_scale(a, other.w), _scale(b, self.w)), _cross(a, b))
        return Quat(*vector, self.w * other.w - _dot(a, b))

    def rotate_vec(self, vector: Sequence[float]) -> Vec3:
        """Rotate a vector while preserving its length."""
        return _apply(self.to_matrix3(), _vec(vector))

    def slerp(self, other: "Quat", t: float) -> "Quat":
        """Interpolate unit rotations along the shorter arc (``t=0`` to ``t=1``)."""
        a, b = self.normalize()._components(), other.normalize()._components()
        cosine = sum(x * y for x, y in zip(a, b))
        if cosine < 0.0:
            b = (-b[0], -b[1], -b[2], -b[3])
            cosine = -cosine
        if cosine > 0.9995:
            return Quat(*(x + t * (y - x) for x, y in zip(a, b))).normalize()
        angle = math.acos(cosine)
        sin_angle = math.sin(angle)
        start = math.sin((1.0 - t) * angle) / sin_angle
        end = math.sin(t * angle) / sin_angle
        return Quat(*(start * x + end * y for x, y in zip(a, b))).normalize()

    def to_matrix3(self) -> Matrix3:
        """Convert to a row-major rotation matrix, normalizing first."""
        x, y, z, w = self.normalize()._components()
        return (
            (1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)),
            (2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)),
            (2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)),
        )

    def to_axis_angle(self) -> tuple[Vec3, float]:
        """Return a unit axis and angle in [0, 180] degrees, using +X for zero."""
        x, y, z, w = self.normalize()._components()
        axis = (x, y, z) if w >= 0.0 else (-x, -y, -z)
        sine = math.hypot(*axis)
        if sine == 0.0:
            return _X, 0.0
        return _unit(axis), math.degrees(2.0 * math.atan2(sine, abs(w)))

    def to_euler_zyx_deg(self) -> Vec3:
        """Return ``(rx, ry, rz)`` in degrees, using zero roll at gimbal lock."""
        return _euler_from_rotation(self.to_matrix3())


def _inverse_rows(rows: Sequence[Sequence[float]]) -> list[list[float]] | None:
    """Invert a square matrix by Gauss–Jordan elimination with partial pivoting."""
    size = len(rows)
    work = [list(row) + [float(i == j) for j in range(size)] for i, row in enumerate(rows)]
    for col in range(size):
        pivot = max(range(col, size), key=lambda i: abs(work[i][col]))
        divisor = work[pivot][col]
        if divisor == 0.0:
            return None
        work[col], work[pivot] = work[pivot], work[col]
        work[col] = [value / divisor for value in work[col]]
        for i, row in enumerate(work):
            if i != col and row[col] != 0.0:
                work[i] = [value - row[col] * base for value, base in zip(row, work[col])]
    result = [row[size:] for row in work]
    if not all(math.isfinite(value) for row in result for value in row):
        return None
    # Roundoff can create a nonzero pivot for dependent rows. Check the
    # candidate before using it, while allowing small, well-resolved pivots.
    for left, right in ((rows, result), (result, rows)):
        columns = tuple(zip(*right))
        for i, row in enumerate(left):
            for j, col in enumerate(columns):
                product = sum(a * b for a, b in zip(row, col))
                if not math.isclose(product, float(i == j), rel_tol=0.0, abs_tol=1e-7):
                    return None
    return result


@dataclass(frozen=True, init=False)
class Mat4:
    """Immutable 4×4 matrix with row-major storage and last-column translation."""

    rows: Matrix4

    def __init__(self, rows: Sequence[Sequence[float]]) -> None:
        """Copy four rows of four finite values."""
        if len(rows) != 4 or any(len(row) != 4 for row in rows):
            raise ValueError("expected four rows of four values")
        values = tuple(tuple(map(float, row)) for row in rows)
        if not all(math.isfinite(value) for row in values for value in row):
            raise ValueError("matrix components must be finite")
        object.__setattr__(self, "rows", cast(Matrix4, values))

    @classmethod
    def _affine(cls, linear: Matrix3, translation: Vec3 = _ZERO) -> "Mat4":
        return cls([(*row, t) for row, t in zip(linear, translation)] + [_AFFINE_ROW])

    def _linear(self) -> Matrix3:
        a, b, c, _ = self.rows
        return a[:3], b[:3], c[:3]

    @classmethod
    def identity(cls) -> "Mat4":
        """Return the identity transform."""
        return cls._affine(_AXES)

    @classmethod
    def from_rows(cls, rows: Sequence[Sequence[float]]) -> "Mat4":
        """Construct a matrix from four rows."""
        return cls(rows)

    @classmethod
    def from_translation(cls, translation_mm: Sequence[float]) -> "Mat4":
        """Build a translation by the given millimetre offset."""
        return cls._affine(_AXES, _vec(translation_mm))

    @classmethod
    def from_scale(cls, scale: float | Sequence[float]) -> "Mat4":
        """Build a uniform or per-axis scale about the origin."""
        x, y, z = (float(scale),) * 3 if isinstance(scale, (int, float)) else _vec(scale)
        return cls._affine(((x, 0.0, 0.0), (0.0, y, 0.0), (0.0, 0.0, z)))

    @classmethod
    def from_axis_angle(cls, axis: Sequence[float], angle_deg: float) -> "Mat4":
        """Build a rotation about an axis through the origin."""
        return cls.from_quat(Quat.from_axis_angle(axis, angle_deg))

    @classmethod
    def from_axis_angle_about(
        cls, axis: Sequence[float], angle_deg: float, origin: Sequence[float]
    ) -> "Mat4":
        """Build a rotation about the line through ``origin`` along ``axis``."""
        position = _vec(origin)
        linear = Quat.from_axis_angle(axis, angle_deg).to_matrix3()
        return cls._affine(linear, _sub(position, _apply(linear, position)))

    @classmethod
    def from_euler_zyx_deg(cls, rotation_deg: Sequence[float]) -> "Mat4":
        """Build a rotation from ``(rx, ry, rz)`` in degrees."""
        return cls.from_quat(Quat.from_euler_zyx_deg(rotation_deg))

    @classmethod
    def from_pose(cls, translation_mm: Sequence[float], rotation_deg: Sequence[float]) -> "Mat4":
        """Build a transform that rotates by Euler angles, then translates."""
        return cls.from_quat(Quat.from_euler_zyx_deg(rotation_deg), translation_mm)

    @classmethod
    def from_quat(cls, rotation: Quat, translation_mm: Sequence[float] = _ZERO) -> "Mat4":
        """Build a quaternion rotation followed by an optional translation."""
        return cls._affine(rotation.to_matrix3(), _vec(translation_mm))

    @classmethod
    def from_trs(
        cls, translation_mm: Sequence[float], rotation: Quat, scale: float | Sequence[float]
    ) -> "Mat4":
        """Apply local scale, quaternion rotation, then world translation."""
        return cls.from_quat(rotation, translation_mm).mul(cls.from_scale(scale))

    @classmethod
    def from_reflection(cls, origin: Sequence[float], normal: Sequence[float]) -> "Mat4":
        """Build a reflection through the plane defined by a point and a normal."""
        n = _unit(normal)
        linear = tuple(_sub(axis, _scale(n, 2.0 * component)) for axis, component in zip(_AXES, n))
        return cls._affine(cast(Matrix3, linear), _scale(n, 2.0 * _dot(n, _vec(origin))))

    def mul(self, other: "Mat4") -> "Mat4":
        """Multiply matrices, applying ``other`` before ``self``."""
        columns = tuple(zip(*other.rows))
        return Mat4([[sum(a * b for a, b in zip(row, col)) for col in columns] for row in self.rows])

    def transform_point(self, point: Sequence[float]) -> Vec3:
        """Transform a point with translation and divide by homogeneous w if needed."""
        p = _vec(point)
        w = _dot(self.rows[3], p) + self.rows[3][3]
        if w == 0.0:
            raise ValueError("point maps to infinity")
        x, y, z = _add(_apply(self._linear(), p), self.translation())
        return x / w, y / w, z / w

    def transform_vector(self, vector: Sequence[float]) -> Vec3:
        """Apply the linear block to a vector, preserving the effect of scale."""
        return _apply(self._linear(), _vec(vector))

    def transform_dir(self, direction: Sequence[float]) -> Vec3:
        """Apply the linear block and normalize with the Rust CAD length floor of 1e-12."""
        result = self.transform_vector(direction)
        return _scale(result, 1.0 / max(math.hypot(*result), _EPS))

    def transform_normal(self, normal: Sequence[float]) -> Vec3:
        """Apply the inverse transpose of the linear block and return a unit normal."""
        inverse = _inverse_rows(self._linear())
        if inverse is None:
            raise ValueError("cannot transform a normal with a singular linear block")
        rows = cast(Matrix3, tuple(map(_vec, inverse)))
        return _unit(_apply(_transpose(rows), _unit(normal)))

    def translation(self) -> Vec3:
        """Return the translation entries in the last column."""
        return self.rows[0][3], self.rows[1][3], self.rows[2][3]

    def linear_determinant(self) -> float:
        """Return the determinant of the upper-left 3×3 block."""
        a, b, c = self._linear()
        return _dot(a, _cross(b, c))

    def is_rigid(self, tol: float = _RIGID_TOL) -> bool:
        """Check for an affine transform with an orthonormal, proper rotation."""
        return (
            all(abs(a - b) <= tol for a, b in zip(self.rows[3], _AFFINE_ROW))
            and _is_rotation(self._linear(), tol)
        )

    def inverse_rigid(self) -> "Mat4":
        """Invert a proper rigid transform, raising ValueError for other matrices."""
        if not self.is_rigid():
            raise ValueError("expected a proper rigid transform")
        inverse = _transpose(self._linear())
        return self._affine(inverse, _scale(_apply(inverse, self.translation()), -1.0))

    def try_inverse(self) -> "Mat4 | None":
        """Return the inverse, or None if the matrix has no numerically usable inverse."""
        if self.rows[3] == _AFFINE_ROW:
            rows = _inverse_rows(self._linear())
            if rows is None:
                return None
            inverse = cast(Matrix3, tuple(map(_vec, rows)))
            translation = _scale(_apply(inverse, self.translation()), -1.0)
            return self._affine(inverse, translation) if all(map(math.isfinite, translation)) else None
        rows = _inverse_rows(self.rows)
        return None if rows is None else Mat4(rows)

    def to_rows(self) -> list[list[float]]:
        """Return a fresh list of rows for JSON serialization."""
        return [list(row) for row in self.rows]

    def to_matrix_transform_spec(self) -> dict[str, str | list[list[float]]]:
        """Return the CAD builder's matrix transform definition."""
        return {"mode": "matrix", "matrix": self.to_rows()}


@dataclass(frozen=True)
class CoordFrame3D:
    """A right-handed orthonormal basis and its origin in world coordinates."""

    origin: Vec3
    x_axis: Vec3
    y_axis: Vec3
    z_axis: Vec3

    def __post_init__(self) -> None:
        axes = (_vec(self.x_axis), _vec(self.y_axis), _vec(self.z_axis))
        if not _is_rotation(axes, _RIGID_TOL):
            raise ValueError("frame axes must form a right-handed orthonormal basis")
        object.__setattr__(self, "origin", _vec(self.origin))
        object.__setattr__(self, "x_axis", axes[0])
        object.__setattr__(self, "y_axis", axes[1])
        object.__setattr__(self, "z_axis", axes[2])

    @classmethod
    def world(cls) -> "CoordFrame3D":
        """Return the canonical frame at the world origin."""
        return cls(_ZERO, *_AXES)

    @classmethod
    def from_origin_normal(cls, origin: Sequence[float], normal: Sequence[float]) -> "CoordFrame3D":
        """Use the normal as +Z and project the least-aligned world axis onto its plane."""
        z = _unit(normal)
        return cls.from_origin_z_x(origin, z, _least_aligned_axis(z))

    @classmethod
    def from_origin_z_x(
        cls, origin: Sequence[float], z_axis: Sequence[float], x_axis: Sequence[float]
    ) -> "CoordFrame3D":
        """Align +Z to its supplied direction and use the perpendicular component of +X."""
        z = _unit(z_axis)
        y = _unit_cross(z, x_axis)
        return cls(_vec(origin), _cross(y, z), y, z)

    @classmethod
    def from_origin_x_y(
        cls, origin: Sequence[float], x_axis: Sequence[float], y_axis: Sequence[float]
    ) -> "CoordFrame3D":
        """Align +X to its supplied direction and use the perpendicular component of +Y."""
        x = _unit(x_axis)
        z = _unit_cross(x, y_axis)
        return cls(_vec(origin), x, _cross(z, x), z)

    @classmethod
    def from_three_points(
        cls, origin: Sequence[float], point_on_x: Sequence[float], point_in_xy: Sequence[float]
    ) -> "CoordFrame3D":
        """Use the first point as origin, the second for +X, and the third for the +Y side."""
        o = _vec(origin)
        return cls.from_origin_x_y(o, _sub(_vec(point_on_x), o), _sub(_vec(point_in_xy), o))

    @classmethod
    def from_pose(cls, translation_mm: Sequence[float], rotation_deg: Sequence[float]) -> "CoordFrame3D":
        """Build a frame from a world position and ZYX Euler angles."""
        return cls.from_mat4(Mat4.from_pose(translation_mm, rotation_deg))

    @classmethod
    def from_mat4(cls, matrix: Mat4) -> "CoordFrame3D":
        """Extract a frame from a proper rigid local-to-world transform."""
        if not matrix.is_rigid():
            raise ValueError("expected a proper rigid transform")
        return cls(matrix.translation(), *_transpose(matrix._linear()))

    def to_world_matrix(self) -> Mat4:
        """Return the matrix that maps local coordinates into world coordinates."""
        return Mat4._affine(_transpose((self.x_axis, self.y_axis, self.z_axis)), self.origin)

    def from_world_matrix(self) -> Mat4:
        """Return the matrix that maps world coordinates into local coordinates."""
        inverse = (self.x_axis, self.y_axis, self.z_axis)
        return Mat4._affine(inverse, _scale(_apply(inverse, self.origin), -1.0))

    def local_to_world_point(self, point: Sequence[float]) -> Vec3:
        """Convert a local point into a world point."""
        return _add(self.origin, self.local_to_world_dir(point))

    def world_to_local_point(self, point: Sequence[float]) -> Vec3:
        """Convert a world point into a local point."""
        return self.world_to_local_dir(_sub(_vec(point), self.origin))

    def local_to_world_dir(self, direction: Sequence[float]) -> Vec3:
        """Rotate a local direction into world coordinates and preserve its length."""
        return _apply(_transpose((self.x_axis, self.y_axis, self.z_axis)), _vec(direction))

    def world_to_local_dir(self, direction: Sequence[float]) -> Vec3:
        """Rotate a world direction into local coordinates and preserve its length."""
        return _apply((self.x_axis, self.y_axis, self.z_axis), _vec(direction))

    def compose(self, local_child: "CoordFrame3D") -> "CoordFrame3D":
        """Place a frame expressed in this frame's local coordinates into world space."""
        return self.from_mat4(self.to_world_matrix().mul(local_child.to_world_matrix()))

    def relative_to(self, reference: "CoordFrame3D") -> "CoordFrame3D":
        """Express this frame's origin and axes in the reference frame."""
        return self.from_mat4(reference.from_world_matrix().mul(self.to_world_matrix()))

    def transform_to(self, target: "CoordFrame3D") -> Mat4:
        """Map coordinates from this frame into the target frame for the same world point."""
        return target.from_world_matrix().mul(self.to_world_matrix())

    def offset_local(self, offset_mm: Sequence[float]) -> "CoordFrame3D":
        """Move the origin by a displacement expressed in local coordinates."""
        return CoordFrame3D(self.local_to_world_point(offset_mm), self.x_axis, self.y_axis, self.z_axis)

    def rotate_local_axis(self, axis: Sequence[float], angle_deg: float) -> "CoordFrame3D":
        """Rotate about a local axis through this frame's origin."""
        return self.from_mat4(self.to_world_matrix().mul(Mat4.from_axis_angle(axis, angle_deg)))

    def rotate_local_euler_deg(self, rotation_deg: Sequence[float]) -> "CoordFrame3D":
        """Apply a ZYX Euler rotation about this frame's local axes and origin."""
        return self.from_mat4(self.to_world_matrix().mul(Mat4.from_euler_zyx_deg(rotation_deg)))

    def to_euler_zyx_deg(self) -> Vec3:
        """Return the frame's world orientation as ZYX Euler angles in degrees."""
        return _euler_from_rotation(_transpose((self.x_axis, self.y_axis, self.z_axis)))

    def to_quat(self) -> Quat:
        """Return the frame's local-to-world rotation as a unit quaternion."""
        return Quat.from_matrix3(_transpose((self.x_axis, self.y_axis, self.z_axis)))

    def to_custom_plane_dict(self) -> dict[str, str | list[float]]:
        """Return a CAD custom plane definition for the frame's XY plane."""
        return {"kind": "custom", "origin_mm": list(self.origin),
                "normal": list(self.z_axis), "x_axis": list(self.x_axis)}

    def to_datum_frame_definition(self) -> dict[str, str | list[float]]:
        """Return the CAD datum definition using origin, normal, and +X."""
        return {"mode": "origin_normal_x", "origin_mm": list(self.origin),
                "normal": list(self.z_axis), "x_axis": list(self.x_axis)}

    def to_pose_definition(self) -> dict[str, str | list[float]]:
        """Return an equivalent CAD datum definition using a pose."""
        return {"mode": "pose", "translation_mm": list(self.origin),
                "rotation_deg": list(self.to_euler_zyx_deg())}


@dataclass(frozen=True)
class LineClosestPoints:
    """Closest points on lines A and B, with signed parameters and distance in mm."""

    point_a: Vec3
    point_b: Vec3
    param_a: float
    param_b: float
    distance: float
    parallel: bool


@dataclass(frozen=True)
class Line3D:
    """An infinite line with a unit direction and a millimetre parameter."""

    origin: Vec3
    direction: Vec3

    def __post_init__(self) -> None:
        object.__setattr__(self, "origin", _vec(self.origin))
        object.__setattr__(self, "direction", _unit(self.direction, "expected a nonzero line direction"))

    @classmethod
    def from_origin_dir(cls, origin: Sequence[float], direction: Sequence[float]) -> "Line3D":
        """Build a line through an origin with a nonzero direction."""
        return cls(_vec(origin), _vec(direction))

    @classmethod
    def from_two_points(cls, point_a: Sequence[float], point_b: Sequence[float]) -> "Line3D":
        """Build a line from the first point toward the second distinct point."""
        a = _vec(point_a)
        return cls(a, _sub(_vec(point_b), a))

    def point_at(self, param: float) -> Vec3:
        """Return the point a signed distance ``param`` from the origin."""
        return _add(self.origin, _scale(self.direction, param))

    def project_point(self, point: Sequence[float]) -> Vec3:
        """Orthogonally project a point onto this infinite line."""
        return self.point_at(_dot(_sub(_vec(point), self.origin), self.direction))

    def distance_to_point(self, point: Sequence[float]) -> float:
        """Return the perpendicular distance from the point to the line in mm."""
        return math.hypot(*_cross(_sub(_vec(point), self.origin), self.direction))

    def closest_points_between_lines(self, other: "Line3D") -> LineClosestPoints:
        """Find closest points, using this line's origin for parallel lines."""
        a, b = self.direction, other.direction
        delta = _sub(other.origin, self.origin)
        cross = _cross(a, b)
        sine = math.hypot(*cross)
        parallel = sine <= _EPS
        if parallel:
            param_a, param_b = 0.0, -_dot(delta, b)
            distance = math.hypot(*_cross(delta, b))
        else:
            normal = _scale(cross, 1.0 / sine)
            param_a = _dot(_cross(delta, b), normal) / sine
            param_b = _dot(_cross(delta, a), normal) / sine
            distance = abs(_dot(delta, normal))
        return LineClosestPoints(
            self.point_at(param_a), other.point_at(param_b), param_a, param_b, distance, parallel
        )


@dataclass(frozen=True)
class Plane3D:
    """An infinite plane represented by a point and an oriented unit normal."""

    origin: Vec3
    normal: Vec3

    def __post_init__(self) -> None:
        object.__setattr__(self, "origin", _vec(self.origin))
        object.__setattr__(self, "normal", _unit(self.normal, "expected a nonzero plane normal"))

    @classmethod
    def from_origin_normal(cls, origin: Sequence[float], normal: Sequence[float]) -> "Plane3D":
        """Build a plane through an origin perpendicular to the given normal."""
        return cls(_vec(origin), _vec(normal))

    @classmethod
    def from_three_points(
        cls, point_a: Sequence[float], point_b: Sequence[float], point_c: Sequence[float]
    ) -> "Plane3D":
        """Build a plane with normal oriented by the cross product of AB and AC."""
        a = _vec(point_a)
        return cls(a, _unit_cross(_sub(_vec(point_b), a), _sub(_vec(point_c), a)))

    def signed_distance(self, point: Sequence[float]) -> float:
        """Return the displacement along the normal from the plane, in mm."""
        return _dot(_sub(_vec(point), self.origin), self.normal)

    def project_point(self, point: Sequence[float]) -> Vec3:
        """Return the orthogonal projection onto the plane."""
        p = _vec(point)
        return _sub(p, _scale(self.normal, self.signed_distance(p)))

    def reflect_point(self, point: Sequence[float]) -> Vec3:
        """Reflect a point across the plane."""
        p = _vec(point)
        return _sub(p, _scale(self.normal, 2.0 * self.signed_distance(p)))

    def reflection_matrix(self) -> Mat4:
        """Return the affine reflection across this plane."""
        return Mat4.from_reflection(self.origin, self.normal)

    def intersect_line(self, line: Line3D) -> Vec3 | None:
        """Return the unique intersection point, or None for parallel or contained lines."""
        divisor = _dot(self.normal, line.direction)
        if abs(divisor) <= _EPS:
            return None
        return line.point_at(-self.signed_distance(line.origin) / divisor)

    def intersect_plane(self, other: "Plane3D") -> Line3D | None:
        """Return the unique intersection line, or None for parallel or coincident planes."""
        cross = _cross(self.normal, other.normal)
        sine = math.hypot(*cross)
        if sine <= _EPS:
            return None
        direction = _scale(cross, 1.0 / sine)
        # Start at this plane's origin and move within it toward the other plane.
        transverse = _cross(direction, self.normal)
        point = _add(self.origin, _scale(transverse, -other.signed_distance(self.origin) / sine))
        return Line3D(point, direction)


@dataclass(frozen=True)
class RigidFitResult:
    """A fitted source-to-destination transform and RMS residual in millimetres."""

    transform: Mat4
    rotation: Quat
    translation: Vec3
    rms_error_mm: float


def _center_points(points: Sequence[Sequence[float]]) -> tuple[Vec3, Matrix3, list[Vec3]]:
    origin = _vec(points[0])
    offsets = [_sub(_vec(point), origin) for point in points]
    count = len(points)
    mean = cast(Vec3, tuple(math.fsum(row[i] / count for row in offsets) for i in range(3)))
    centered = [_sub(offset, mean) for offset in offsets]
    largest = max(abs(value) for row in centered for value in row)
    if largest == 0.0:
        raise ValueError("each point set must contain non-collinear points")
    scaled = [(x / largest, y / largest, z / largest) for x, y, z in centered]
    x_axis = _unit(max(scaled, key=lambda point: math.hypot(*point)))
    cross = max((_cross(x_axis, point) for point in scaled), key=lambda v: math.hypot(*v))
    if math.hypot(*cross) <= _EPS:
        raise ValueError("each point set must contain non-collinear points")
    # Express narrow clouds in their own basis before multiplying coordinates.
    # This keeps their small transverse products out of the dominant entries.
    y_axis = _unit(_cross(cross, x_axis))
    basis = (x_axis, y_axis, _cross(x_axis, y_axis))
    return _add(origin, mean), basis, [_apply(basis, point) for point in scaled]


def _jacobi_columns(covariance: Matrix3) -> tuple[list[Vec3], list[Vec3]]:
    """Diagonalize CᵀC by Jacobi rotations, updating C's columns directly."""
    columns = list(_transpose(covariance))
    right = list(_AXES)
    for _ in range(32):
        changed = False
        for i, j in ((0, 1), (0, 2), (1, 2)):
            a, b = columns[i], columns[j]
            aa, bb, ab = _dot(a, a), _dot(b, b), _dot(a, b)
            if abs(ab) <= 1e-15 * math.sqrt(aa) * math.sqrt(bb):
                continue
            delta = (bb - aa) * 0.5
            tangent = ab / (delta + math.copysign(math.hypot(delta, ab), delta))
            cosine = 1.0 / math.hypot(1.0, tangent)
            sine = tangent * cosine
            for basis in (columns, right):
                a, b = basis[i], basis[j]
                basis[i] = _sub(_scale(a, cosine), _scale(b, sine))
                basis[j] = _add(_scale(a, sine), _scale(b, cosine))
            changed = True
        if not changed:
            break
    order = sorted(range(3), key=lambda i: math.hypot(*columns[i]), reverse=True)
    return [columns[i] for i in order], [right[i] for i in order]


def align_point_sets_rigid(
    src: Sequence[Sequence[float]], dst: Sequence[Sequence[float]]
) -> RigidFitResult:
    """Least-squares fit a proper rotation and translation to paired 3D points.

    Each set must have at least three non-collinear points and the counts must
    match. The Kabsch fit uses a Jacobi eigendecomposition of the covariance
    Gram matrix. Rebuilding the last singular axes by cross products enforces
    determinant +1, sacrificing only the least singular direction if needed.
    """
    count = len(src)
    if count != len(dst) or count < 3:
        raise ValueError("expected at least three point pairs with matching counts")
    src_center, src_basis, source = _center_points(src)
    dst_center, dst_basis, target = _center_points(dst)
    covariance = cast(Matrix3, tuple(
        tuple(math.fsum(b[i] * a[j] for a, b in zip(source, target)) / count for j in range(3))
        for i in range(3)
    ))
    left, right = _jacobi_columns(covariance)
    src_to_world, dst_to_world = _transpose(src_basis), _transpose(dst_basis)
    # No rotation is preferred at rank zero. At rank one only one axis is constrained.
    if math.hypot(*left[0]) == 0.0:
        rotation = Quat.identity()
    elif math.hypot(*left[1]) == 0.0:
        rotation = Quat.from_rotation_arc(_apply(src_to_world, right[0]), _apply(dst_to_world, left[0]))
    else:
        u = CoordFrame3D.from_origin_x_y(
            _ZERO, _apply(dst_to_world, _unit(left[0])), _apply(dst_to_world, _unit(left[1]))
        )
        v = CoordFrame3D.from_origin_x_y(
            _ZERO, _apply(src_to_world, right[0]), _apply(src_to_world, right[1])
        )
        rotation = Quat.from_matrix3(u.to_world_matrix().mul(v.from_world_matrix())._linear())
    translation = _sub(dst_center, rotation.rotate_vec(src_center))
    transform = Mat4.from_quat(rotation, translation)
    root_count = math.sqrt(count)
    rms = math.hypot(*(math.dist(transform.transform_point(a), b) / root_count for a, b in zip(src, dst)))
    return RigidFitResult(transform, rotation, translation, rms)
