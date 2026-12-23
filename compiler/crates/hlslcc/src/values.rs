//! DXBC temporaries hold untyped lanes. Track immutable typed Metal values per lane
//! so moves and swizzles need no storage and reinterpretations preserve the bits.
use anyhow::{Result, bail, ensure};
use dxbc::shex::{ComponentSelect as Select, Operand, OperandIndex::Imm32, RegisterType as Reg};
use std::fmt::{self, Display, Write};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum Type {
    Float,
    Uint,
    Int,
}
impl Type {
    pub fn vector(self, width: usize) -> &'static str {
        let names = match self {
            Self::Uint => ["uint", "uint2", "uint3", "uint4"],
            Self::Float => ["float", "float2", "float3", "float4"],
            Self::Int => ["int", "int2", "int3", "int4"],
        };
        names[width - 1]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Symbol {
    GridId,
    GroupId,
    LocalId,
    BufferRow,
    Sin,
    Cos,
    Left,
    Right,
    Quotient,
    Remainder,
    Residency,
    Record,
    VertexId,
    InstanceId,
    DrawInstance,
    FrontFacing,
    SampleId,
    PrimitiveId,
    Layer,
    Coverage,
}
impl fmt::Display for Symbol {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::GridId => "tid",
            Self::GroupId => "group_id",
            Self::LocalId => "local_id",
            Self::BufferRow => "cb",
            Self::Sin => "sin",
            Self::Cos => "cos",
            Self::Left => "left",
            Self::Right => "right",
            Self::Quotient => "quot",
            Self::Remainder => "rem",
            Self::Residency => "mapped",
            Self::Record => "record",
            Self::VertexId => "vertex_id",
            Self::InstanceId => "instance_id",
            Self::DrawInstance => "unity_instance",
            Self::FrontFacing => "front_facing",
            Self::SampleId => "sample_id",
            Self::PrimitiveId => "primitive_id",
            Self::Layer => "render_target_array_index",
            Self::Coverage => "sample_mask",
        })
    }
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Base {
    Input(u32, bool),
    Flat(u32),
    Constant(u32, u32),
    Thread(Symbol),
    GroupIndex,
    Builtin(Symbol),
    Result { id: u32, uniform: bool, width: u8 },
    ArrayChoice { group: u32, index: u16, width: u8 },
    Head { id: u32, uniform: bool },
    Named(u32, Symbol),
    Merge(u32),
}

