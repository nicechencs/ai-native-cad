//! Deterministic strong-dimensional parameter formula AST, parser, DAG scheduler,
//! and evaluator.

use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::{PI, TAU},
};

use cad_math::{Mat3, SpatialError, add3, cross3, dist3, dot3, norm3, normalize3, scale3, sub3};
use serde::{Deserialize, Serialize};

use crate::{
    AngleUnit, CanonicalGraph, ForceUnit, IrError, IrType, IrValue, LengthUnit, MassUnit, ParamId,
    PressureUnit, Quantity, UnitSystem, wire,
};

/// Maximum expression nesting / AST height accepted by the parser and evaluator
/// to guard against stack overflow on adversarial inputs.
pub const MAX_FORMULA_DEPTH: usize = 64;

/// Maximum number of AST nodes allowed in a single parameter formula.
pub const MAX_FORMULA_NODES: usize = 512;

const MAX_FORMULA_TOKENS: usize = MAX_FORMULA_NODES * 4;

/// `2^63` represented exactly in IEEE-754 `f64` (`i64::MAX` is `2^63 - 1`, which
/// rounds up to `2^63` in `f64`; values `>= 2^63` cannot fit in `i64`).
const I64_UPPER_EXCLUSIVE_F64: f64 = 9_223_372_036_854_775_808.0;

/// Physical dimension tracked by the formula evaluator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    Scalar,
    Length,
    Angle,
    Force,
    Pressure,
    Mass,
    Density,
}

impl Dimension {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scalar => "scalar",
            Self::Length => "length",
            Self::Angle => "angle",
            Self::Force => "force",
            Self::Pressure => "pressure",
            Self::Mass => "mass",
            Self::Density => "density",
        }
    }
}

/// Unary prefix operators supported by parameter formulas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnaryOp {
    Plus,
    Neg,
}

/// Binary arithmetic operators supported by parameter formulas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
}

/// Built-in deterministic functions supported by parameter formulas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuiltinFunc {
    Min,
    Max,
    Abs,
    Sqrt,
    Sin,
    Cos,
    Tan,
    Dot,
    Cross,
    Norm,
    Normalize,
    Dist,
    Atan2,
    RotateVec,
    Asin,
    Acos,
    Atan,
    Pow,
    Exp,
    Ln,
    Floor,
    Ceil,
    Clamp,
}

impl BuiltinFunc {
    /// Recognize the builtins shared by formulas and the KCL lowering path.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "min" => Some(Self::Min),
            "max" => Some(Self::Max),
            "abs" => Some(Self::Abs),
            "sqrt" => Some(Self::Sqrt),
            "sin" => Some(Self::Sin),
            "cos" => Some(Self::Cos),
            "tan" => Some(Self::Tan),
            "dot" => Some(Self::Dot),
            "cross" => Some(Self::Cross),
            "norm" => Some(Self::Norm),
            "normalize" => Some(Self::Normalize),
            "dist" => Some(Self::Dist),
            "atan2" => Some(Self::Atan2),
            "rotate_vec" => Some(Self::RotateVec),
            _ => None,
        }
    }

    fn parse_formula_name(name: &str) -> Option<Self> {
        match name {
            "asin" => Some(Self::Asin),
            "acos" => Some(Self::Acos),
            "atan" => Some(Self::Atan),
            "pow" => Some(Self::Pow),
            "exp" => Some(Self::Exp),
            "ln" => Some(Self::Ln),
            "floor" => Some(Self::Floor),
            "ceil" => Some(Self::Ceil),
            "clamp" => Some(Self::Clamp),
            _ => Self::parse(name),
        }
    }

    pub const fn arity(self) -> usize {
        match self {
            Self::Abs
            | Self::Sqrt
            | Self::Sin
            | Self::Cos
            | Self::Tan
            | Self::Norm
            | Self::Normalize
            | Self::Asin
            | Self::Acos
            | Self::Atan
            | Self::Exp
            | Self::Ln
            | Self::Floor
            | Self::Ceil => 1,
            Self::Min
            | Self::Max
            | Self::Dot
            | Self::Cross
            | Self::Dist
            | Self::Atan2
            | Self::Pow => 2,
            Self::RotateVec | Self::Clamp => 3,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Min => "min",
            Self::Max => "max",
            Self::Abs => "abs",
            Self::Sqrt => "sqrt",
            Self::Sin => "sin",
            Self::Cos => "cos",
            Self::Tan => "tan",
            Self::Dot => "dot",
            Self::Cross => "cross",
            Self::Norm => "norm",
            Self::Normalize => "normalize",
            Self::Dist => "dist",
            Self::Atan2 => "atan2",
            Self::RotateVec => "rotate_vec",
            Self::Asin => "asin",
            Self::Acos => "acos",
            Self::Atan => "atan",
            Self::Pow => "pow",
            Self::Exp => "exp",
            Self::Ln => "ln",
            Self::Floor => "floor",
            Self::Ceil => "ceil",
            Self::Clamp => "clamp",
        }
    }
}

/// Typed abstract syntax tree for a parameter formula.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "expr", rename_all = "snake_case")]
pub enum FormulaExpr {
    Scalar(f64),
    Quantity(Quantity),
    ConstPi,
    ConstTau,
    ParamRef(ParamId),
    Unary {
        op: UnaryOp,
        operand: Box<FormulaExpr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<FormulaExpr>,
        right: Box<FormulaExpr>,
    },
    Call {
        func: BuiltinFunc,
        args: Vec<FormulaExpr>,
    },
    Vec3([Box<FormulaExpr>; 3]),
}

impl FormulaExpr {
    /// Collect all parameter identifiers referenced by this formula expression
    /// using an explicit stack (safe against arbitrary tree depth).
    pub fn referenced_params(&self) -> BTreeSet<ParamId> {
        let mut deps = BTreeSet::new();
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            match node {
                Self::Scalar(_) | Self::Quantity(_) | Self::ConstPi | Self::ConstTau => {}
                Self::ParamRef(id) => {
                    deps.insert(id.clone());
                }
                Self::Unary { operand, .. } => stack.push(operand),
                Self::Binary { left, right, .. } => {
                    stack.push(right);
                    stack.push(left);
                }
                Self::Call { args, .. } => {
                    for arg in args.iter().rev() {
                        stack.push(arg);
                    }
                }
                Self::Vec3(components) => {
                    for comp in components.iter().rev() {
                        stack.push(comp);
                    }
                }
            }
        }
        deps
    }

    /// Collect graph parameter dependencies for a formula with a local variable.
    pub fn referenced_params_excluding(&self, local_var: &str) -> BTreeSet<ParamId> {
        let mut deps = self.referenced_params();
        deps.remove(&ParamId::from(local_var));
        deps
    }
}

impl Drop for FormulaExpr {
    fn drop(&mut self) {
        let mut stack = Vec::new();
        let detach = |node: &mut FormulaExpr, stack: &mut Vec<FormulaExpr>| match node {
            FormulaExpr::Unary { operand, .. } => {
                stack.push(std::mem::replace(operand.as_mut(), FormulaExpr::ConstPi));
            }
            FormulaExpr::Binary { left, right, .. } => {
                stack.push(std::mem::replace(left.as_mut(), FormulaExpr::ConstPi));
                stack.push(std::mem::replace(right.as_mut(), FormulaExpr::ConstPi));
            }
            FormulaExpr::Call { args, .. } => {
                for arg in std::mem::take(args) {
                    stack.push(arg);
                }
            }
            FormulaExpr::Vec3(components) => {
                for comp in components.iter_mut() {
                    stack.push(std::mem::replace(comp.as_mut(), FormulaExpr::ConstPi));
                }
            }
            FormulaExpr::Scalar(_)
            | FormulaExpr::Quantity(_)
            | FormulaExpr::ConstPi
            | FormulaExpr::ConstTau
            | FormulaExpr::ParamRef(_) => {}
        };
        detach(self, &mut stack);
        while let Some(mut child) = stack.pop() {
            detach(&mut child, &mut stack);
        }
    }
}

