use cad_hir::{DimType, IrExpr};
use cad_ir::{AngleUnit, BuiltinFunc, IrType, IrValue, LengthUnit, Mat3, Quantity};
use cad_syntax::{BinaryOp, Span, UnaryOp};

use super::{Lowering, Result, at};
use crate::model::{self, SuffixParse};

impl Lowering {
    pub(super) fn value(&mut self, expr: &IrExpr, name: Option<&str>) -> Result<IrValue> {
        let span = expr.span();
        match expr {
            IrExpr::Quantity {
                canonical_value,
                ty,
                ..
            } => number(*canonical_value, ty, span),
            IrExpr::Str { value, .. } => Ok(IrValue::String(value.clone())),
            IrExpr::Bool { value, .. } => Ok(IrValue::Bool(*value)),
            IrExpr::Var { name, .. } => {
                if let Some(value) = self.bindings.get(name).cloned().or_else(|| builtin(name)) {
                    Ok(value)
                } else if self.parts.contains_key(name) {
                    self.instantiate_part(name, &std::collections::HashMap::new(), span)
                } else {
                    Err(at(span, format!("unsupported DSL reference `{name}`")))
                }
            }
            IrExpr::ConstDir { name, .. } => {
                Ok(builtin(name).unwrap_or_else(|| IrValue::String(name.clone())))
            }
            IrExpr::Array { elements, .. } => elements
                .iter()
                .map(|e| self.value(e, None))
                .collect::<Result<Vec<_>>>()
                .map(IrValue::List),
            IrExpr::Unary {
                op, operand, ty, ..
            } => {
                let operand = self.value(operand, None)?;
                if *op == UnaryOp::Plus {
                    return Ok(operand);
                }
                let literal = self.nominal(&operand);
                let value = match (op, literal) {
                    (UnaryOp::Minus, IrValue::Vec3(v)) => IrValue::Vec3(v.map(|x| -x)),
                    (UnaryOp::Minus, _) if *ty == DimType::Unknown => {
                        numeric_like(-as_number(literal, span)?, literal, span)?
                    }
                    (UnaryOp::Minus, _) => number(-as_number(literal, span)?, ty, span)?,
                    (UnaryOp::Not, IrValue::Bool(value)) => IrValue::Bool(!value),
                    _ => return Err(at(span, "invalid DSL unary operand")),
                };
                let symbol = if *op == UnaryOp::Minus { "-" } else { "!" };
                let formula = self
                    .parameter(&operand)
                    .map(|parameter| format!("{symbol}({})", parameter_symbol(&parameter.name.0)));
                Ok(self.computed(name, value, formula))
            }
            IrExpr::Binary {
                op,
                left,
                right,
                ty,
                ..
            } => {
                let left = self.value(left, None)?;
                let right = self.value(right, None)?;
                let value = binary(*op, self.nominal(&left), self.nominal(&right), ty, span)?;
                let formula = (self.parameter(&left).is_some() || self.parameter(&right).is_some())
                    .then(|| {
                        Ok(format!(
                            "({} {} {})",
                            self.formula_atom(&left, span)?,
                            binary_symbol(*op),
                            self.formula_atom(&right, span)?
                        ))
                    })
                    .transpose()?;
                Ok(self.computed(name, value, formula))
            }
            IrExpr::Pipe { left, right, .. } => {
                let piped = self.value(left, None)?;
                match right.as_ref() {
                    IrExpr::Call {
                        callee, args, span, ..
                    } => self.call(callee, args, Some(piped), name, *span),
                    IrExpr::MethodCall {
                        method, args, span, ..
                    } => self.call(method, args, Some(piped), name, *span),
                    _ => Err(at(right.span(), "expected an operation after `|>`")),
                }
            }
            IrExpr::Call { callee, args, .. } => {
                if let Some(func) = BuiltinFunc::parse(callee) {
                    self.math_builtin(func, args, name, span)
                } else {
                    self.call(callee, args, None, name, span)
                }
            }
            IrExpr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let receiver = self.value(receiver, None)?;
                self.call(method, args, Some(receiver), name, span)
            }
            IrExpr::Sketch { args, stmts, .. } => self.sketch(args, stmts, name, span),
            IrExpr::FieldAccess { field, .. } => {
                Err(at(span, format!("unsupported DSL field access `{field}`")))
            }
        }
    }

    pub(super) fn nominal<'a>(&'a self, value: &'a IrValue) -> &'a IrValue {
        self.parameter(value)
            .map_or(value, |parameter| &parameter.value)
    }

    pub(super) fn feature_text(&self, value: &IrValue) -> Option<String> {
        match self.nominal(value) {
            IrValue::String(text) => Some(text.clone()),
            _ => None,
        }
    }

    pub(super) fn feature_scalar(&self, value: &IrValue) -> Option<f64> {
        match self.nominal(value) {
            IrValue::Scalar(value) => Some(*value),
            IrValue::Int(value) => Some(*value as f64),
            _ => None,
        }
    }

    pub(super) fn feature_bool(&self, value: &IrValue) -> Option<bool> {
        match self.nominal(value) {
            IrValue::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub(super) fn curve_sample_count(&self, value: &IrValue) -> Option<u32> {
        whole_u32(self.nominal(value))
    }

    pub(super) fn parameter_default(
        &mut self,
        expr: &IrExpr,
        ty: IrType,
    ) -> Result<(IrValue, Option<String>)> {
        let reference = self.value(expr, None)?;
        let formula = self
            .parameter(&reference)
            .map(|parameter| parameter_symbol(&parameter.name.0));
        let value = self.nominal(&reference);
        let value = match (ty, value) {
            (IrType::Int, IrValue::Scalar(x)) => integer(*x, expr.span())?,
            (IrType::Scalar, IrValue::Int(x)) => IrValue::Scalar(*x as f64),
            _ if literal_type(value) == Some(ty) => value.clone(),
            _ => {
                return Err(at(
                    expr.span(),
                    format!("expected a {ty:?} parameter default"),
                ));
            }
        };
        Ok((value, formula))
    }

    pub(super) fn vector(&mut self, value: IrValue, ty: IrType, span: Span) -> Result<IrValue> {
        let IrValue::List(items) = value else {
            return Ok(value);
        };
        let [x, y, z]: &[IrValue; 3] = items
            .as_slice()
            .try_into()
            .map_err(|_| at(span, "expected three vector components"))?;
        let mut v = [0.0; 3];
        for (coord, item) in v.iter_mut().zip([x, y, z]) {
            let literal = self.nominal(item);
            let expected = if ty == IrType::Vec3Length {
                IrType::Length
            } else {
                IrType::Scalar
            };
            if literal_type(literal) != Some(expected)
                && !(expected == IrType::Scalar && matches!(literal, IrValue::Int(_)))
            {
                return Err(at(span, format!("expected {expected:?} vector components")));
            }
            *coord = as_number(literal, span)?;
        }
        let literal = IrValue::Vec3(v);
        if items.iter().all(|item| self.parameter(item).is_none()) {
            return Ok(literal);
        }
        let formula = format!(
            "[{}, {}, {}]",
            self.formula_atom(x, span)?,
            self.formula_atom(y, span)?,
            self.formula_atom(z, span)?
        );
        let id = self.generated_id();
        Ok(self.add_parameter(id, ty, literal, Some(formula)))
    }

    pub(super) fn angle_vector(&mut self, value: IrValue, span: Span) -> Result<IrValue> {
        let IrValue::List(items) = value else {
            return Ok(value);
        };
        let [x, y, z]: &[IrValue; 3] = items
            .as_slice()
            .try_into()
            .map_err(|_| at(span, "expected three rotation components"))?;
        let mut v = [0.0; 3];
        for (coord, item) in v.iter_mut().zip([x, y, z]) {
            let literal = self.nominal(item);
            if !matches!(
                literal_type(literal),
                Some(IrType::Angle | IrType::Scalar | IrType::Int)
            ) {
                return Err(at(span, "expected Angle vector components"));
            }
            *coord = as_number(literal, span)?;
        }
        let literal = IrValue::Vec3(v);
        if items.iter().all(|item| self.parameter(item).is_none()) {
            return Ok(literal);
        }
        let formula = format!(
            "[{}, {}, {}]",
            self.formula_atom(x, span)?,
            self.formula_atom(y, span)?,
            self.formula_atom(z, span)?
        );
        let id = self.generated_id();
        Ok(self.add_parameter(id, IrType::Vec3Dir, literal, Some(formula)))
    }

    pub(super) fn count(&mut self, value: IrValue, span: Span) -> Result<IrValue> {
        match self.nominal(&value) {
            IrValue::Int(n) if *n >= 0 => Ok(value),
            IrValue::Scalar(x) => {
                let literal = integer(*x, span)?;
                let formula = self
                    .parameter(&value)
                    .map(|parameter| parameter_symbol(&parameter.name.0));
                Ok(self.computed(None, literal, formula))
            }
            _ => Err(at(span, "expected a nonnegative integer array count")),
        }
    }

    pub(super) fn math_builtin(
        &mut self,
        func: BuiltinFunc,
        args: &[cad_hir::IrArg],
        name: Option<&str>,
        span: cad_syntax::Span,
    ) -> Result<IrValue> {
        if args.iter().any(|arg| arg.name.is_some()) {
            return Err(at(
                span,
                format!("`{}` does not accept named arguments", func.as_str()),
            ));
        }
        if args.len() != func.arity() {
            return Err(at(
                span,
                format!(
                    "`{}` expects {} argument(s), got {}",
                    func.as_str(),
                    func.arity(),
                    args.len()
                ),
            ));
        }
        let values = args
            .iter()
            .map(|arg| self.value(&arg.value, None))
            .collect::<Result<Vec<_>>>()?;
        if matches!(
            func,
            BuiltinFunc::Dot
                | BuiltinFunc::Cross
                | BuiltinFunc::Norm
                | BuiltinFunc::Normalize
                | BuiltinFunc::Dist
                | BuiltinFunc::RotateVec
        ) {
            return self.vector_builtin(func, &values, name, span);
        }
        let literals: Vec<&IrValue> = values.iter().map(|value| self.nominal(value)).collect();
        let result = eval_scalar_builtin(func, &literals, span)?;
        let mut atoms = values
            .iter()
            .map(|value| self.formula_atom(value, span))
            .collect::<Result<Vec<_>>>()?;
        if matches!(func, BuiltinFunc::Sin | BuiltinFunc::Cos | BuiltinFunc::Tan)
            && matches!(literals[0], IrValue::Scalar(_) | IrValue::Int(_))
        {
            // IR trig functions take Angle. DSL scalar arguments are in radians.
            atoms[0] = format!("({} * 1rad)", atoms[0]);
        }
        let formula = format!("{}({})", func.as_str(), atoms.join(", "));
        Ok(self.computed(name, result, Some(formula)))
    }

    fn vector_builtin(
        &mut self,
        func: BuiltinFunc,
        values: &[IrValue],
        name: Option<&str>,
        span: Span,
    ) -> Result<IrValue> {
        use BuiltinFunc::{Cross, Dist, Dot, Norm, Normalize, RotateVec};
        let a = self.math_vector(&values[0], span)?;
        let mut atoms = vec![self.vector_atom(&values[0], &a, span)?];
        let mut is_length = a.is_length;
        let result = match func {
            Dot | Cross | Dist | RotateVec => {
                let b = self.math_vector(&values[1], span)?;
                atoms.push(self.vector_atom(&values[1], &b, span)?);
                if func == RotateVec {
                    if b.dimensions != 3 || b.is_length {
                        return Err(at(span, "`rotate_vec` requires a 3D dimensionless axis"));
                    }
                } else if a.dimensions != b.dimensions {
                    return Err(at(
                        span,
                        format!("`{}` requires vectors of matching size", func.as_str()),
                    ));
                }
                match func {
                    Dot | Cross => {
                        if a.is_length && b.is_length {
                            return Err(at(
                                span,
                                format!(
                                    "`{}` requires at least one dimensionless vector",
                                    func.as_str()
                                ),
                            ));
                        }
                        is_length |= b.is_length;
                        let [x, y, z] = a.coords;
                        let [u, v, w] = b.coords;
                        if func == Dot {
                            numeric_result(x * u + y * v + z * w, is_length, span)?
                        } else {
                            IrValue::Vec3([y * w - z * v, z * u - x * w, x * v - y * u])
                        }
                    }
                    Dist => {
                        if a.is_length != b.is_length {
                            return Err(at(span, "`dist` requires vectors of matching dimensions"));
                        }
                        let delta = std::array::from_fn(|i| a.coords[i] - b.coords[i]);
                        numeric_result(vector_norm(delta), is_length, span)?
                    }
                    RotateVec => {
                        let IrValue::Quantity(angle @ Quantity::Angle { .. }) =
                            self.nominal(&values[2])
                        else {
                            return Err(at(span, "`rotate_vec` requires an Angle"));
                        };
                        atoms.push(self.formula_atom(&values[2], span)?);
                        let axis = unit_vector(b.coords, "`rotate_vec` axis", span)?;
                        let rotation =
                            Mat3::from_axis_angle(axis, angle.canonical_value().to_radians())
                                .map_err(|error| at(span, error.to_string()))?;
                        IrValue::Vec3(rotation.mul_vec(a.coords))
                    }
                    _ => unreachable!(),
                }
            }
            Norm => numeric_result(vector_norm(a.coords), is_length, span)?,
            Normalize => {
                let unit = unit_vector(a.coords, "`normalize`", span)?;
                if a.dimensions == 2 {
                    // Canonical parameters only support 3D vectors.
                    let mut components = Vec::with_capacity(2);
                    for (coord, axis) in unit.into_iter().zip(["[1, 0, 0]", "[0, 1, 0]"]) {
                        let formula = format!("dot(normalize({}), {axis})", atoms[0]);
                        components.push(self.computed(None, IrValue::Scalar(coord), Some(formula)));
                    }
                    return Ok(IrValue::List(components));
                }
                is_length = false;
                IrValue::Vec3(unit)
            }
            _ => unreachable!(),
        };
        let formula = format!("{}({})", func.as_str(), atoms.join(", "));
        if let IrValue::Vec3(coords) = result {
            if !coords.iter().all(|coord| coord.is_finite()) {
                return Err(at(span, "DSL expression produced a non-finite vector"));
            }
            let ty = if is_length {
                IrType::Vec3Length
            } else {
                IrType::Vec3Dir
            };
            Ok(self.computed_typed(name, ty, result, formula))
        } else {
            Ok(self.computed(name, result, Some(formula)))
        }
    }

    fn math_vector(&self, value: &IrValue, span: Span) -> Result<MathVector> {
        match self.nominal(value) {
            IrValue::Vec3(coords) => Ok(MathVector {
                coords: *coords,
                dimensions: 3,
                is_length: self
                    .parameter(value)
                    .is_some_and(|param| param.ir_type == IrType::Vec3Length),
            }),
            IrValue::List(items) if matches!(items.len(), 2 | 3) => {
                let is_length = matches!(
                    self.nominal(&items[0]),
                    IrValue::Quantity(Quantity::Length { .. })
                );
                let mut coords = [0.0; 3];
                for (coord, item) in coords.iter_mut().zip(items) {
                    *coord = match (is_length, self.nominal(item)) {
                        (true, IrValue::Quantity(q @ Quantity::Length { .. })) => {
                            q.canonical_value()
                        }
                        (false, IrValue::Scalar(value)) => *value,
                        (false, IrValue::Int(value)) => *value as f64,
                        _ => {
                            return Err(at(
                                span,
                                "expected all scalar or all Length vector components",
                            ));
                        }
                    };
                }
                Ok(MathVector {
                    coords,
                    dimensions: items.len(),
                    is_length,
                })
            }
            _ => Err(at(span, "expected a 2D or 3D scalar or Length vector")),
        }
    }

    fn vector_atom(&self, value: &IrValue, vector: &MathVector, span: Span) -> Result<String> {
        if let IrValue::List(items) = value {
            let mut components = items
                .iter()
                .map(|item| self.formula_atom(item, span))
                .collect::<Result<Vec<_>>>()?;
            if vector.dimensions == 2 {
                components.push(if vector.is_length { "0mm" } else { "0.0" }.to_owned());
            }
            Ok(format!("[{}]", components.join(", ")))
        } else {
            self.formula_atom(value, span)
        }
    }

    fn computed(&mut self, name: Option<&str>, value: IrValue, formula: Option<String>) -> IrValue {
        let Some(formula) = formula else { return value };
        let ty = literal_type(&value).expect("computed expressions have a literal type");
        self.computed_typed(name, ty, value, formula)
    }

    fn computed_typed(
        &mut self,
        name: Option<&str>,
        ty: IrType,
        value: IrValue,
        formula: String,
    ) -> IrValue {
        let name = match name {
            Some(name) if !self.graph.parameters.contains_key(name) => name.to_owned(),
            _ => self.generated_id(),
        };
        self.add_parameter(name, ty, value, Some(formula))
    }

    fn formula_atom(&self, value: &IrValue, span: Span) -> Result<String> {
        if let Some(parameter) = self.parameter(value) {
            return Ok(parameter_symbol(&parameter.name.0));
        }
        Ok(match value {
            IrValue::Quantity(q) => model::format_quantity(*q),
            IrValue::Scalar(x) => model::format_scalar(*x),
            IrValue::Int(x) => x.to_string(),
            IrValue::Bool(x) => x.to_string(),
            IrValue::Vec3([x, y, z]) => format!("[{x}, {y}, {z}]"),
            _ => return Err(at(span, "unsupported DSL formula operand")),
        })
    }
}

// Generated parameter IDs use punctuation unavailable to DSL identifiers.
pub(super) fn parameter_symbol(name: &str) -> String {
    if model::is_plain_ident(name) {
        name.to_owned()
    } else {
        format!("param({})", model::format_string(name))
    }
}

fn builtin(name: &str) -> Option<IrValue> {
    Some(match name {
        "X" | "X_AXIS" | "+X" => IrValue::Vec3([1.0, 0.0, 0.0]),
        "Y" | "Y_AXIS" | "+Y" => IrValue::Vec3([0.0, 1.0, 0.0]),
        "Z" | "Z_AXIS" | "+Z" => IrValue::Vec3([0.0, 0.0, 1.0]),
        "-X" => IrValue::Vec3([-1.0, 0.0, 0.0]),
        "-Y" => IrValue::Vec3([0.0, -1.0, 0.0]),
        "-Z" => IrValue::Vec3([0.0, 0.0, -1.0]),
        "XY_PLANE" | "XZ_PLANE" | "YZ_PLANE" => IrValue::String(name.to_owned()),
        _ => return None,
    })
}

pub(super) fn parameter_type(ty: &DimType, span: Span) -> Result<IrType> {
    Ok(match ty {
        DimType::F64 => IrType::Scalar,
        DimType::U32 => IrType::Int,
        DimType::Length => IrType::Length,
        DimType::Angle => IrType::Angle,
        DimType::Force => IrType::Force,
        DimType::Pressure => IrType::Pressure,
        DimType::Bool => IrType::Bool,
        DimType::Str => IrType::String,
        _ => {
            return Err(at(
                span,
                format!("unsupported DSL parameter or expression type `{ty}`"),
            ));
        }
    })
}

fn literal_type(value: &IrValue) -> Option<IrType> {
    Some(match value {
        IrValue::Scalar(_) => IrType::Scalar,
        IrValue::Int(_) => IrType::Int,
        IrValue::Bool(_) => IrType::Bool,
        IrValue::String(_) => IrType::String,
        IrValue::Vec3(_) => IrType::Vec3Dir,
        IrValue::Quantity(q) => q.ir_type(),
        _ => return None,
    })
}

fn as_number(value: &IrValue, span: Span) -> Result<f64> {
    match value {
        IrValue::Scalar(x) => Ok(*x),
        IrValue::Int(x) => Ok(*x as f64),
        IrValue::Quantity(q) => Ok(q.canonical_value()),
        _ => Err(at(span, "expected a numeric DSL expression")),
    }
}

pub(super) fn whole_u32(value: &IrValue) -> Option<u32> {
    match value {
        IrValue::Int(n) => u32::try_from(*n).ok(),
        IrValue::Scalar(n) if n.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(n) => {
            Some(*n as u32)
        }
        _ => None,
    }
}

fn integer(value: f64, span: Span) -> Result<IrValue> {
    whole_u32(&IrValue::Scalar(value))
        .map(|value| IrValue::Int(i64::from(value)))
        .ok_or_else(|| at(span, "expected a whole number in the u32 range"))
}

fn number(value: f64, ty: &DimType, span: Span) -> Result<IrValue> {
    if !value.is_finite() {
        return Err(at(span, "DSL expression produced a non-finite number"));
    }
    match parameter_type(ty, span)? {
        IrType::Scalar => Ok(IrValue::Scalar(value)),
        IrType::Int => integer(value, span),
        _ => match model::quantity_from_suffix(value, ty.canonical_unit()) {
            SuffixParse::Quantity(q) => Ok(IrValue::Quantity(q)),
            _ => Err(at(span, format!("unsupported numeric DSL type `{ty}`"))),
        },
    }
}

fn binary(
    op: BinaryOp,
    left: &IrValue,
    right: &IrValue,
    ty: &DimType,
    span: Span,
) -> Result<IrValue> {
    use BinaryOp::*;
    if let (IrValue::Bool(a), IrValue::Bool(b)) = (left, right) {
        return Ok(IrValue::Bool(match op {
            And => *a && *b,
            Or => *a || *b,
            Eq => a == b,
            Ne => a != b,
            _ => return Err(at(span, "invalid DSL boolean operation")),
        }));
    }
    let a = as_number(left, span)?;
    let b = as_number(right, span)?;
    let result = match op {
        Add => a + b,
        Sub => a - b,
        Mul => a * b,
        Div | Rem if b == 0.0 => return Err(at(span, "division or remainder by zero")),
        Div => a / b,
        Rem => a % b,
        Eq => return Ok(IrValue::Bool((a - b).abs() < 1e-9)),
        Ne => return Ok(IrValue::Bool((a - b).abs() >= 1e-9)),
        Lt => return Ok(IrValue::Bool(a < b)),
        Le => return Ok(IrValue::Bool(a <= b)),
        Gt => return Ok(IrValue::Bool(a > b)),
        Ge => return Ok(IrValue::Bool(a >= b)),
        _ => return Err(at(span, "invalid DSL numeric operation")),
    };
    if *ty != DimType::Unknown {
        return number(result, ty, span);
    }
    // HIR leaves builtin return types unknown. Use the lowered operands to
    // recover the numeric dimension when composing calls with arithmetic.
    let scalar = |value: &IrValue| matches!(value, IrValue::Scalar(_) | IrValue::Int(_));
    match (op, left, right) {
        (_, left, right) if scalar(left) && scalar(right) => numeric_result(result, false, span),
        (Add | Sub | Rem, IrValue::Quantity(a), IrValue::Quantity(b))
            if a.ir_type() == b.ir_type() =>
        {
            numeric_like(result, left, span)
        }
        (Div, IrValue::Quantity(a), IrValue::Quantity(b)) if a.ir_type() == b.ir_type() => {
            numeric_result(result, false, span)
        }
        (Mul | Div, IrValue::Quantity(_), right) if scalar(right) => {
            numeric_like(result, left, span)
        }
        (Mul, left, IrValue::Quantity(_)) if scalar(left) => numeric_like(result, right, span),
        _ => Err(at(
            span,
            "incompatible numeric dimensions in DSL expression",
        )),
    }
}

fn numeric_like(value: f64, template: &IrValue, span: Span) -> Result<IrValue> {
    if let IrValue::Quantity(quantity) = template {
        quantity_with_canonical(*quantity, value, span).map(IrValue::Quantity)
    } else {
        numeric_result(value, false, span)
    }
}

fn binary_symbol(op: BinaryOp) -> &'static str {
    use BinaryOp::*;
    match op {
        Add => "+",
        Sub => "-",
        Mul => "*",
        Div => "/",
        Rem => "%",
        Eq => "==",
        Ne => "!=",
        Lt => "<",
        Le => "<=",
        Gt => ">",
        Ge => ">=",
        And => "&&",
        Or => "||",
    }
}

