//! Keep the view, address units and bounds together. A pass moving an access
//! also moves its guard, including the zero result of a failed load or atomic.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::metal) enum Array {
    Constant(u32),
    Instance(u32, u32),
    Immediate,
    Table(u32),
    MutableTable(u32, u32),
    Record(u32),
}

impl std::fmt::Display for Array {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Constant(slot) | Self::Instance(slot, _) => write!(out, "b{slot}"),
            Self::Immediate => out.write_str("i0"),
            Self::Table(slot) | Self::MutableTable(slot, _) => write!(out, "x{slot}"),
            Self::Record(slot) => write!(out, "t{slot}"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::metal) struct Row {
    pub array: Array,
    pub lane: Lane,
    pub offset: u32,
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

impl Atomic {
    pub(super) fn method(self) -> Result<&'static str> {
        Ok(match self {
            Self::And => "fetch_and",
            Self::Or => "fetch_or",
            Self::Xor => "fetch_xor",
            Self::Add => "fetch_add",
            Self::UMin | Self::IMin => "fetch_min",
            Self::UMax | Self::IMax => "fetch_max",
            Self::Exchange => "exchange",
            Self::CompareExchange(_) => bail!("compare exchange requires a retry loop"),
        })
    }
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
            .context("access crosses record")?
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
    pub(super) checked: bool,
}

impl Address {
    pub(in crate::metal) fn checked(
        view: View,
        buffer: Buffer,
        index: Lane,
        offset: Offset,
    ) -> Self {
        Self {
            view,
            buffer,
            index,
            offset,
            checked: true,
        }
    }

