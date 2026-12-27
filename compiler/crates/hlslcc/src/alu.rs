//! Pure operations over immutable source lanes. Memory and control flow stay in the emitter.
use crate::values::{
    Lane, Type,
    Type::{Float, Int, Uint},
    operand,
};
use anyhow::{Result, bail, ensure};
use dxbc::shex::Opcode;
use std::fmt::{Arguments, Display, Write};

pub fn derivative(op: Opcode) -> bool {
    use Opcode::*;
    matches!(
        op,
        Deriv_rtx
            | Deriv_rty
            | Deriv_rtx_coarse
            | Deriv_rty_coarse
            | Deriv_rtx_fine
            | Deriv_rty_fine
    )
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Source {
    pub size: u8,
    pub lanes: [Lane; 4],
    pub abs: bool,
    pub negate: bool,
}

impl std::hash::Hash for Source {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let header =
            u32::from(self.size) | (u32::from(self.abs) << 8) | (u32::from(self.negate) << 9);
        state.write_u32(header);
        self.values().hash(state);
    }
}

impl Source {
    pub fn values(&self) -> &[Lane] {
        &self.lanes[..self.size as usize]
    }

    // SM5 shift counts and bit-field immediates use only their low five bits.
    fn immediate_count(&self) -> Option<u32> {
        let Lane::Literal(n) = self.lanes[0] else {
            return None;
        };
        if self.abs || self.negate {
            return None;
        }
        let count = n & 31;
        self.values()
            .iter()
            .all(|v| matches!(v, Lane::Literal(m) if m & 31 == count))
            .then_some(count)
    }

    // SM5 signed integer arithmetic wraps, including negation of INT_MIN.
    fn integer(&self) -> Result<impl std::fmt::Display> {
        ensure!(!self.abs, "unsupported integer absolute value");
        Ok(std::fmt::from_fn(|f| {
            let value = operand(self.values(), Uint);
            if self.negate {
                write!(f, "(0u - {value})")
            } else {
                value.fmt(f)
            }
        }))
    }

    pub fn render(&self, ty: Type) -> Result<String> {
        Ok(self.display(ty)?.to_string())
    }

    pub(crate) fn display(&self, ty: Type) -> Result<impl std::fmt::Display> {
        ensure!(
            ty == Float || (!self.abs && (!self.negate || ty == Int)),
            "unsupported operand modifier"
        );
        Ok(std::fmt::from_fn(move |f| {
            if ty == Int && self.negate {
                return write!(
                    f,
                    "as_type<{}>((0u - {}))",
                    ty.vector(self.values().len()),
                    operand(self.values(), Uint)
                );
            }
            let s = operand(self.values(), ty);
            match (self.abs, self.negate) {
                (false, false) => s.fmt(f),
                (true, false) => write!(f, "abs({s})"),
                (false, true) => write!(f, "(-{s})"),
                (true, true) => write!(f, "(-abs({s}))"),
            }
        }))
    }
}

// Metal takes one count and offset for the entire vector. Bound the field
// explicitly when DXBC requests a range extending past the high bit.
fn bit_field(n: &Source, off: &Source) -> Option<(u32, u32)> {
    let off = off.immediate_count()?;
    Some((off, n.immediate_count()?.min(32 - off)))
}

pub fn comparison(opcode: Opcode, a: &Source, b: &Source) -> Result<impl Display> {
    use Opcode::*;
    let ty = match opcode {
        Lt | Ge | Eq | Ne => Float,
        ILt | IGe => Int,
        _ => Uint,
    };
    let op = match opcode {
        Lt | ILt | ULt => "<",
        Ge | IGe | UGe => ">=",
        INe | Ne => "!=",
        IEq | Eq => "==",
        _ => bail!("invalid comparison"),
    };
    let a = a.display(ty)?;
    let b = b.display(ty)?;
    Ok(std::fmt::from_fn(move |f| write!(f, "{a} {op} {b}")))
}

