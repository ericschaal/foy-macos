//! Each control operation owns its child blocks. An optimizer cannot move a
//! statement through a join or duplicate one side of a peeled loop by accident.
use super::*;
use ranges::Range;

#[derive(Clone)]
pub(in crate::metal) enum Predicate {
    Test(Lane, bool),
    CompareBits(Box<(Lane, Lane, bool)>),
    Case(Lane, Box<[u32]>),
    AnyHit(u32),
    InBounds(Range, Buffer),
}

impl std::fmt::Display for Predicate {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::values::operand;
        match *self {
            Self::Test(value, nonzero) => {
                let op = if nonzero { "!=" } else { "==" };
                write!(out, "{} {op} 0u", operand(&[value], Uint))
            }
            Self::CompareBits(ref cmp) => {
                let (left, right, equal) = **cmp;
                let op = if equal { "==" } else { "!=" };
                write!(
                    out,
                    "{} {op} {}",
                    operand(&[left], Uint),
                    operand(&[right], Uint)
                )
            }
            Self::Case(value, ref labels) => {
                let selector = operand(std::slice::from_ref(&value), Uint);
                for (i, label) in labels.iter().enumerate() {
                    if i != 0 {
                        out.write_str(" || ")?;
                    }
                    write!(out, "{selector} == {label}u")?;
                }
                Ok(())
            }
            Self::AnyHit(id) => write!(out, "quad_any(hit{id})"),
            Self::InBounds(range, buffer) => write!(
                out,
                "({range}) & ({} <= {})",
                operand(&[range.end], Uint),
                buffer.access_limit()
            ),
        }
    }
}

#[derive(Clone)]
pub(in crate::metal) enum Mask {
    Active(u32),
    Hit(u32),
    When(u32, Predicate),
}

impl std::fmt::Display for Mask {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Active(id) => write!(out, "active{id}"),
            Self::Hit(id) => write!(out, "hit{id}"),
            Self::When(id, ref test) => write!(out, "active{id} && ({test})"),
        }
    }
}

#[derive(Clone)]
pub(in crate::metal) enum Header {
    Forever,
    Compare {
        op: Op,
        operands: Box<(Source, Source)>,
        invert: bool,
    },
    Bounded(Range),
    Masked {
        active: u32,
        peel: bool,
    },
}

#[derive(Clone, Copy)]
pub(in crate::metal) enum ReturnValue {
    Void,
    Output,
    PackedVertex,
}

