//! Compile-time bounds protect implicit conversions. Runtime integer operations
//! still check their actual operands, including when subtracting counters.
use super::{Binary, Break, Number, Numeric, Unary};
use verlet_core::{ScalarType, Value};

impl Numeric {
    pub(super) fn scalar(ty: ScalarType) -> Self {
        match ty {
            ScalarType::U8 => Self::Integer(u8::MAX.into()),
            ScalarType::U16 => Self::Integer(u16::MAX.into()),
            ScalarType::U32 => Self::Integer(u32::MAX.into()),
            ScalarType::U64 => Self::Integer(u64::MAX.into()),
            ScalarType::I8 => Self::Integer(i8::MIN.unsigned_abs().into()),
            ScalarType::I16 => Self::Integer(i16::MIN.unsigned_abs().into()),
            ScalarType::I32 => Self::Integer(i32::MIN.unsigned_abs().into()),
            ScalarType::F32 => Self::Float,
            ScalarType::Bool => unreachable!("boolean inputs are rejected during compilation"),
        }
    }

    pub(super) fn implicit_float(self) -> Result<Self, String> {
        if matches!(self, Self::Integer(bound) if bound > 1 << 53) {
            Err("use float(x) to convert a potentially inexact integer".into())
        } else {
            Ok(Self::Float)
        }
    }

    pub(super) fn combine(self, op: Binary, rhs: Self) -> Result<Self, String> {
        match (self, rhs) {
            (Self::Integer(a), Self::Integer(b)) if !matches!(op, Binary::Divide) => {
                Ok(Self::Integer(if matches!(op, Binary::Multiply) {
                    a.saturating_mul(b)
                } else {
                    a.saturating_add(b)
                }))
            }
            _ => {
                self.implicit_float()?;
                rhs.implicit_float()
            }
        }
    }
}

impl Number {
    pub(super) fn numeric(self) -> Numeric {
        match self {
            Self::Integer(x) => Numeric::Integer(x.unsigned_abs()),
            Self::Float(_) => Numeric::Float,
        }
    }

    pub(super) fn finite(x: f64) -> Result<Self, Break> {
        if x.is_finite() {
            Ok(Self::Float(x))
        } else {
            Err(Break::NonFinite)
        }
    }

    pub(super) fn as_float(self) -> f64 {
        match self {
            Self::Integer(x) => x as f64,
            Self::Float(x) => x,
        }
    }

    pub(super) fn read(ty: ScalarType, value: &Value) -> Option<Result<Self, Break>> {
        Some(match (ty, value) {
            (ScalarType::U8, Value::U8(v)) => Ok(Self::Integer((*v).into())),
            (ScalarType::U16, Value::U16(v)) => Ok(Self::Integer((*v).into())),
            (ScalarType::U32, Value::U32(v)) => Ok(Self::Integer((*v).into())),
            (ScalarType::U64, Value::U64(v)) => Ok(Self::Integer((*v).into())),
            (ScalarType::I8, Value::I8(v)) => Ok(Self::Integer((*v).into())),
            (ScalarType::I16, Value::I16(v)) => Ok(Self::Integer((*v).into())),
            (ScalarType::I32, Value::I32(v)) => Ok(Self::Integer((*v).into())),
            (ScalarType::F32, Value::F32(v)) => Self::finite((*v).into()),
            _ => return None,
        })
    }

    pub(super) fn unary(self, op: Unary) -> Result<Self, Break> {
        match (op, self) {
            (Unary::Float, x) => Ok(Self::Float(x.as_float())),
            (Unary::Convert(factor), x) => Self::finite(x.as_float() * factor),
            (Unary::Negate, Self::Integer(x)) => {
                x.checked_neg().map(Self::Integer).ok_or(Break::Overflow)
            }
            (Unary::Absolute, Self::Integer(x)) => {
                x.checked_abs().map(Self::Integer).ok_or(Break::Overflow)
            }
            (Unary::Negate, Self::Float(x)) => Ok(Self::Float(-x)),
            (Unary::Absolute, Self::Float(x)) => Ok(Self::Float(x.abs())),
        }
    }

    pub(super) fn binary(self, op: Binary, rhs: Self) -> Result<Self, Break> {
        if let (Self::Integer(a), Self::Integer(b)) = (self, rhs) {
            let value = match op {
                Binary::Add | Binary::Offset => a.checked_add(b),
                Binary::Subtract => a.checked_sub(b),
                Binary::Multiply => a.checked_mul(b),
                Binary::Divide => return Self::finite(self.as_float() / rhs.as_float()),
            };
            return value.map(Self::Integer).ok_or(Break::Overflow);
        }
        let (a, b) = (self.as_float(), rhs.as_float());
        Self::finite(match op {
            Binary::Add | Binary::Offset => a + b,
            Binary::Subtract => a - b,
            Binary::Multiply => a * b,
            Binary::Divide => a / b,
        })
    }
}