/// Parse a formula string into a deterministic [`FormulaExpr`] AST.
pub fn parse_formula(param: &ParamId, input: &str) -> Result<FormulaExpr, IrError> {
    let tokens = tokenize(param, input)?;
    if tokens.is_empty() {
        return Err(IrError::FormulaParseError {
            param: param.clone(),
            message: "formula cannot be empty".to_owned(),
        });
    }
    let mut parser = Parser {
        param,
        tokens: &tokens,
        pos: 0,
        node_count: 0,
    };
    let (expr, _height) = parser.parse_expr(0)?;
    if parser.pos < parser.tokens.len() {
        return Err(IrError::FormulaParseError {
            param: param.clone(),
            message: format!("unexpected trailing token `{:?}`", parser.tokens[parser.pos]),
        });
    }
    Ok(expr)
}

/// Parse a formula whose local identifier will be bound by [`CompiledScalarExpr`].
/// Identifiers remain parameter references in the AST until compilation.
pub fn parse_formula_with_local(src: &str, local_var: &str) -> Result<FormulaExpr, IrError> {
    parse_formula(&ParamId::from(local_var), src)
}

/// A numeric graph parameter to bind when compiling a scalar expression.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FormulaValue {
    Scalar(f64),
    Quantity(Quantity),
}

impl FormulaValue {
    fn for_vm(self) -> Result<DimValue, IrError> {
        match self {
            Self::Scalar(value) => DimValue::checked(Dimension::Scalar, value),
            Self::Quantity(Quantity::Angle { value, unit }) => {
                let rad = match unit {
                    AngleUnit::Deg => value.to_radians(),
                    AngleUnit::Rad => value,
                };
                DimValue::checked(Dimension::Angle, rad)
            }
            Self::Quantity(quantity) => DimValue::from_quantity(quantity),
        }
    }
}

/// Immutable stack program with one dimensionless local variable. Evaluation
/// uses a private fixed-size stack and performs no heap allocation.
#[derive(Debug, Clone)]
pub struct CompiledScalarExpr {
    code: Box<[Instruction]>,
    dimension: Dimension,
}

// Each AST level can retain at most two earlier operands of a ternary call.
const MAX_FORMULA_STACK: usize = 2 * MAX_FORMULA_DEPTH + 1;

impl CompiledScalarExpr {
    /// Bind graph parameters as constants and check dimensions and arity.
    /// In compiled expressions, trig also accepts a dimensionless radian input.
    pub fn compile(
        expr: &FormulaExpr,
        local_var: &str,
        bound_params: &BTreeMap<ParamId, FormulaValue>,
    ) -> Result<Self, IrError> {
        let mut compiler = ScalarCompiler {
            local: ParamId::from(local_var),
            bound_params,
            code: Vec::new(),
            nodes: 0,
        };
        let result = compiler.emit(expr, 0)?;
        Ok(Self {
            code: compiler.code.into_boxed_slice(),
            dimension: result.dim,
        })
    }

    pub fn dimension(&self) -> Dimension {
        self.dimension
    }

    /// Evaluate in millimetres for length and radians for angles. Other results
    /// use the graph's canonical units, and scalars are unitless.
    pub fn eval(&self, t: f64) -> Result<f64, IrError> {
        Ok(self.run::<false>(t)?.value)
    }

    /// Return the value and its derivative with respect to the local variable.
    /// At ties, `min` and `max` use the first argument's derivative, and `clamp`
    /// uses the input's derivative at the bounds. `abs` at zero and `floor`
    /// and `ceil` everywhere use zero. A nonfinite derivative is an error.
    pub fn eval_with_deriv(&self, t: f64) -> Result<(f64, f64), IrError> {
        let result = self.run::<true>(t)?;
        Ok((result.value, result.derivative))
    }

    fn run<const DERIV: bool>(&self, t: f64) -> Result<Dual, IrError> {
        let local = Dual {
            value: checked_number(t)?,
            derivative: if DERIV { 1.0 } else { 0.0 },
        };
        let mut stack = [Dual::default(); MAX_FORMULA_STACK];
        let mut end = 0;
        for &instruction in &self.code {
            let next = match instruction {
                Instruction::Immediate(value) => Dual {
                    value,
                    derivative: 0.0,
                },
                Instruction::Local => local,
                Instruction::Apply(op) => {
                    let arity = op.arity();
                    end -= arity;
                    let mut values = [0.0; 3];
                    let mut derivatives = [0.0; 3];
                    for (i, operand) in stack[end..end + arity].iter().enumerate() {
                        values[i] = operand.value;
                        if DERIV {
                            derivatives[i] = operand.derivative;
                        }
                    }
                    let value = op.eval(values)?;
                    let derivative = if DERIV {
                        checked_number(op.derivative(values, derivatives, value))?
                    } else {
                        0.0
                    };
                    Dual { value, derivative }
                }
            };
            stack[end] = next;
            end += 1;
        }
        debug_assert_eq!(end, 1);
        Ok(stack[0])
    }
}

#[derive(Clone, Copy, Default)]
struct Dual {
    value: f64,
    derivative: f64,
}

#[derive(Debug, Clone, Copy)]
enum Instruction {
    Immediate(f64),
    Local,
    Apply(ScalarOp),
}

#[derive(Debug, Clone, Copy)]
enum ScalarOp {
    Neg,
    Binary(BinaryOp),
    Call(BuiltinFunc),
}

impl ScalarOp {
    fn arity(self) -> usize {
        match self {
            Self::Neg => 1,
            Self::Binary(_) => 2,
            Self::Call(func) => func.arity(),
        }
    }

    fn eval(self, args: [f64; 3]) -> Result<f64, IrError> {
        let value = match self {
            Self::Neg => -args[0],
            Self::Binary(op) => eval_scalar_binary(op, args[0], args[1])?,
            Self::Call(func) => eval_scalar_builtin(func, args)?,
        };
        checked_number(value)
    }

    fn derivative(self, [x, y, z]: [f64; 3], [dx, dy, dz]: [f64; 3], value: f64) -> f64 {
        use BuiltinFunc::*;
        if dx == 0.0 && dy == 0.0 && dz == 0.0 {
            return 0.0;
        }
        match self {
            Self::Neg => -dx,
            Self::Binary(BinaryOp::Add) => dx + dy,
            Self::Binary(BinaryOp::Sub) => dx - dy,
            Self::Binary(BinaryOp::Mul) => dx * y + x * dy,
            Self::Binary(BinaryOp::Div) => (-value).mul_add(dy, dx) / y,
            Self::Call(func) => match func {
                Sin => dx * x.cos(),
                Cos => -dx * x.sin(),
                Tan => dx * (1.0 + value * value),
                Asin => dx / ((1.0 - x) * (1.0 + x)).sqrt(),
                Acos => -dx / ((1.0 - x) * (1.0 + x)).sqrt(),
                Atan => dx / (1.0 + x * x),
                Atan2 => {
                    let scale = x.abs().max(y.abs());
                    let (a, b) = (x / scale, y / scale);
                    ((b * dx - a * dy) / (a * a + b * b)) / scale
                }
                Sqrt => dx / (2.0 * value),
                Abs if x < 0.0 => -dx,
                Abs if x > 0.0 => dx,
                Abs | Floor | Ceil => 0.0,
                Pow => pow_derivative(x, y, dx, dy, value),
                Exp => dx * value,
                Ln => dx / x,
                Min if x <= y => dx,
                Max if x >= y => dx,
                Min | Max => dy,
                Clamp if x < y => dy,
                Clamp if x > z => dz,
                Clamp => dx,
                Dot | Cross | Norm | Normalize | Dist | RotateVec => {
                    unreachable!("scalar function dimensions were checked")
                }
            },
        }
    }
}