// Validation also runs on instructions that may later become dead.
pub fn arithmetic(
    opcode: Opcode,
    src: &[Source],
    width: usize,
    fused_mad: bool,
    mut out: Option<&mut String>,
) -> Result<Type> {
    use Opcode::*;
    let read = Source::display;
    let uint = Uint.vector(width);
    let float = Float.vector(width);
    let mut emit = |ty, text: Arguments<'_>| -> Result<Type> {
        if let Some(out) = &mut out {
            out.write_fmt(text)?;
        }
        Ok(ty)
    };
    match (opcode, src) {
        (Mov, [a]) => emit(Float, format_args!("{}", read(a, Float)?)),
        (Dp2 | Dp3 | Dp4, [a, b]) => {
            let dot = format_args!("dot({}, {})", read(a, Float)?, read(b, Float)?);
            if width == 1 {
                emit(Float, dot)
            } else {
                emit(Float, format_args!("{float}({dot})"))
            }
        }
        (Mad, [a, b, c]) if fused_mad => emit(
            Float,
            format_args!(
                "fma({}, {}, {})",
                read(a, Float)?,
                read(b, Float)?,
                read(c, Float)?
            ),
        ),
        (Mad, [a, b, c]) => emit(
            Float,
            format_args!(
                "{} * {} + {}",
                read(a, Float)?,
                read(b, Float)?,
                read(c, Float)?
            ),
        ),
        (Not, [a]) => emit(Uint, format_args!("~{}", read(a, Uint)?)),
        (F16tof32 | F32tof16, [a]) => {
            let suffix = ["", "2", "3", "4"][width - 1];
            let half = format!("half{suffix}");
            let short = format!("ushort{suffix}");
            if opcode == F16tof32 {
                emit(
                    Float,
                    format_args!("{float}(as_type<{half}>({short}({})))", read(a, Uint)?),
                )
            } else {
                emit(
                    Uint,
                    format_args!("{uint}(as_type<{short}>({half}({})))", read(a, Float)?),
                )
            }
        }
        (Iadd, [a, b]) => emit(Uint, format_args!("{} + {}", a.integer()?, b.integer()?)),
        (IMul | UMul, [a, b]) => emit(Uint, format_args!("{} * {}", a.integer()?, b.integer()?)),
        (IMad | UMad, [a, b, c]) => emit(
            Uint,
            format_args!("{} * {} + {}", a.integer()?, b.integer()?, c.integer()?),
        ),
        (Bfrev, [a]) => emit(Uint, format_args!("reverse_bits({})", read(a, Uint)?)),
        (Countbits, [a]) => emit(Uint, format_args!("popcount({})", read(a, Uint)?)),
        (FirstbitHi | FirstbitLo | FirstbitShi, [a]) => {
            let mut bits = a.render(Uint)?;
            if opcode == FirstbitShi {
                bits = format!("({bits} ^ (0u - ({bits} >> 31u)))");
            }
            let scan = if opcode == FirstbitLo { "ctz" } else { "clz" };
            emit(
                Uint,
                format_args!("select({scan}({bits}), {uint}(0xffffffffu), {bits} == 0u)"),
            )
        }
        (Msad, [reference, source, accum]) => emit(
            Uint,
            format_args!(
                "maskedSad({}, {}, {})",
                read(reference, Uint)?,
                read(source, Uint)?,
                read(accum, Uint)?
            ),
        ),
        (Bfi, [n, off, insert, base]) => {
            let insert = read(insert, Uint)?;
            let base = read(base, Uint)?;
            if let Some((offset, count)) = bit_field(n, off) {
                if count == 0 {
                    return emit(Uint, format_args!("{base}"));
                }
                return emit(
                    Uint,
                    format_args!("insert_bits({base}, {insert}, {offset}u, {count}u)"),
                );
            }
            let n = read(n, Uint)?;
            let off = read(off, Uint)?;
            let mask = format!("((({uint}(1u) << ({n} & 31u)) - 1u) << ({off} & 31u))");
            emit(
                Uint,
                format_args!("(({insert} << ({off} & 31u)) & {mask}) | ({base} & ~{mask})"),
            )
        }
        (Ubfe | Ibfe, [n, off, src]) => {
            let bits = read(src, Uint)?;
            if let Some((offset, count)) = bit_field(n, off) {
                if count == 0 {
                    return emit(Uint, format_args!("{uint}(0u)"));
                }
                let ty = if opcode == Ibfe { Int } else { Uint };
                return emit(
                    ty,
                    format_args!("extract_bits({}, {offset}u, {count}u)", read(src, ty)?),
                );
            }
            let n = read(n, Uint)?;
            let off = read(off, Uint)?;
            let field = format!("(({bits} >> ({off} & 31u)) & (({uint}(1u) << ({n} & 31u)) - 1u))");
            if opcode == Ibfe {
                // Sign-extend at the last available bit. A zero width yields zero.
                let sign =
                    format!("({uint}(1u) << ((min({n} & 31u, 32u - ({off} & 31u)) - 1u) & 31u))");
                emit(Uint, format_args!("({field} ^ {sign}) - {sign}"))
            } else {
                emit(Uint, format_args!("{field}"))
            }
        }
        (Rcp, [a]) => emit(Float, format_args!("1.0f / {}", read(a, Float)?)),
        (Movc, [cond, a, b]) if a.negate || a.abs || b.negate || b.abs => emit(
            Float,
            format_args!(
                "select({}, {}, {} != 0u)",
                read(b, Float)?,
                read(a, Float)?,
                read(cond, Uint)?
            ),
        ),
        (Movc, [cond, a, b]) => emit(
            Uint,
            format_args!(
                "select({}, {}, {} != 0u)",
                read(b, Uint)?,
                read(a, Uint)?,
                read(cond, Uint)?
            ),
        ),
        (Ftoi, [a]) => {
            let a = read(a, Float)?;
            let int = Int.vector(width);
            emit(
                Int,
                format_args!(
                    "select({int}(clamp(select({a}, {float}(0.0f), isnan({a})), -2147483648.0f, 2147483520.0f)), {int}(0x7fffffff), {a} >= 2147483648.0f)"
                ),
            )
        }
        (Utof, [a]) => emit(Float, format_args!("{float}({})", read(a, Uint)?)),
        (Itof, [a]) => emit(Float, format_args!("{float}({})", read(a, Int)?)),
        (Ftou, [a]) => {
            // Largest f32 below 2^32 is 2^32-256. DXBC saturates overflow to UINT_MAX.
            let a = read(a, Float)?;
            emit(
                Uint,
                format_args!(
                    "select({uint}(clamp(select({a}, {float}(0.0f), isnan({a})), 0.0f, 4294967040.0f)), {uint}(0xffffffffu), {a} >= 4294967296.0f)"
                ),
            )
        }
        (INeg, [a]) => emit(Uint, format_args!("0u - {}", read(a, Uint)?)),
        (Deriv_rtx_coarse | Deriv_rty_coarse, [a]) => {
            // Use one top-row or left-column delta for the whole 2x2 quad.
            let lane = if opcode == Deriv_rtx_coarse { 1 } else { 2 };
            let v = read(a, Float)?;
            emit(
                Float,
                format_args!("quad_shuffle({v}, {lane}) - quad_shuffle({v}, 0)"),
            )
        }
        (op, [a]) => {
            let name = match op {
                Sqrt => "sqrt",
                Rsq => "rsqrt",
                Frc => "fract",
                Exp => "exp2",
                Log => "log2",
                Round_ni => "floor",
                Round_pi => "ceil",
                Round_z => "trunc",
                Round_ne => "rint",
                Deriv_rtx | Deriv_rtx_fine => "dfdx",
                Deriv_rty | Deriv_rty_fine => "dfdy",
                _ => bail!("unsupported unary operation"),
            };
            emit(Float, format_args!("{name}({})", read(a, Float)?))
        }
        (Min | Max, [a, b]) => {
            let name = if opcode == Min { "fmin" } else { "fmax" };
            emit(
                Float,
                format_args!("{name}({}, {})", read(a, Float)?, read(b, Float)?),
            )
        }
        (UMin | UMax | IMin | IMax, [a, b]) => {
            let ty = if matches!(opcode, IMin | IMax) {
                Int
            } else {
                Uint
            };
            let op = if matches!(opcode, UMin | IMin) {
                "min"
            } else {
                "max"
            };
            emit(ty, format_args!("{op}({}, {})", read(a, ty)?, read(b, ty)?))
        }
        (Lt | Ge | Eq | Ne | IEq | INe | ILt | IGe | ULt | UGe, [a, b]) => emit(
            Uint,
            format_args!("0u - {uint}({})", comparison(opcode, a, b)?),
        ),
        (Ishl | Ishr | Ushr, [a, b]) => {
            let op = if opcode == Ishl { "<<" } else { ">>" };
            let ty = if opcode == Ishr { Int } else { Uint };
            let value = read(a, ty)?;
            if let Some(n) = b.immediate_count() {
                emit(ty, format_args!("{value} {op} {n}u"))
            } else {
                emit(ty, format_args!("{value} {op} ({} & 31u)", read(b, Uint)?))
            }
        }
        (op, [a, b]) => {
            let (ty, operator) = match op {
                Add => (Float, "+"),
                Mul => (Float, "*"),
                Div => (Float, "/"),
                And => (Uint, "&"),
                Or => (Uint, "|"),
                Xor => (Uint, "^"),
                _ => bail!("unsupported operation"),
            };
            emit(
                ty,
                format_args!("{} {operator} {}", read(a, ty)?, read(b, ty)?),
            )
        }
        _ => bail!("unsupported opcode or incorrect operand count"),
    }
}