struct MathVector {
    coords: [f64; 3],
    dimensions: usize,
    is_length: bool,
}

fn vector_norm([x, y, z]: [f64; 3]) -> f64 {
    x.hypot(y).hypot(z)
}

fn unit_vector(coords: [f64; 3], operation: &str, span: Span) -> Result<[f64; 3]> {
    let scale = coords
        .iter()
        .fold(0.0_f64, |scale, coord| scale.max(coord.abs()));
    if scale == 0.0 {
        return Err(at(span, format!("{operation} requires a nonzero vector")));
    }
    let scaled = coords.map(|coord| coord / scale);
    let length = vector_norm(scaled);
    Ok(scaled.map(|coord| coord / length))
}

fn numeric_result(value: f64, is_length: bool, span: Span) -> Result<IrValue> {
    if !value.is_finite() {
        return Err(at(span, "DSL expression produced a non-finite number"));
    }
    if is_length {
        Quantity::length(value, LengthUnit::Mm)
            .map(IrValue::Quantity)
            .map_err(|error| at(span, error.to_string()))
    } else {
        Ok(IrValue::Scalar(value))
    }
}

fn eval_scalar_builtin(
    func: BuiltinFunc,
    literals: &[&IrValue],
    span: cad_syntax::Span,
) -> Result<IrValue> {
    match func {
        BuiltinFunc::Min | BuiltinFunc::Max => {
            let left = literals[0];
            let right = literals[1];
            let left_ty = literal_type(left);
            let right_ty = literal_type(right);
            if left_ty != right_ty || left_ty.is_none() {
                return Err(at(
                    span,
                    format!(
                        "`{}` requires matching numeric dimensions, got {:?} and {:?}",
                        func.as_str(),
                        left_ty,
                        right_ty
                    ),
                ));
            }
            let pick_left = if func == BuiltinFunc::Min {
                as_number(left, span)? <= as_number(right, span)?
            } else {
                as_number(left, span)? >= as_number(right, span)?
            };
            Ok(if pick_left {
                left.clone()
            } else {
                right.clone()
            })
        }
        BuiltinFunc::Abs => {
            let value = literals[0];
            match value {
                IrValue::Scalar(x) => Ok(IrValue::Scalar(x.abs())),
                IrValue::Int(x) => Ok(IrValue::Int(x.abs())),
                IrValue::Quantity(q) => Ok(IrValue::Quantity(quantity_with_canonical(
                    *q,
                    q.canonical_value().abs(),
                    span,
                )?)),
                _ => Err(at(span, "`abs` expected a numeric argument")),
            }
        }
        BuiltinFunc::Sqrt => {
            let value = literals[0];
            if !matches!(value, IrValue::Scalar(_) | IrValue::Int(_)) {
                return Err(at(span, "`sqrt` requires a dimensionless scalar argument"));
            }
            let x = as_number(value, span)?;
            if x < 0.0 {
                return Err(at(span, format!("`sqrt` domain error: negative input {x}")));
            }
            Ok(IrValue::Scalar(x.sqrt()))
        }
        BuiltinFunc::Sin | BuiltinFunc::Cos | BuiltinFunc::Tan => {
            let radians = match literals[0] {
                IrValue::Quantity(q @ Quantity::Angle { .. }) => q.canonical_value().to_radians(),
                IrValue::Scalar(_) | IrValue::Int(_) => as_number(literals[0], span)?,
                _ => {
                    return Err(at(
                        span,
                        format!("`{}` requires an angle or scalar radians", func.as_str()),
                    ));
                }
            };
            let value = match func {
                BuiltinFunc::Sin => radians.sin(),
                BuiltinFunc::Cos => radians.cos(),
                BuiltinFunc::Tan if radians.cos().abs() < 1.0e-12 => {
                    return Err(at(
                        span,
                        "`tan` domain error: cosine is zero or too close to zero",
                    ));
                }
                BuiltinFunc::Tan => radians.tan(),
                _ => unreachable!(),
            };
            numeric_result(value, false, span)
        }
        BuiltinFunc::Atan2 => {
            let [y, x] = [literals[0], literals[1]];
            let matching = match (y, x) {
                (IrValue::Quantity(y), IrValue::Quantity(x)) => y.ir_type() == x.ir_type(),
                (IrValue::Scalar(_) | IrValue::Int(_), IrValue::Scalar(_) | IrValue::Int(_)) => {
                    true
                }
                _ => false,
            };
            if !matching {
                return Err(at(span, "`atan2` requires matching numeric dimensions"));
            }
            let degrees = as_number(y, span)?.atan2(as_number(x, span)?).to_degrees();
            Quantity::angle(degrees, AngleUnit::Deg)
                .map(IrValue::Quantity)
                .map_err(|error| at(span, error.to_string()))
        }
        _ => unreachable!("vector builtins are evaluated separately"),
    }
}

fn quantity_with_canonical(
    template: Quantity,
    canonical: f64,
    span: cad_syntax::Span,
) -> Result<Quantity> {
    let result = match template {
        Quantity::Length { unit, .. } => Quantity::length(canonical / unit.to_mm(), unit),
        Quantity::Angle { unit, .. } => Quantity::angle(canonical / unit.to_deg(), unit),
        Quantity::Force { unit, .. } => Quantity::force(canonical / unit.to_newtons(), unit),
        Quantity::Pressure { unit, .. } => Quantity::pressure(canonical / unit.to_mpa(), unit),
        Quantity::Mass { unit, .. } => Quantity::mass(canonical / unit.to_kg(), unit),
        Quantity::Density { .. } => Quantity::density(canonical),
    };
    result.map_err(|err| at(span, err.to_string()))
}