fn pow_derivative(base: f64, exponent: f64, d_base: f64, d_exponent: f64, value: f64) -> f64 {
    let from_base = if d_base == 0.0 || exponent == 0.0 {
        0.0
    } else {
        d_base * exponent * base.powf(exponent - 1.0)
    };
    let from_exponent = if d_exponent == 0.0 || (base == 0.0 && exponent > 0.0) {
        0.0
    } else {
        d_exponent * value * base.ln()
    };
    from_base + from_exponent
}

struct CompiledOperand {
    dim: Dimension,
    constant: Option<f64>,
}

struct ScalarCompiler<'a> {
    local: ParamId,
    bound_params: &'a BTreeMap<ParamId, FormulaValue>,
    code: Vec<Instruction>,
    nodes: usize,
}

impl ScalarCompiler<'_> {
    fn emit(&mut self, expr: &FormulaExpr, depth: usize) -> Result<CompiledOperand, IrError> {
        self.nodes += 1;
        if depth > MAX_FORMULA_DEPTH || self.nodes > MAX_FORMULA_NODES {
            return Err(IrError::FormulaParseError {
                param: self.local.clone(),
                message: "formula exceeds depth or node limit".to_owned(),
            });
        }
        let literal = match expr {
            FormulaExpr::Scalar(value) => FormulaValue::Scalar(*value),
            FormulaExpr::Quantity(quantity) => FormulaValue::Quantity(*quantity),
            FormulaExpr::ConstPi => FormulaValue::Scalar(PI),
            FormulaExpr::ConstTau => FormulaValue::Scalar(TAU),
            FormulaExpr::ParamRef(id) if id == &self.local => {
                self.code.push(Instruction::Local);
                return Ok(CompiledOperand {
                    dim: Dimension::Scalar,
                    constant: None,
                });
            }
            FormulaExpr::ParamRef(id) => *self
                .bound_params
                .get(id)
                .ok_or_else(|| IrError::DanglingParameter(id.clone()))?,
            FormulaExpr::Unary {
                op: UnaryOp::Plus,
                operand,
            } => {
                return self.emit(operand, depth + 1);
            }
            FormulaExpr::Unary {
                op: UnaryOp::Neg,
                operand,
            } => {
                return self.emit_op(ScalarOp::Neg, [operand.as_ref()], depth);
            }
            FormulaExpr::Binary { op, left, right } => {
                return self.emit_op(
                    ScalarOp::Binary(*op),
                    [left.as_ref(), right.as_ref()],
                    depth,
                );
            }
            FormulaExpr::Call { func, args } => {
                check_builtin_arity(&self.local, *func, args.len())?;
                return self.emit_op(ScalarOp::Call(*func), args, depth);
            }
            FormulaExpr::Vec3(_) => {
                return Err(IrError::FormulaDimensionMismatch {
                    param: self.local.clone(),
                    message: "compiled scalar expressions require numeric values".to_owned(),
                });
            }
        };
        let value = literal.for_vm()?;
        self.code.push(Instruction::Immediate(value.canonical));
        Ok(CompiledOperand {
            dim: value.dim,
            constant: Some(value.canonical),
        })
    }

    fn emit_op<'a>(
        &mut self,
        op: ScalarOp,
        args: impl IntoIterator<Item = &'a FormulaExpr>,
        depth: usize,
    ) -> Result<CompiledOperand, IrError> {
        let start = self.code.len();
        let mut dims = [Dimension::Scalar; 3];
        let mut constants = [None; 3];
        for (i, arg) in args.into_iter().enumerate() {
            let operand = self.emit(arg, depth + 1)?;
            dims[i] = operand.dim;
            constants[i] = operand.constant;
        }
        let dim = match op {
            ScalarOp::Neg => dims[0],
            ScalarOp::Binary(op) => binary_dimension(&self.local, op, dims[0], dims[1])?,
            ScalarOp::Call(func) => {
                scalar_builtin_dimension(&self.local, func, &dims[..op.arity()], true)?
            }
        };
        let constant = if constants[..op.arity()].iter().all(Option::is_some) {
            let value = op.eval(constants.map(Option::unwrap_or_default))?;
            self.code.truncate(start);
            self.code.push(Instruction::Immediate(value));
            Some(value)
        } else {
            self.code.push(Instruction::Apply(op));
            None
        };
        Ok(CompiledOperand { dim, constant })
    }
}

/// Collect parameter dependencies directly from a raw formula string.
pub fn collect_formula_dependencies(
    param: &ParamId,
    input: &str,
) -> Result<BTreeSet<ParamId>, IrError> {
    Ok(parse_formula(param, input)?.referenced_params())
}

/// Validate and evaluate every parameter with a `formula` in topological order
/// without mutating `graph`.
///
/// Returns `(evaluation_order, resolved_values)` where `evaluation_order` contains
/// every parameter that carries a formula in deterministic dependency order, and
/// `resolved_values` maps every evaluated parameter to its computed [`IrValue`].
pub fn resolve_formula_values(
    graph: &CanonicalGraph,
) -> Result<(Vec<ParamId>, BTreeMap<ParamId, IrValue>), IrError> {
    let mut parsed = BTreeMap::<&str, FormulaExpr>::new();
    let mut incoming = BTreeMap::<&str, usize>::new();
    let mut dependents = BTreeMap::<&str, Vec<&str>>::new();

    for (name, def) in &graph.parameters {
        let Some(raw_formula) = def.formula.as_deref() else {
            continue;
        };
        let expr = parse_formula(&def.name, raw_formula)?;
        let deps = expr.referenced_params();
        for dep in &deps {
            if !graph.parameters.contains_key(&dep.0) {
                return Err(IrError::DanglingParameter(dep.clone()));
            }
        }
        parsed.insert(name.as_str(), expr);
        incoming.insert(name.as_str(), 0);
    }

    if parsed.is_empty() {
        return Ok((Vec::new(), BTreeMap::new()));
    }

    for (&param_name, expr) in &parsed {
        let deps = expr.referenced_params();
        for dep in deps {
            if dep.0 == param_name {
                return Err(IrError::ParameterCycle {
                    params: vec![ParamId::from(param_name)],
                });
            }
            if let Some((&dep_key, _)) = parsed.get_key_value(dep.0.as_str()) {
                *incoming
                    .get_mut(param_name)
                    .expect("formula parameter registered in incoming map") += 1;
                dependents.entry(dep_key).or_default().push(param_name);
            }
        }
    }

    let topo_order = topological_sort_params(incoming, dependents)?;

    let mut dim_env = BTreeMap::<&str, EvalValue>::new();
    for (name, def) in &graph.parameters {
        if !parsed.contains_key(name.as_str())
            && let Some(val) = ir_value_to_eval_value(def.ir_type, &def.value)?
        {
            dim_env.insert(name.as_str(), val);
        }
    }

    let mut resolved = BTreeMap::<ParamId, IrValue>::new();
    for param_id in &topo_order {
        let def = &graph.parameters[&param_id.0];
        let expr = &parsed[param_id.0.as_str()];
        let computed = eval_expr(&def.name, expr, &dim_env, &graph.parameters, 0)?;
        let ir_value = eval_value_to_ir_value(&def.name, def.ir_type, computed, graph.units)?;
        dim_env.insert(def.name.0.as_str(), computed);
        resolved.insert(param_id.clone(), ir_value);
    }

    Ok((topo_order, resolved))
}

impl CanonicalGraph {
    /// Validate and evaluate all parameter formulas in topological order, writing
    /// each recomputed value back to `ParameterDef.value` using the parameter's
    /// declared `ir_type` and the graph's `UnitSystem`.
    ///
    /// Returns the evaluated formula `ParamId`s in topological execution order.
    pub fn evaluate_formulas(&mut self) -> Result<Vec<ParamId>, IrError> {
        let (order, resolved) = resolve_formula_values(self)?;
        for (param_id, value) in resolved {
            if let Some(def) = self.parameters.get_mut(&param_id.0) {
                def.value = value;
            }
        }
        Ok(order)
    }
}