impl ReturnValue {
    fn statement(self) -> &'static str {
        match self {
            Self::Void => "return;",
            Self::Output => "return out;",
            Self::PackedVertex => "return packVertex(out);",
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::metal) enum DiscardMode {
    Tail,
    Pixel(ReturnValue),
    Group(ReturnValue),
}

#[derive(Clone)]
pub(in crate::metal) enum Flow {
    If(Predicate, Block, Option<Block>),
    ZeroWeight {
        test: Predicate,
        weight: Lane,
        zero: Block,
        fallback: Block,
    },
    Blend {
        id: u32,
        base: Box<[Lane]>,
        endpoint: Box<[Lane]>,
        body: Block,
    },
    Set {
        id: u32,
        rhs: Expression,
    },
    InitResult {
        id: u32,
        ty: Type,
        width: usize,
        from: u32,
    },
    CopyResult {
        id: u32,
        ty: Type,
        width: usize,
        from: u32,
    },
    Loop(Header, Block),
    March(Box<march::March>),
    Fold3Way(Box<array::Fold3Way>),
    Tail {
        skip: Predicate,
        guard: TailGuard,
        save_output: bool,
        sample: Block,
        fallback: Block,
    },
    Hit {
        id: u32,
        active: u32,
        test: Predicate,
    },
    Retire {
        active: u32,
        mask: Mask,
        vote: bool,
    },
    Break,
    Continue,
    Return {
        guard: Option<Predicate>,
        output: ReturnValue,
    },
    Discard {
        test: Predicate,
        mode: DiscardMode,
    },
    Merge {
        id: u32,
        ty: Type,
    },
    Init {
        id: u32,
        value: Lane,
    },
    Assign {
        id: u32,
        ty: Type,
        value: Lane,
        mask: Option<Mask>,
    },
    Choice {
        id: u32,
        ty: Type,
        width: usize,
    },
    Choose {
        id: u32,
        ty: Type,
        values: Box<[Lane]>,
    },
}

impl Flow {
    pub(super) fn render(&self, out: &mut String, indent: usize) -> Result<()> {
        use crate::values::operand;
        match self {
            Self::Blend {
                id,
                base,
                endpoint,
                body,
            } => {
                writeln!(
                    out,
                    "{} v{id} = {};",
                    Float.vector(base.len()),
                    operand(base, Float)
                )?;
                writeln!(
                    out,
                    "{:indent$}if (quad_any(any({} != {}))) {{",
                    "",
                    operand(base, Uint),
                    operand(endpoint, Uint)
                )?;
                body.render_at(out, indent + 4)?;
                write!(out, "{:indent$}}}", "")?;
            }
            Self::Set { id, rhs } => {
                write!(out, "v{id} = ")?;
                rhs.render(out)?;
                out.push(';');
            }
            Self::InitResult {
                id,
                ty,
                width,
                from,
            } => write!(out, "{} v{id} = v{from};", ty.vector(*width))?,
            Self::CopyResult { id, from, .. } => write!(out, "v{id} = v{from};")?,
            Self::March(m) => m.render(out, indent)?,
            Self::Fold3Way(f) => f.render(out, indent)?,
            Self::ZeroWeight {
                test,
                weight,
                zero,
                fallback,
            } => {
                // Relaxed and safe math preserve infinities and NaNs, including 0 * NaN.
                writeln!(
                    out,
                    "#if defined(__FAST_MATH__) && __FAST_MATH__ && defined(__FINITE_MATH_ONLY__) && __FINITE_MATH_ONLY__"
                )?;
                let bits = operand(std::slice::from_ref(weight), Uint);
                writeln!(out, "{:indent$}if (({test}) && {bits} == 0u) {{", "")?;
                zero.render_at(out, indent + 4)?;
                writeln!(out, "{:indent$}}} else\n#endif\n{:indent$}{{", "", "")?;
                fallback.render_at(out, indent + 4)?;
                write!(out, "{:indent$}}}", "")?;
            }
            Self::If(condition, yes, no) => {
                writeln!(out, "if ({condition}) {{")?;
                yes.render_at(out, indent + 4)?;
                if let Some(no) = no {
                    writeln!(out, "{:indent$}}} else {{", "")?;
                    no.render_at(out, indent + 4)?;
                }
                write!(out, "{:indent$}}}", "")?;
            }
            Self::Loop(Header::Masked { active, peel }, body) => {
                writeln!(out, "bool active{active} = takeTail;\n{:indent$}do {{", "")?;
                body.render_at(out, indent + 4)?;
                if *peel {
                    // The loop's own unconditional exit votes on later iterations.
                    writeln!(
                        out,
                        "{:indent$}    if (quad_any(active{active})) while (true) {{",
                        ""
                    )?;
                    body.render_at(out, indent + 8)?;
                    write!(out, "{:indent$}    }}\n{:indent$}}} while (false);", "", "")?;
                } else {
                    write!(out, "{:indent$}}} while (quad_any(active{active}));", "")?;
                }
            }
            Self::Loop(header, body) => {
                out.push_str("while (");
                match header {
                    Header::Forever => out.push_str("true"),
                    Header::Compare {
                        op,
                        operands,
                        invert,
                    } => {
                        let cmp = crate::alu::comparison(*op, &operands.0, &operands.1)?;
                        if *invert {
                            write!(out, "!({cmp})")?;
                        } else {
                            write!(out, "{cmp}")?;
                        }
                    }
                    Header::Bounded(range) => write!(out, "{range}")?,
                    Header::Masked { .. } => unreachable!(),
                }
                out.push_str(") {\n");
                body.render_at(out, indent + 4)?;
                write!(out, "{:indent$}}}", "")?;
            }
            Self::Tail {
                skip,
                guard,
                save_output,
                sample,
                fallback,
            } => {
                writeln!(out, "const bool takeTail = !({skip});")?;
                if *save_output {
                    writeln!(out, "{:indent$}const Output saved = out;", "")?;
                }
                let test = match guard {
                    TailGuard::QuadVote => "if (quad_any(takeTail)) ",
                    TailGuard::LoopEntry => "",
                };
                writeln!(out, "{:indent$}{test}{{", "")?;
                sample.render_at(out, indent + 4)?;
                writeln!(out, "{:indent$}}}\n{:indent$}if (!takeTail) {{", "", "")?;
                if *save_output {
                    writeln!(out, "{:indent$}    out = saved;", "")?;
                }
                fallback.render_at(out, indent + 4)?;
                write!(out, "{:indent$}}}", "")?;
            }
            Self::Hit { id, active, test } => {
                write!(out, "const bool hit{id} = active{active} && ({test});")?
            }
            Self::Retire { active, mask, vote } => {
                write!(out, "active{active} &= !(")?;
                match mask {
                    Mask::When(_, test) => write!(out, "{test}")?,
                    _ => write!(out, "{mask}")?,
                }
                out.push_str(");");
                if *vote {
                    write!(out, "\n{:indent$}if (!quad_any(active{active})) break;", "")?;
                }
            }
            Self::Return { guard, output } => {
                if let Some(test) = guard {
                    write!(out, "if ({test}) ")?;
                }
                out.push_str(output.statement());
            }
            Self::Discard { test, mode } => {
                let guard = if matches!(mode, DiscardMode::Tail) {
                    "takeTail && "
                } else {
                    ""
                };
                write!(out, "if ({guard}{test}) discard_fragment();")?;
                if let DiscardMode::Group(output) = mode {
                    write!(
                        out,
                        "\n{:indent$}if (simd_all({test} || simd_is_helper_thread())) {}",
                        "",
                        output.statement()
                    )?;
                }
            }
            Self::Break => out.push_str("break;"),
            Self::Continue => out.push_str("continue;"),
            Self::Merge { id, ty } => write!(out, "{} m{id};", ty.vector(1))?,
            Self::Init { id, value } => write!(out, "uint m{id} = {};", operand(&[*value], Uint))?,
            Self::Assign {
                id,
                ty,
                value,
                mask,
            } => {
                write!(out, "m{id} = ")?;
                if let Some(mask) = mask {
                    write!(out, "{mask} ? ")?;
                }
                write!(out, "{}", operand(&[*value], *ty))?;
                if mask.is_some() {
                    write!(out, " : m{id}")?;
                }
                out.push(';');
            }
            Self::Choice { id, ty, width } => write!(out, "{} v{id};", ty.vector(*width))?,
            Self::Choose { id, ty, values } => {
                let value = operand(values, Uint);
                // Only saturated, unmodified movc has a floating result here.
                if *ty == Float {
                    let name = ty.vector(values.len());
                    write!(
                        out,
                        "v{id} = fmin({name}(1.0f), fmax({name}(0.0f), as_type<{name}>({value})));"
                    )?;
                } else {
                    write!(out, "v{id} = {value};")?;
                }
            }
        }
        Ok(())
    }
}
