//! Keep the view, address units and bounds together. A pass moving an access
//! also moves its guard, including the zero result of a failed load or atomic.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::metal) enum Array {
    Constant(u32),
    Immediate,
    Table(u32),
    Record(u32),
}

impl std::fmt::Display for Array {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Constant(slot) => write!(out, "b{slot}"),
            Self::Immediate => out.write_str("i0"),
            Self::Table(slot) => write!(out, "x{slot}"),
            Self::Record(slot) => write!(out, "t{slot}"),
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::metal) enum Fence {
    Execution,
    Shared,
    Device,
    Both,
}

#[derive(Clone, Copy)]
pub(in crate::metal) enum Atomic {
    And,
    Or,
    Xor,
    Add,
    UMin,
    UMax,
    Exchange,
    IMin,
    IMax,
    CompareExchange(Lane),
}

#[derive(Clone, Copy)]
pub(in crate::metal) enum Offset {
    Raw,
    Scalar,
    Words(u32),
    Bytes { value: Lane, limit: u32 },
}

impl Offset {
    pub(in crate::metal) fn dynamic(buffer: Buffer, value: Lane, count: u32) -> Result<Self> {
        let limit = buffer
            .stride
            .checked_sub(4 * count)
            .context("store crosses record")?
            + 4;
        Ok(Self::Bytes { value, limit })
    }
}

#[derive(Clone, Copy)]
pub(in crate::metal) struct Address {
    pub view: View,
    pub buffer: Buffer,
    pub index: Lane,
    pub offset: Offset,
}

impl Address {
    fn guarded_word(self) -> (String, String) {
        let index = expression(&[self.index], Uint);
        let count = self.buffer.element_count();
        let stride = self.buffer.stride / 4;
        match self.offset {
            Offset::Raw => (
                format!("{index} / 4u < {count} / 4u"),
                format!("{index} / 4u"),
            ),
            Offset::Scalar => (format!("{index} < {count}"), index),
            Offset::Words(_) => (format!("{index} < {count}"), format!("{index} * {stride}u")),
            Offset::Bytes { value, limit } => {
                // Check before adding the offset so a wrap cannot address another record.
                let offset = expression(&[value], Uint);
                (
                    format!("{index} < {count} && {offset} < {limit}u && ({offset} & 3u) == 0u"),
                    format!("{index} * {stride}u + {offset} / 4u"),
                )
            }
        }
    }
}

#[derive(Clone)]
pub(in crate::metal) enum BufferOp {
    Shared {
        slot: u32,
        words: u32,
        atomic: bool,
    },
    Barrier(Fence),
    Indexed {
        base: Base,
        array: Array,
        lane: Lane,
        offset: u32,
        size: u32,
        ty: Type,
    },
    Length {
        id: u32,
        view: View,
        buffer: Option<Buffer>,
    },
    Load {
        id: u32,
        view: View,
        buffer: Buffer,
        index: Lane,
        fields: Box<[u32]>,
        row: Option<Base>,
    },
    Store {
        address: Address,
        values: Box<[Lane]>,
    },
    Atomic {
        id: u32,
        address: Address,
        op: Atomic,
        value: Lane,
        returns: bool,
    },
}