impl fmt::Display for Base {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(i, false) | Self::Flat(i) => write!(out, "in.v{i}"),
            Self::Input(i, true) => write!(out, "in.v{i}.interpolate_at_center()"),
            Self::Constant(slot, row) => {
                out.write_char('b')?;
                slot.fmt(out)?;
                out.write_char('[')?;
                row.fmt(out)?;
                out.write_char(']')
            }
            Self::Thread(name) => name.fmt(out),
            Self::GroupIndex => out.write_str("gi"),
            Self::Builtin(Symbol::FrontFacing) => out.write_str("(0u - uint(sys_front_facing))"),
            Self::Builtin(name) => write!(out, "sys_{name}"),
            Self::Named(id, op) => write!(out, "{op}{id}"),
            Self::Merge(n) => {
                out.write_char('m')?;
                n.fmt(out)
            }
            Self::Result { id, .. } => {
                out.write_char('v')?;
                id.fmt(out)
            }
            Self::Head { id, .. } => write!(out, "h{id}"),
            Self::ArrayChoice { group, index, .. } => write!(out, "s{group}_{index}"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lane {
    Literal(u32),
    Value {
        ty: Type,
        base: Base,
        component: Option<u8>,
    },
}

impl Lane {
    pub fn result_id(self) -> Option<u32> {
        match self {
            Self::Value {
                base: Base::Result { id, .. },
                ..
            } => Some(id),
            _ => None,
        }
    }

    // Fragment derivatives need agreement within one primitive's quad.
    // Compute barriers need the whole workgroup. Flat inputs and face
    // orientation occur only in fragment programs.
    pub fn uniform(&self) -> bool {
        matches!(
            self,
            Self::Literal(_)
                | Self::Value {
                    base: Base::Constant(..)
                        | Base::Flat(_)
                        | Base::Builtin(Symbol::FrontFacing | Symbol::PrimitiveId | Symbol::Layer)
                        | Base::Result { uniform: true, .. }
                        | Base::Head { uniform: true, .. },
                    ..
                }
        )
    }
}

pub fn channel(n: u8) -> char {
    char::from(b"xyzw"[usize::from(n)])
}

// All four-bit DXBC destination masks in register order.
pub fn channels(mask: u8) -> &'static [u8] {
    #[rustfmt::skip]
    const MASKS: [&[u8]; 16] = [
        &[], &[0], &[1], &[0, 1], &[2], &[0, 2], &[1, 2], &[0, 1, 2],
        &[3], &[0, 3], &[1, 3], &[0, 1, 3], &[2, 3], &[0, 2, 3], &[1, 2, 3], &[0, 1, 2, 3],
    ];
    MASKS[usize::from(mask)]
}

pub fn plain(op: &Operand) -> Result<()> {
    ensure!(!op.abs && !op.negate, "unexpected operand modifier");
    Ok(())
}

pub fn index(op: &Operand, reg: Reg) -> Result<u32> {
    ensure!(
        op.reg_type == reg,
        "expected {reg:?}, found {:?}",
        op.reg_type
    );
    let [Imm32(n)] = op.indices.as_slice() else {
        bail!("expected direct {reg:?} index")
    };
    Ok(*n)
}

pub fn component(op: &Operand, lane: u8) -> Result<u8> {
    match op.components {
        Select::Scalar(i) => Ok(i),
        Select::Swizzle(sw) => Ok(sw[usize::from(lane)]),
        Select::OneComponent => Ok(0),
        Select::Mask(_) if op.reg_type == Reg::Immediate32 => Ok(lane),
        _ => bail!("unsupported source selection {:?}", op.components),
    }
}

pub fn expression(values: &[Lane], ty: Type) -> String {
    operand(values, ty).to_string()
}

// Write into the consumer's format buffer, including swizzles and mixed literals.
pub fn operand(values: &[Lane], ty: Type) -> impl fmt::Display {
    fmt::from_fn(move |f| write_operand(f, values, ty))
}

fn write_operand(f: &mut fmt::Formatter<'_>, values: &[Lane], ty: Type) -> fmt::Result {
    let name = ty.vector(values.len());
    if let [Lane::Literal(bits)] = values {
        let x = f32::from_bits(*bits);
        return match ty {
            Type::Uint => {
                bits.fmt(f)?;
                f.write_char('u')
            }
            Type::Float if x.is_normal() || x == 0.0 => write!(f, "{x:?}f"),
            _ => write!(f, "as_type<{name}>(0x{bits:08x}u)"),
        };
    }
    if values.len() > 1 && values.iter().all(|v| v == &values[0]) {
        write!(f, "{name}(")?;
        write_operand(f, &values[..1], ty)?;
        return f.write_str(")");
    }
    if let Lane::Value {
        base, ty: original, ..
    } = values[0]
    {
        let mut indices = [0; 4];
        let mut count = 0;
        for &lane in values {
            let Lane::Value {
                base: other,
                ty,
                component: Some(i),
            } = lane
            else {
                break;
            };
            if other != base || original != ty {
                break;
            }
            indices[count] = i;
            count += 1;
        }
        if values.len() == 1 || count == values.len() {
            if ty != original {
                write!(f, "as_type<{name}>(")?;
            }
            base.fmt(f)?;
            let width = match base {
                Base::Result { width, .. } | Base::ArrayChoice { width, .. } => usize::from(width),
                Base::Thread(_) => 3,
                _ => 4,
            };
            let swizzle = &indices[..count];
            if !swizzle.is_empty() && *swizzle != [0, 1, 2, 3][..width] {
                f.write_char('.')?;
                for &i in swizzle {
                    f.write_char(channel(i))?;
                }
            }
            if ty != original {
                f.write_char(')')?;
            }
            return Ok(());
        }
    }
    write!(f, "{name}(")?;
    for (i, lane) in values.iter().enumerate() {
        if i != 0 {
            f.write_str(", ")?;
        }
        write_operand(f, std::slice::from_ref(lane), ty)?;
    }
    f.write_str(")")
}