    fn guarded_word(self) -> (String, String) {
        let index = expression(&[self.index], Uint);
        let count = self.buffer.access_limit();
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

#[derive(Clone, Copy)]
pub(in crate::metal) enum TableRow {
    Static(u32),
    Dynamic { lane: Lane, offset: u32 },
}

#[derive(Clone)]
pub(in crate::metal) enum BufferOp {
    Shared {
        slot: u32,
        words: u32,
        atomic: bool,
    },
    Barrier(Fence),
    Counter {
        id: u32,
        view: View,
        consume: bool,
    },
    Indexed {
        base: Base,
        row: Row,
        size: u32,
        ty: Type,
    },
    TableStore {
        slot: u32,
        size: u32,
        row: TableRow,
        lanes: [u8; 4],
        values: Box<[Lane]>,
    },
    Length {
        id: u32,
        view: View,
        buffer: Option<Buffer>,
    },
    Load {
        id: u32,
        address: Address,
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
            Self::Counter { id, view, consume } => {
                // Allocate returns the old count. Consume returns the decremented count.
                let (op, adjust) = if consume {
                    ("sub", " - 1u")
                } else {
                    ("add", "")
                };
                write!(
                    out,
                    "const uint v{id} = atomic_fetch_{op}_explicit({view}_counter, 1u, memory_order_relaxed){adjust};"
                )?;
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
                row:
                    Row {
                        array,
                        lane,
                        offset,
                    },
                size,
                ty,
            } => {
                let vector = ty.vector(4);
                if matches!(array, Array::MutableTable(..))
                    && let Lane::Literal(i) = lane
                    && let Some(n) = i.checked_add(offset)
                    && n < size
                {
                    write!(out, "const {vector} {base} = {array}[{n}u];")?;
                    return Ok(());
                }
                let mut index = expression(&[lane], Uint);
                if offset != 0 {
                    write!(index, " + {offset}u")?;
                }
                let guard = if let Array::Instance(_, stride) = array {
                    // The player supplies the current instance record, never an arbitrary index.
                    format!(
                        "unity_instance < {}u && ({index}) - unity_instance * {stride}u < {stride}u",
                        4096 / stride
                    )
                } else {
                    format!("{index} < {size}u")
                };
                write!(
                    out,
                    "const {vector} {base} = {guard} ? {array}[{index}] : {vector}(0);"
                )?;
            }
            Self::TableStore {
                slot,
                size,
                row,
                lanes,
                ref values,
            } => {
                let lanes = &lanes[..values.len()];
                let mut swizzle = String::with_capacity(5);
                if lanes != [0, 1, 2, 3] {
                    swizzle.push('.');
                    for &c in lanes {
                        swizzle.push(crate::values::channel(c));
                    }
                }
                let val = crate::values::operand(values, Uint);
                match row {
                    TableRow::Static(i) => write!(out, "x{slot}[{i}u]{swizzle} = {val};")?,
                    TableRow::Dynamic { lane, offset } => {
                        let lane = [lane];
                        let idx = crate::values::operand(&lane, Uint);
                        if offset == 0 {
                            write!(out, "if ({idx} < {size}u) x{slot}[{idx}]{swizzle} = {val};")?;
                        } else {
                            write!(
                                out,
                                "if ({idx} + {offset}u < {size}u) x{slot}[{idx} + {offset}u]{swizzle} = {val};"
                            )?;
                        }
                    }
                }
            }
            Self::Length { id, view, buffer } => {
                let count =
                    buffer.map_or_else(|| format!("{view}.get_width()"), Buffer::access_limit);
                write!(out, "const uint4 v{id} = uint4({count}, 0u, 0u, 0u);")?;
            }
            Self::Load {
                id,
                address,
                ref fields,
                row,
            } => {
                let Address {
                    view,
                    buffer,
                    index,
                    offset,
                    checked,
                } = address;
                let ty = Uint.vector(fields.len());
                let guarded = checked
                    && !matches!(offset, Offset::Raw)
                    && (row.is_none() || matches!(offset, Offset::Bytes { .. }));
                let (guard, base) = address.guarded_word();
                let start = if let Offset::Words(n) = offset { n } else { 0 };
                write!(out, "const {ty} v{id} = ")?;
                if guarded {
                    write!(out, "{guard} ? ")?;
                }
                write!(out, "{ty}(")?;
                for (i, field) in fields.iter().enumerate() {
                    if i != 0 {
                        out.push_str(", ");
                    }
                    let field = start + field;
                    if let Some(row) = row {
                        if let Offset::Bytes { value, .. } = offset {
                            write!(out, "{row}[{} / 4u + {field}u]", expression(&[value], Uint))?;
                        } else {
                            write!(out, "{row}[{field}u]")?;
                        }
                    } else if matches!(offset, Offset::Raw) {
                        let index = expression(&[index], Uint);
                        let word = format!("({index} / 4u + {field}u)");
                        let value = buffer.read(format!("{view}[{word}]"));
                        if checked {
                            write!(
                                out,
                                "{word} < {} / 4u ? {value} : 0u",
                                buffer.access_limit()
                            )?;
                        } else {
                            out.push_str(&value);
                        }
                    } else {
                        out.push_str(&buffer.read(format!("{view}[{base} + {field}u]")));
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
                    checked,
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
                        if checked {
                            write!(out, "if ({word} < {} / 4u) ", buffer.access_limit())?;
                        }
                        out.push_str(&store);
                    }
                } else {
                    let (guard, base) = address.guarded_word();
                    let start = if let Offset::Words(n) = offset { n } else { 0 };
                    if checked {
                        write!(out, "if ({guard}) {{")?;
                    }
                    let inner = if checked { indent + 4 } else { indent };
                    for (i, &v) in values.iter().enumerate() {
                        if checked || i > 0 {
                            write!(out, "\n{:inner$}", "")?;
                        }
                        let addr = format!("{view}[{base} + {}u]", start + i as u32);
                        out.push_str(&buffer.write(&addr, &expression(&[v], Uint)));
                    }
                    if checked {
                        write!(out, "\n{:indent$}}}", "")?;
                    }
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
                if address.checked {
                    write!(out, "if ({guard}) ")?;
                }
                if retry {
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
                let method = op.method()?;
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