impl BufferOp {
    pub(super) fn render(&self, out: &mut String, indent: usize) -> Result<()> {
        match *self {
            Self::Shared {
                slot,
                words,
                atomic,
            } => {
                let ty = if atomic { "atomic_uint" } else { "uint" };
                write!(out, "threadgroup {ty} g{slot}[{words}];")?;
            }
            Self::Barrier(fence) => {
                let flags = match fence {
                    Fence::Execution => "mem_flags::mem_none",
                    Fence::Shared => "mem_flags::mem_threadgroup",
                    Fence::Device => "mem_flags::mem_device | mem_flags::mem_texture",
                    Fence::Both => {
                        "mem_flags::mem_device | mem_flags::mem_texture | mem_flags::mem_threadgroup"
                    }
                };
                write!(out, "threadgroup_barrier({flags});")?;
            }
            Self::Indexed {
                base,
                array,
                lane,
                offset,
                size,
                ty,
            } => {
                let mut index = expression(&[lane], Uint);
                if offset != 0 {
                    write!(index, " + {offset}u")?;
                }
                let vector = ty.vector(4);
                write!(
                    out,
                    "const {vector} {base} = {index} < {size}u ? {array}[{index}] : {vector}(0);"
                )?;
            }
            Self::Length { id, view, buffer } => {
                let count =
                    buffer.map_or_else(|| format!("{view}.get_width()"), Buffer::element_count);
                write!(out, "const uint4 v{id} = uint4({count}, 0u, 0u, 0u);")?;
            }
            Self::Load {
                id,
                view,
                buffer,
                index,
                ref fields,
                row,
            } => {
                let index = expression(&[index], Uint);
                let ty = Uint.vector(fields.len());
                let stride = buffer.stride / 4;
                let guarded = stride != 0 && row.is_none();
                write!(out, "const {ty} v{id} = ")?;
                if guarded {
                    write!(out, "{index} < {} ? ", buffer.element_count())?;
                }
                write!(out, "{ty}(")?;
                for (i, field) in fields.iter().enumerate() {
                    if i != 0 {
                        out.push_str(", ");
                    }
                    if let Some(row) = row {
                        write!(out, "{row}[{field}u]")?;
                    } else if stride == 0 {
                        let word = format!("({index} / 4u + {field}u)");
                        let value = buffer.read(format!("{view}[{word}]"));
                        write!(out, "{word} < {} / 4u ? {value} : 0u", buffer.bytes())?;
                    } else {
                        out.push_str(
                            &buffer.read(format!("{view}[{index} * {stride}u + {field}u]")),
                        );
                    }
                }
                out.push(')');
                if guarded {
                    write!(out, " : {ty}(0u)")?;
                }
                out.push(';');
            }
            Self::Store {
                address,
                ref values,
            } => {
                let Address {
                    view,
                    buffer,
                    index,
                    offset,
                } = address;
                if matches!(offset, Offset::Raw) {
                    let bytes = expression(&[index], Uint);
                    for (i, &v) in values.iter().enumerate() {
                        if i != 0 {
                            write!(out, "\n{:indent$}", "")?;
                        }
                        let word = format!("({bytes} / 4u + {i}u)");
                        let store =
                            buffer.write(&format!("{view}[{word}]"), &expression(&[v], Uint));
                        write!(out, "if ({word} < {} / 4u) {store}", buffer.bytes())?;
                    }
                } else {
                    let (guard, base) = address.guarded_word();
                    let start = if let Offset::Words(n) = offset { n } else { 0 };
                    writeln!(out, "if ({guard}) {{")?;
                    for (i, &v) in values.iter().enumerate() {
                        let addr = format!("{view}[{base} + {}u]", start + i as u32);
                        writeln!(
                            out,
                            "{:indent$}    {}",
                            "",
                            buffer.write(&addr, &expression(&[v], Uint))
                        )?;
                    }
                    write!(out, "{:indent$}}}", "")?;
                }
            }
            Self::Atomic {
                id,
                address,
                op,
                value,
                returns,
            } => {
                let (guard, word) = address.guarded_word();
                let ptr = format!("&{}[{word}]", address.view);
                let value = expression(&[value], Uint);
                let retry = matches!(op, Atomic::CompareExchange(_) | Atomic::IMax | Atomic::IMin);
                if returns || retry {
                    write!(out, "uint v{id} = 0u;\n{:indent$}", "")?;
                }
                write!(out, "if ({guard}) ")?;
                let method = match op {
                    Atomic::And => "fetch_and",
                    Atomic::Or => "fetch_or",
                    Atomic::Xor => "fetch_xor",
                    Atomic::Add => "fetch_add",
                    Atomic::UMin => "fetch_min",
                    Atomic::UMax => "fetch_max",
                    Atomic::Exchange => "exchange",
                    Atomic::IMin | Atomic::IMax | Atomic::CompareExchange(_) => {
                        // Retry spurious weak failures. A real mismatch returns the observed word.
                        let (initial, test, desired) = if let Atomic::CompareExchange(new) = op {
                            (
                                value.clone(),
                                format!("v{id} == {value}"),
                                expression(&[new], Uint),
                            )
                        } else {
                            // One word can mix signed and unsigned min/max.
                            let cmp = if matches!(op, Atomic::IMax) { "<" } else { ">" };
                            (
                                format!("atomic_load_explicit({ptr}, memory_order_relaxed)"),
                                format!("as_type<int>(v{id}) {cmp} as_type<int>({value})"),
                                value,
                            )
                        };
                        writeln!(out, "{{\n{:indent$}    v{id} = {initial};", "")?;
                        writeln!(
                            out,
                            "{:indent$}    while ({test} && !atomic_compare_exchange_weak_explicit({ptr}, &v{id}, {desired}, memory_order_relaxed, memory_order_relaxed)) {{}}",
                            ""
                        )?;
                        write!(out, "{:indent$}}}", "")?;
                        return Ok(());
                    }
                };
                if returns {
                    write!(out, "v{id} = ")?;
                }
                write!(
                    out,
                    "atomic_{method}_explicit({ptr}, {value}, memory_order_relaxed);"
                )?;
            }
        }
        Ok(())
    }
}