fn checked_number(value: f64) -> Result<f64, IrError> {
    if value.is_finite() {
        Ok(wire::canonical_zero(value))
    } else {
        Err(IrError::NonFiniteNumber)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct DimValue {
    dim: Dimension,
    canonical: f64,
}

impl DimValue {
    fn checked(dim: Dimension, canonical: f64) -> Result<Self, IrError> {
        Ok(Self {
            dim,
            canonical: checked_number(canonical)?,
        })
    }

    fn from_quantity(q: Quantity) -> Result<Self, IrError> {
        let dim = match q {
            Quantity::Length { .. } => Dimension::Length,
            Quantity::Angle { .. } => Dimension::Angle,
            Quantity::Force { .. } => Dimension::Force,
            Quantity::Pressure { .. } => Dimension::Pressure,
            Quantity::Mass { .. } => Dimension::Mass,
            Quantity::Density { .. } => Dimension::Density,
        };
        Self::checked(dim, q.canonical_value())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum EvalValue {
    Dim(DimValue),
    Vec3Length([f64; 3]),
    Vec3Dir([f64; 3]),
}

impl EvalValue {
    fn dim_name(self) -> &'static str {
        match self {
            Self::Dim(d) => d.dim.as_str(),
            Self::Vec3Length(_) => "vec3_length",
            Self::Vec3Dir(_) => "vec3_dir",
        }
    }

    fn expect_dim(self, param: &ParamId, context: &str) -> Result<DimValue, IrError> {
        match self {
            Self::Dim(d) => Ok(d),
            other => Err(IrError::FormulaDimensionMismatch {
                param: param.clone(),
                message: format!("{context} does not accept {}", other.dim_name()),
            }),
        }
    }
}

fn check_vec3_finite(v: [f64; 3]) -> Result<[f64; 3], IrError> {
    if v.iter().all(|x| x.is_finite()) {
        Ok([
            wire::canonical_zero(v[0]),
            wire::canonical_zero(v[1]),
            wire::canonical_zero(v[2]),
        ])
    } else {
        Err(IrError::NonFiniteNumber)
    }
}

fn ir_value_to_eval_value(ir_type: IrType, value: &IrValue) -> Result<Option<EvalValue>, IrError> {
    match (ir_type, value) {
        (IrType::Scalar, IrValue::Scalar(v)) => {
            Ok(Some(EvalValue::Dim(DimValue::checked(Dimension::Scalar, *v)?)))
        }
        (IrType::Int, IrValue::Int(v)) => Ok(Some(EvalValue::Dim(DimValue::checked(
            Dimension::Scalar,
            *v as f64,
        )?))),
        (
            IrType::Length
            | IrType::Angle
            | IrType::Force
            | IrType::Pressure
            | IrType::Mass
            | IrType::Density,
            IrValue::Quantity(q),
        ) => Ok(Some(EvalValue::Dim(DimValue::from_quantity(*q)?))),
        (IrType::Vec3Length, IrValue::Vec3(v)) => Ok(Some(EvalValue::Vec3Length(check_vec3_finite(*v)?))),
        (IrType::Vec3Dir, IrValue::Vec3(v)) => Ok(Some(EvalValue::Vec3Dir(check_vec3_finite(*v)?))),
        _ => Ok(None),
    }
}

fn eval_value_to_ir_value(
    param: &ParamId,
    target_type: IrType,
    computed: EvalValue,
    units: UnitSystem,
) -> Result<IrValue, IrError> {
    match (target_type, computed) {
        (IrType::Vec3Length, EvalValue::Vec3Length(v)) => Ok(IrValue::Vec3(check_vec3_finite(v)?)),
        (IrType::Vec3Dir, EvalValue::Vec3Dir(v)) => Ok(IrValue::Vec3(check_vec3_finite(v)?)),
        (target, EvalValue::Dim(dim_val)) => dim_value_to_ir_value(param, target, dim_val, units),
        (target, other) => Err(IrError::FormulaDimensionMismatch {
            param: param.clone(),
            message: format!(
                "parameter expects {:?}, but formula evaluates to {}",
                target,
                other.dim_name()
            ),
        }),
    }
}

fn dim_value_to_ir_value(
    param: &ParamId,
    target_type: IrType,
    computed: DimValue,
    units: UnitSystem,
) -> Result<IrValue, IrError> {
    match (target_type, computed.dim) {
        (IrType::Length, Dimension::Length) => Ok(IrValue::Quantity(Quantity::length(
            wire::canonical_zero(computed.canonical / units.length.to_mm()),
            units.length,
        )?)),
        (IrType::Angle, Dimension::Angle) => Ok(IrValue::Quantity(Quantity::angle(
            wire::canonical_zero(computed.canonical / units.angle.to_deg()),
            units.angle,
        )?)),
        (IrType::Force, Dimension::Force) => Ok(IrValue::Quantity(Quantity::force(
            wire::canonical_zero(computed.canonical / units.force.to_newtons()),
            units.force,
        )?)),
        (IrType::Pressure, Dimension::Pressure) => Ok(IrValue::Quantity(Quantity::pressure(
            wire::canonical_zero(computed.canonical / units.pressure.to_mpa()),
            units.pressure,
        )?)),
        (IrType::Mass, Dimension::Mass) => Ok(IrValue::Quantity(Quantity::mass(
            wire::canonical_zero(computed.canonical / units.mass.to_kg()),
            units.mass,
        )?)),
        (IrType::Density, Dimension::Density) => {
            Ok(IrValue::Quantity(Quantity::density(computed.canonical)?))
        }
        (IrType::Scalar, Dimension::Scalar) => Ok(IrValue::Scalar(computed.canonical)),
        (IrType::Int, Dimension::Scalar) => {
            let rounded = computed.canonical.round();
            if (computed.canonical - rounded).abs() > 1e-9
                || rounded < (i64::MIN as f64)
                || rounded >= I64_UPPER_EXCLUSIVE_F64
            {
                return Err(IrError::FormulaEvalError {
                    param: param.clone(),
                    message: format!(
                        "int parameter requires an integral value within i64 range, got {}",
                        computed.canonical
                    ),
                });
            }
            Ok(IrValue::Int(rounded as i64))
        }
        _ => Err(IrError::FormulaDimensionMismatch {
            param: param.clone(),
            message: format!(
                "parameter expects {:?}, but formula evaluates to {}",
                target_type,
                computed.dim.as_str()
            ),
        }),
    }
}

fn eval_expr(
    param: &ParamId,
    expr: &FormulaExpr,
    env: &BTreeMap<&str, EvalValue>,
    all_params: &BTreeMap<String, crate::ParameterDef>,
    depth: usize,
) -> Result<EvalValue, IrError> {
    if depth > MAX_FORMULA_DEPTH {
        return Err(IrError::FormulaParseError {
            param: param.clone(),
            message: format!("formula nesting exceeds limit ({MAX_FORMULA_DEPTH})"),
        });
    }
    match expr {
        FormulaExpr::Scalar(v) => Ok(EvalValue::Dim(DimValue::checked(Dimension::Scalar, *v)?)),
        FormulaExpr::Quantity(q) => Ok(EvalValue::Dim(DimValue::from_quantity(*q)?)),
        FormulaExpr::ConstPi => Ok(EvalValue::Dim(DimValue::checked(Dimension::Scalar, PI)?)),
        FormulaExpr::ConstTau => Ok(EvalValue::Dim(DimValue::checked(Dimension::Scalar, TAU)?)),
        FormulaExpr::ParamRef(dep_id) => {
            if let Some(&val) = env.get(dep_id.0.as_str()) {
                Ok(val)
            } else if let Some(def) = all_params.get(&dep_id.0) {
                Err(IrError::FormulaDimensionMismatch {
                    param: param.clone(),
                    message: format!(
                        "referenced parameter `{}` has non-numeric type {:?}",
                        dep_id, def.ir_type
                    ),
                })
            } else {
                Err(IrError::DanglingParameter(dep_id.clone()))
            }
        }
        FormulaExpr::Unary { op, operand } => {
            let val = eval_expr(param, operand, env, all_params, depth + 1)?;
            match (op, val) {
                (UnaryOp::Plus, v) => Ok(v),
                (UnaryOp::Neg, EvalValue::Dim(d)) => {
                    Ok(EvalValue::Dim(DimValue::checked(d.dim, -d.canonical)?))
                }
                (UnaryOp::Neg, EvalValue::Vec3Length(v)) => {
                    Ok(EvalValue::Vec3Length(check_vec3_finite([-v[0], -v[1], -v[2]])?))
                }
                (UnaryOp::Neg, EvalValue::Vec3Dir(v)) => {
                    Ok(EvalValue::Vec3Dir(check_vec3_finite([-v[0], -v[1], -v[2]])?))
                }
            }
        }
        FormulaExpr::Binary { op, left, right } => {
            let lhs = eval_expr(param, left, env, all_params, depth + 1)?;
            let rhs = eval_expr(param, right, env, all_params, depth + 1)?;
            eval_binary(param, *op, lhs, rhs)
        }
        FormulaExpr::Call { func, args } => {
            let mut vals = Vec::with_capacity(args.len());
            for arg in args {
                vals.push(eval_expr(param, arg, env, all_params, depth + 1)?);
            }
            eval_builtin(param, *func, &vals)
        }
        FormulaExpr::Vec3(components) => {
            let x = eval_expr(param, &components[0], env, all_params, depth + 1)?
                .expect_dim(param, "vector component")?;
            let y = eval_expr(param, &components[1], env, all_params, depth + 1)?
                .expect_dim(param, "vector component")?;
            let z = eval_expr(param, &components[2], env, all_params, depth + 1)?
                .expect_dim(param, "vector component")?;
            match (x.dim, y.dim, z.dim) {
                (Dimension::Length, Dimension::Length, Dimension::Length) => {
                    Ok(EvalValue::Vec3Length(check_vec3_finite([
                        x.canonical,
                        y.canonical,
                        z.canonical,
                    ])?))
                }
                (Dimension::Scalar, Dimension::Scalar, Dimension::Scalar) => {
                    Ok(EvalValue::Vec3Dir(check_vec3_finite([
                        x.canonical,
                        y.canonical,
                        z.canonical,
                    ])?))
                }
                _ => Err(IrError::FormulaDimensionMismatch {
                    param: param.clone(),
                    message: format!(
                        "vector components must all be length or all scalar, got [{}, {}, {}]",
                        x.dim.as_str(),
                        y.dim.as_str(),
                        z.dim.as_str()
                    ),
                }),
            }
        }
    }
}

fn eval_binary(
    param: &ParamId,
    op: BinaryOp,
    lhs: EvalValue,
    rhs: EvalValue,
) -> Result<EvalValue, IrError> {
    use EvalValue::{Dim, Vec3Dir, Vec3Length};

    match (op, lhs, rhs) {
        (_, Dim(a), Dim(b)) => eval_dim_binary(param, op, a, b).map(Dim),
        (BinaryOp::Add, Vec3Dir(a), Vec3Dir(b)) => check_vec3_finite(add3(a, b)).map(Vec3Dir),
        (BinaryOp::Add, Vec3Length(a), Vec3Length(b)) => {
            check_vec3_finite(add3(a, b)).map(Vec3Length)
        }
        (BinaryOp::Sub, Vec3Dir(a), Vec3Dir(b)) => check_vec3_finite(sub3(a, b)).map(Vec3Dir),
        (BinaryOp::Sub, Vec3Length(a), Vec3Length(b)) => {
            check_vec3_finite(sub3(a, b)).map(Vec3Length)
        }
        (BinaryOp::Mul, Vec3Dir(v), Dim(s)) | (BinaryOp::Mul, Dim(s), Vec3Dir(v)) => match s.dim {
            Dimension::Scalar => check_vec3_finite(scale3(v, s.canonical)).map(Vec3Dir),
            Dimension::Length => check_vec3_finite(scale3(v, s.canonical)).map(Vec3Length),
            _ => Err(binary_dimension_mismatch(param, op, lhs, rhs)),
        },
        (BinaryOp::Mul, Vec3Length(v), Dim(s)) | (BinaryOp::Mul, Dim(s), Vec3Length(v))
            if s.dim == Dimension::Scalar =>
        {
            check_vec3_finite(scale3(v, s.canonical)).map(Vec3Length)
        }
        (BinaryOp::Div, Vec3Dir(v), Dim(s)) if s.dim == Dimension::Scalar => {
            divide_vec3(v, s.canonical).map(Vec3Dir)
        }
        (BinaryOp::Div, Vec3Length(v), Dim(s)) => match s.dim {
            Dimension::Scalar => divide_vec3(v, s.canonical).map(Vec3Length),
            Dimension::Length => divide_vec3(v, s.canonical).map(Vec3Dir),
            _ => Err(binary_dimension_mismatch(param, op, lhs, rhs)),
        },
        _ => Err(binary_dimension_mismatch(param, op, lhs, rhs)),
    }
}

fn divide_vec3(vector: [f64; 3], divisor: f64) -> Result<[f64; 3], IrError> {
    if divisor == 0.0 {
        return Err(IrError::DivisionByZero);
    }
    check_vec3_finite(vector.map(|component| component / divisor))
}

fn binary_dimension_mismatch(
    param: &ParamId,
    op: BinaryOp,
    lhs: EvalValue,
    rhs: EvalValue,
) -> IrError {
    let symbol = match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
    };
    IrError::FormulaDimensionMismatch {
        param: param.clone(),
        message: format!(
            "cannot evaluate {} {symbol} {}",
            lhs.dim_name(),
            rhs.dim_name(),
        ),
    }
}

fn eval_dim_binary(
    param: &ParamId,
    op: BinaryOp,
    lhs: DimValue,
    rhs: DimValue,
) -> Result<DimValue, IrError> {
    let dim = binary_dimension(param, op, lhs.dim, rhs.dim)?;
    DimValue::checked(dim, eval_scalar_binary(op, lhs.canonical, rhs.canonical)?)
}

fn binary_dimension(
    param: &ParamId,
    op: BinaryOp,
    lhs: Dimension,
    rhs: Dimension,
) -> Result<Dimension, IrError> {
    use Dimension::Scalar;
    match (op, lhs, rhs) {
        (BinaryOp::Add | BinaryOp::Sub, a, b) if a == b => Ok(a),
        (BinaryOp::Mul, Scalar, d) | (BinaryOp::Mul | BinaryOp::Div, d, Scalar) => Ok(d),
        (BinaryOp::Div, a, b) if a == b => Ok(Scalar),
        _ => Err(IrError::FormulaDimensionMismatch {
            param: param.clone(),
            message: format!(
                "cannot apply {op:?} to {} and {}",
                lhs.as_str(),
                rhs.as_str()
            ),
        }),
    }
}

fn eval_scalar_binary(op: BinaryOp, lhs: f64, rhs: f64) -> Result<f64, IrError> {
    match op {
        BinaryOp::Add => Ok(lhs + rhs),
        BinaryOp::Sub => Ok(lhs - rhs),
        BinaryOp::Mul => Ok(lhs * rhs),
        BinaryOp::Div if rhs == 0.0 => Err(IrError::DivisionByZero),
        BinaryOp::Div => Ok(lhs / rhs),
    }
}

fn scalar_builtin_dimension(
    param: &ParamId,
    func: BuiltinFunc,
    dims: &[Dimension],
    allow_scalar_radians: bool,
) -> Result<Dimension, IrError> {
    use BuiltinFunc::*;
    use Dimension::{Angle, Scalar};
    match (func, dims) {
        (Abs, &[x]) => Ok(x),
        (Min | Max, &[a, b]) if a == b => Ok(a),
        (Atan2, &[a, b]) if a == b => Ok(Angle),
        (Clamp, &[x, lo, hi]) if x == lo && x == hi => Ok(x),
        (Sin | Cos | Tan, [Angle]) => Ok(Scalar),
        (Sin | Cos | Tan, [Scalar]) if allow_scalar_radians => Ok(Scalar),
        (Asin | Acos | Atan, [Scalar]) => Ok(Angle),
        (Sqrt | Exp | Ln | Floor | Ceil, [Scalar]) | (Pow, [Scalar, Scalar]) => Ok(Scalar),
        _ => {
            let dims: Vec<_> = dims.iter().map(|dim| dim.as_str()).collect();
            Err(IrError::FormulaDimensionMismatch {
                param: param.clone(),
                message: format!("{}() does not accept ({})", func.as_str(), dims.join(", ")),
            })
        }
    }
}

// Angle inputs to trigonometric functions and angle results are in radians.
fn eval_scalar_builtin(func: BuiltinFunc, [x, y, z]: [f64; 3]) -> Result<f64, IrError> {
    use BuiltinFunc::*;
    let domain_error = |message| IrError::FormulaDomainError {
        operation: func.as_str(),
        message,
    };
    Ok(match func {
        Min => x.min(y),
        Max => x.max(y),
        Abs => x.abs(),
        Sqrt if x < 0.0 => return Err(domain_error("input must be nonnegative")),
        Sqrt => x.sqrt(),
        Sin => x.sin(),
        Cos => x.cos(),
        Tan if x.cos().abs() < 1e-15 => return Err(IrError::DivisionByZero),
        Tan => x.tan(),
        Asin | Acos if !(-1.0..=1.0).contains(&x) => {
            return Err(domain_error("input must be in [-1, 1]"));
        }
        Asin => x.asin(),
        Acos => x.acos(),
        Atan => x.atan(),
        Atan2 => x.atan2(y),
        Pow => x.powf(y),
        Exp => x.exp(),
        Ln if x <= 0.0 => return Err(domain_error("input must be positive")),
        Ln => x.ln(),
        Floor => x.floor(),
        Ceil => x.ceil(),
        Clamp if y > z => return Err(domain_error("lower bound exceeds upper bound")),
        Clamp => x.clamp(y, z),
        Dot | Cross | Norm | Normalize | Dist | RotateVec => {
            unreachable!("scalar function dimensions were checked")
        }
    })
}

fn check_builtin_arity(param: &ParamId, func: BuiltinFunc, count: usize) -> Result<(), IrError> {
    if count == func.arity() {
        Ok(())
    } else {
        Err(IrError::FormulaParseError {
            param: param.clone(),
            message: format!(
                "function `{}` expects {} argument(s), got {count}",
                func.as_str(),
                func.arity(),
            ),
        })
    }
}

fn eval_builtin(
    param: &ParamId,
    func: BuiltinFunc,
    args: &[EvalValue],
) -> Result<EvalValue, IrError> {
    use EvalValue::{Dim, Vec3Dir, Vec3Length};

    check_builtin_arity(param, func, args.len())?;
    if args.iter().all(|arg| matches!(arg, Dim(_))) {
        let mut dims = [Dimension::Scalar; 3];
        let mut values = [0.0; 3];
        for (i, arg) in args.iter().enumerate() {
            let d = arg.expect_dim(param, func.as_str())?;
            dims[i] = d.dim;
            values[i] = d.canonical;
        }
        let dim = scalar_builtin_dimension(param, func, &dims[..args.len()], false)?;
        // Preserve the graph's canonical degrees. The shared numerical operations
        // take radians for trig and return radians for inverse trig.
        if matches!(func, BuiltinFunc::Sin | BuiltinFunc::Cos | BuiltinFunc::Tan) {
            values[0] = values[0].to_radians();
        }
        let mut value = eval_scalar_builtin(func, values).map_err(|error| match error {
            IrError::FormulaDomainError { operation, message } => IrError::FormulaEvalError {
                param: param.clone(),
                message: format!("{operation}() domain error: {message}"),
            },
            other => other,
        })?;
        if matches!(
            func,
            BuiltinFunc::Asin | BuiltinFunc::Acos | BuiltinFunc::Atan | BuiltinFunc::Atan2
        ) {
            value = value.to_degrees();
        }
        return DimValue::checked(dim, value).map(Dim);
    }
    match (func, args) {
        (BuiltinFunc::Dot, [Vec3Dir(a), Vec3Dir(b)]) => {
            DimValue::checked(Dimension::Scalar, dot3(*a, *b)).map(Dim)
        }
        (BuiltinFunc::Dot, [Vec3Dir(a), Vec3Length(b)] | [Vec3Length(a), Vec3Dir(b)]) => {
            DimValue::checked(Dimension::Length, dot3(*a, *b)).map(Dim)
        }
        (BuiltinFunc::Cross, [Vec3Dir(a), Vec3Dir(b)]) => {
            check_vec3_finite(cross3(*a, *b)).map(Vec3Dir)
        }
        (BuiltinFunc::Cross, [Vec3Dir(a), Vec3Length(b)] | [Vec3Length(a), Vec3Dir(b)]) => {
            check_vec3_finite(cross3(*a, *b)).map(Vec3Length)
        }
        (BuiltinFunc::Norm, [Vec3Dir(v)]) => {
            DimValue::checked(Dimension::Scalar, norm3(*v)).map(Dim)
        }
        (BuiltinFunc::Norm, [Vec3Length(v)]) => {
            DimValue::checked(Dimension::Length, norm3(*v)).map(Dim)
        }
        (BuiltinFunc::Normalize, [Vec3Dir(v) | Vec3Length(v)]) => {
            let scaled = scale_nonzero_vec3(param, "normalize() input", *v)?;
            let unit = normalize3(scaled).map_err(|err| spatial_formula_error(param, func, err))?;
            check_vec3_finite(unit).map(Vec3Dir)
        }
        (BuiltinFunc::Dist, [Vec3Dir(a), Vec3Dir(b)]) => {
            DimValue::checked(Dimension::Scalar, dist3(*a, *b)).map(Dim)
        }
        (BuiltinFunc::Dist, [Vec3Length(a), Vec3Length(b)]) => {
            DimValue::checked(Dimension::Length, dist3(*a, *b)).map(Dim)
        }
        (BuiltinFunc::RotateVec, [Vec3Dir(v) | Vec3Length(v), Vec3Dir(axis), Dim(angle)])
            if angle.dim == Dimension::Angle =>
        {
            let axis = scale_nonzero_vec3(param, "rotate_vec() axis", *axis)?;
            let rotation = Mat3::from_axis_angle(axis, angle.canonical.to_radians())
                .map_err(|err| spatial_formula_error(param, func, err))?;
            let rotated = check_vec3_finite(rotation.mul_vec(*v))?;
            if matches!(args[0], Vec3Dir(_)) {
                Ok(Vec3Dir(rotated))
            } else {
                Ok(Vec3Length(rotated))
            }
        }
        _ => {
            let dims: Vec<_> = args.iter().map(|arg| arg.dim_name()).collect();
            Err(IrError::FormulaDimensionMismatch {
                param: param.clone(),
                message: format!("{}() does not accept ({})", func.as_str(), dims.join(", ")),
            })
        }
    }
}

fn scale_nonzero_vec3(
    param: &ParamId,
    context: &str,
    vector: [f64; 3],
) -> Result<[f64; 3], IrError> {
    // Direction is independent of magnitude. Scaling keeps any nonzero
    // formula vector above the shared geometric tolerance during normalization.
    let max = vector.into_iter().map(f64::abs).fold(0.0, f64::max);
    if max == 0.0 {
        return Err(IrError::FormulaEvalError {
            param: param.clone(),
            message: format!("{context} must be a nonzero vector"),
        });
    }
    Ok(vector.map(|component| component / max))
}

fn spatial_formula_error(param: &ParamId, func: BuiltinFunc, err: SpatialError) -> IrError {
    match err {
        SpatialError::NonFiniteNumber => IrError::NonFiniteNumber,
        _ => IrError::FormulaEvalError {
            param: param.clone(),
            message: format!("{}() failed: {err}", func.as_str()),
        },
    }
}

fn topological_sort_params<'a>(
    mut incoming: BTreeMap<&'a str, usize>,
    dependents: BTreeMap<&'a str, Vec<&'a str>>,
) -> Result<Vec<ParamId>, IrError> {
    let mut ready: BTreeSet<&'a str> = incoming
        .iter()
        .filter_map(|(&id, &count)| (count == 0).then_some(id))
        .collect();
    let mut order = Vec::with_capacity(incoming.len());

    while let Some(id) = ready.pop_first() {
        order.push(ParamId::from(id));
        if let Some(children) = dependents.get(id) {
            for &child in children {
                let count = incoming
                    .get_mut(child)
                    .expect("dependent parameter has in-degree entry");
                *count -= 1;
                if *count == 0 {
                    ready.insert(child);
                }
            }
        }
    }

    if order.len() == incoming.len() {
        Ok(order)
    } else {
        let cycle_params: Vec<ParamId> = incoming
            .into_iter()
            .filter_map(|(id, count)| (count > 0).then_some(ParamId::from(id)))
            .collect();
        Err(IrError::ParameterCycle {
            params: cycle_params,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Ident(String),
    StringLit(String),
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
}

fn tokenize(param: &ParamId, input: &str) -> Result<Vec<Token>, IrError> {
    let bytes = input.as_bytes();
    let mut idx = 0;
    let mut tokens = Vec::new();

    while idx < bytes.len() {
        let b = bytes[idx];
        if b.is_ascii_whitespace() {
            idx += 1;
            continue;
        }
        if tokens.len() >= MAX_FORMULA_TOKENS {
            return Err(IrError::FormulaParseError {
                param: param.clone(),
                message: format!("formula exceeds maximum token limit ({MAX_FORMULA_TOKENS})"),
            });
        }
        match b {
            b'+' => {
                tokens.push(Token::Plus);
                idx += 1;
            }
            b'-' => {
                tokens.push(Token::Minus);
                idx += 1;
            }
            b'*' => {
                tokens.push(Token::Star);
                idx += 1;
            }
            b'/' => {
                tokens.push(Token::Slash);
                idx += 1;
            }
            b'(' => {
                tokens.push(Token::LParen);
                idx += 1;
            }
            b')' => {
                tokens.push(Token::RParen);
                idx += 1;
            }
            b'[' => {
                tokens.push(Token::LBracket);
                idx += 1;
            }
            b']' => {
                tokens.push(Token::RBracket);
                idx += 1;
            }
            b',' => {
                tokens.push(Token::Comma);
                idx += 1;
            }
            b'"' => {
                idx += 1;
                let mut value = String::new();
                let mut closed = false;
                while idx < bytes.len() {
                    let c = bytes[idx];
                    if c == b'"' {
                        idx += 1;
                        closed = true;
                        break;
                    }
                    if c == b'\\' {
                        idx += 1;
                        if idx >= bytes.len() {
                            return Err(IrError::FormulaParseError {
                                param: param.clone(),
                                message: "unterminated escape sequence in string literal".to_owned(),
                            });
                        }
                        let escaped = match bytes[idx] {
                            b'"' => '"',
                            b'\\' => '\\',
                            b'n' => '\n',
                            b't' => '\t',
                            b'r' => '\r',
                            other => other as char,
                        };
                        value.push(escaped);
                        idx += 1;
                    } else {
                        let ch = input[idx..].chars().next().unwrap_or('?');
                        value.push(ch);
                        idx += ch.len_utf8();
                    }
                }
                if !closed {
                    return Err(IrError::FormulaParseError {
                        param: param.clone(),
                        message: "unterminated string literal".to_owned(),
                    });
                }
                tokens.push(Token::StringLit(value));
            }
            b'0'..=b'9'
            | b'.'
                if b != b'.'
                    || (idx + 1 < bytes.len() && bytes[idx + 1].is_ascii_digit()) =>
            {
                let start = idx;
                while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                    idx += 1;
                }
                if idx < bytes.len() && bytes[idx] == b'.' {
                    idx += 1;
                    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                        idx += 1;
                    }
                }
                if idx < bytes.len() && matches!(bytes[idx], b'e' | b'E') {
                    let exp_start = idx;
                    let mut look = idx + 1;
                    if look < bytes.len() && matches!(bytes[look], b'+' | b'-') {
                        look += 1;
                    }
                    if look < bytes.len() && bytes[look].is_ascii_digit() {
                        idx = look + 1;
                        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                            idx += 1;
                        }
                    } else {
                        idx = exp_start;
                    }
                }
                let slice = &input[start..idx];
                let num: f64 = slice.parse().map_err(|_| IrError::FormulaParseError {
                    param: param.clone(),
                    message: format!("invalid number literal `{slice}`"),
                })?;
                if !num.is_finite() {
                    return Err(IrError::NonFiniteNumber);
                }
                tokens.push(Token::Number(num));
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = idx;
                idx += 1;
                while idx < bytes.len()
                    && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_')
                {
                    idx += 1;
                }
                tokens.push(Token::Ident(input[start..idx].to_owned()));
            }
            _ => {
                let ch = input[idx..].chars().next().unwrap_or('?');
                return Err(IrError::FormulaParseError {
                    param: param.clone(),
                    message: format!("unexpected character `{ch}` at byte {idx}"),
                });
            }
        }
    }

    Ok(tokens)
}

enum ParsedUnit {
    Length(LengthUnit),
    Angle(AngleUnit),
    Force(ForceUnit),
    Pressure(PressureUnit),
    Mass(MassUnit),
}

fn parse_unit(ident: &str) -> Option<ParsedUnit> {
    match ident {
        "mm" => Some(ParsedUnit::Length(LengthUnit::Mm)),
        "cm" => Some(ParsedUnit::Length(LengthUnit::Cm)),
        "m" => Some(ParsedUnit::Length(LengthUnit::M)),
        "in" => Some(ParsedUnit::Length(LengthUnit::In)),
        "um" => Some(ParsedUnit::Length(LengthUnit::Um)),
        "ft" => Some(ParsedUnit::Length(LengthUnit::Ft)),
        "deg" => Some(ParsedUnit::Angle(AngleUnit::Deg)),
        "rad" => Some(ParsedUnit::Angle(AngleUnit::Rad)),
        "N" => Some(ParsedUnit::Force(ForceUnit::N)),
        "kN" => Some(ParsedUnit::Force(ForceUnit::Kn)),
        "Pa" => Some(ParsedUnit::Pressure(PressureUnit::Pa)),
        "MPa" => Some(ParsedUnit::Pressure(PressureUnit::Mpa)),
        "g" => Some(ParsedUnit::Mass(MassUnit::G)),
        "kg" => Some(ParsedUnit::Mass(MassUnit::Kg)),
        _ => None,
    }
}

fn build_quantity(value: f64, unit: ParsedUnit) -> Result<Quantity, IrError> {
    match unit {
        ParsedUnit::Length(u) => Quantity::length(value, u),
        ParsedUnit::Angle(u) => Quantity::angle(value, u),
        ParsedUnit::Force(u) => Quantity::force(value, u),
        ParsedUnit::Pressure(u) => Quantity::pressure(value, u),
        ParsedUnit::Mass(u) => Quantity::mass(value, u),
    }
}

struct Parser<'a> {
    param: &'a ParamId,
    tokens: &'a [Token],
    pos: usize,
    node_count: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn check_depth(&self, depth: usize) -> Result<(), IrError> {
        if depth > MAX_FORMULA_DEPTH {
            return Err(IrError::FormulaParseError {
                param: self.param.clone(),
                message: format!("formula nesting exceeds limit ({MAX_FORMULA_DEPTH})"),
            });
        }
        Ok(())
    }

    fn alloc_node(&mut self) -> Result<(), IrError> {
        self.node_count += 1;
        if self.node_count > MAX_FORMULA_NODES {
            return Err(IrError::FormulaParseError {
                param: self.param.clone(),
                message: format!("formula exceeds maximum AST node limit ({MAX_FORMULA_NODES})"),
            });
        }
        Ok(())
    }

    fn parse_expr(&mut self, depth: usize) -> Result<(FormulaExpr, usize), IrError> {
        self.check_depth(depth)?;
        self.parse_additive(depth)
    }

    fn parse_additive(&mut self, depth: usize) -> Result<(FormulaExpr, usize), IrError> {
        let (mut left, mut left_h) = self.parse_multiplicative(depth)?;
        while let Some(op) = match self.peek() {
            Some(Token::Plus) => Some(BinaryOp::Add),
            Some(Token::Minus) => Some(BinaryOp::Sub),
            _ => None,
        } {
            self.next();
            let (right, right_h) = self.parse_multiplicative(depth)?;
            let height = left_h.max(right_h) + 1;
            self.check_depth(height)?;
            self.alloc_node()?;
            left = FormulaExpr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
            left_h = height;
        }
        Ok((left, left_h))
    }

    fn parse_multiplicative(&mut self, depth: usize) -> Result<(FormulaExpr, usize), IrError> {
        let (mut left, mut left_h) = self.parse_unary(depth)?;
        while let Some(op) = match self.peek() {
            Some(Token::Star) => Some(BinaryOp::Mul),
            Some(Token::Slash) => Some(BinaryOp::Div),
            _ => None,
        } {
            self.next();
            let (right, right_h) = self.parse_unary(depth)?;
            let height = left_h.max(right_h) + 1;
            self.check_depth(height)?;
            self.alloc_node()?;
            left = FormulaExpr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
            left_h = height;
        }
        Ok((left, left_h))
    }

    fn parse_unary(&mut self, depth: usize) -> Result<(FormulaExpr, usize), IrError> {
        self.check_depth(depth)?;
        match self.peek() {
            Some(Token::Plus) => {
                self.next();
                let (operand, operand_h) = self.parse_unary(depth + 1)?;
                let height = operand_h + 1;
                self.check_depth(height)?;
                self.alloc_node()?;
                Ok((
                    FormulaExpr::Unary {
                        op: UnaryOp::Plus,
                        operand: Box::new(operand),
                    },
                    height,
                ))
            }
            Some(Token::Minus) => {
                self.next();
                let (operand, operand_h) = self.parse_unary(depth + 1)?;
                let height = operand_h + 1;
                self.check_depth(height)?;
                self.alloc_node()?;
                Ok((
                    FormulaExpr::Unary {
                        op: UnaryOp::Neg,
                        operand: Box::new(operand),
                    },
                    height,
                ))
            }
            _ => self.parse_primary(depth),
        }
    }

    fn parse_primary(&mut self, depth: usize) -> Result<(FormulaExpr, usize), IrError> {
        self.check_depth(depth)?;
        let Some(token) = self.next() else {
            return Err(IrError::FormulaParseError {
                param: self.param.clone(),
                message: "unexpected end of formula".to_owned(),
            });
        };
        match token {
            Token::Number(value) => {
                self.alloc_node()?;
                if let Some(Token::Ident(unit_name)) = self.peek()
                    && let Some(unit) = parse_unit(unit_name)
                {
                    self.next();
                    return Ok((FormulaExpr::Quantity(build_quantity(*value, unit)?), 0));
                }
                Ok((FormulaExpr::Scalar(*value), 0))
            }
            Token::Ident(name) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.next(); // consume '('
                    if name == "param" {
                        let Some(Token::StringLit(param_name)) = self.next() else {
                            return Err(IrError::FormulaParseError {
                                param: self.param.clone(),
                                message: "param() expects a quoted parameter name".to_owned(),
                            });
                        };
                        if !matches!(self.next(), Some(Token::RParen)) {
                            return Err(IrError::FormulaParseError {
                                param: self.param.clone(),
                                message: "expected `)` after param(...)".to_owned(),
                            });
                        }
                        self.alloc_node()?;
                        return Ok((FormulaExpr::ParamRef(ParamId(param_name.clone())), 0));
                    }
                    let Some(func) = BuiltinFunc::parse_formula_name(name) else {
                        return Err(IrError::FormulaParseError {
                            param: self.param.clone(),
                            message: format!("unknown function `{name}`"),
                        });
                    };
                    let mut args = Vec::new();
                    let mut max_arg_h = 0usize;
                    if !matches!(self.peek(), Some(Token::RParen)) {
                        loop {
                            let (arg, arg_h) = self.parse_expr(depth + 1)?;
                            max_arg_h = max_arg_h.max(arg_h);
                            args.push(arg);
                            match self.peek() {
                                Some(Token::Comma) => {
                                    self.next();
                                }
                                Some(Token::RParen) => break,
                                _ => {
                                    return Err(IrError::FormulaParseError {
                                        param: self.param.clone(),
                                        message: format!(
                                            "expected `,` or `)` in call to `{name}`"
                                        ),
                                    });
                                }
                            }
                        }
                    }
                    self.next(); // consume ')'
                    check_builtin_arity(self.param, func, args.len())?;
                    let height = max_arg_h + 1;
                    self.check_depth(height)?;
                    self.alloc_node()?;
                    Ok((FormulaExpr::Call { func, args }, height))
                } else {
                    self.alloc_node()?;
                    let (expr, value) = match name.as_str() {
                        "pi" | "PI" => (FormulaExpr::ConstPi, PI),
                        "tau" | "TAU" => (FormulaExpr::ConstTau, TAU),
                        _ => return Ok((FormulaExpr::ParamRef(ParamId(name.clone())), 0)),
                    };
                    if let Some(Token::Ident(unit_name)) = self.peek()
                        && let Some(unit) = parse_unit(unit_name)
                    {
                        self.next();
                        return Ok((FormulaExpr::Quantity(build_quantity(value, unit)?), 0));
                    }
                    Ok((expr, 0))
                }
            }
            Token::LParen => {
                let (inner, inner_h) = self.parse_expr(depth + 1)?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(IrError::FormulaParseError {
                        param: self.param.clone(),
                        message: "missing closing `)`".to_owned(),
                    });
                }
                Ok((inner, inner_h))
            }
            Token::LBracket => {
                let (x, x_h) = self.parse_expr(depth + 1)?;
                if !matches!(self.next(), Some(Token::Comma)) {
                    return Err(IrError::FormulaParseError {
                        param: self.param.clone(),
                        message: "expected `,` after first vector component".to_owned(),
                    });
                }
                let (y, y_h) = self.parse_expr(depth + 1)?;
                if !matches!(self.next(), Some(Token::Comma)) {
                    return Err(IrError::FormulaParseError {
                        param: self.param.clone(),
                        message: "expected `,` after second vector component".to_owned(),
                    });
                }
                let (z, z_h) = self.parse_expr(depth + 1)?;
                if !matches!(self.next(), Some(Token::RBracket)) {
                    return Err(IrError::FormulaParseError {
                        param: self.param.clone(),
                        message: "missing closing `]` in vector formula".to_owned(),
                    });
                }
                let height = x_h.max(y_h).max(z_h) + 1;
                self.check_depth(height)?;
                self.alloc_node()?;
                Ok((FormulaExpr::Vec3([Box::new(x), Box::new(y), Box::new(z)]), height))
            }
            other => Err(IrError::FormulaParseError {
                param: self.param.clone(),
                message: format!("unexpected token `{other:?}`"),
            }),
        }
    }
}
