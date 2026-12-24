//! Normalize control flow before deriving instruction IDs and liveness.
//! A derivative scheduling retry must use the exact same instructions and joins.
use super::*;
mod unroll;

pub(super) struct Plan {
    pub stage: Stage,
    pub body: Vec<Instruction>,
    pub raster_ordered: BTreeSet<View>,
    pub mutable_tables: BTreeSet<u32>,
    pub live: crate::liveness::Liveness,
    pub sampling_tail: Option<usize>,
}

impl Plan {
    pub(super) fn new(stage: Stage, program: Program) -> Result<Self> {
        let mut body = program.instructions;
        lower_switches(&mut body)?;
        let raster_ordered = declarations::ordered_views(stage, &body)?;
        unroll::run(&mut body, &raster_ordered)?;
        if let Some(promoted) = tables::scalarize(&body) {
            body = promoted;
        }
        if stage == Stage::Fragment {
            fold_early_return(&mut body);
        }
        let ret = body.pop().context("missing return")?;
        ensure!(
            ret.opcode == Op::Ret
                && matches!(&ret.kind, Kind::Generic { operands } if operands.is_empty())
                && !ret.saturate
                && ret.precise_mask == 0,
            "expected final ret"
        );
        let sampling_tail = if stage == Stage::Fragment {
            sampling_tail(&mut body)
        } else {
            None
        };
        let mutable_tables = tables::mutable_slots(&body);
        let live = crate::liveness::analyze(&body)?;
        Ok(Self {
            stage,
            body,
            raster_ordered,
            mutable_tables,
            live,
            sampling_tail,
        })
    }
}

// Turn straight-line switch arms into the same nested branches used by if/else.
// Each else restores the selector's original lanes, even if a case overwrites it.
fn lower_switches(code: &mut Vec<Instruction>) -> Result<()> {
    use Op::*;
    if !code
        .iter()
        .any(|i| matches!(i.opcode, Switch | Case | Default | EndSwitch))
    {
        return Ok(());
    }
    let mut labels = BTreeSet::new();
    let mut arms = 0;
    let mut selector = None;
    let mut ended = false;
    let mut fallback = false;
    for mut inst in std::mem::take(code) {
        if matches!(
            inst.opcode,
            Switch | Case | Default | EndSwitch | Break | Nop
        ) {
            ensure!(
                !inst.saturate && inst.precise_mask == 0,
                "invalid switch modifier"
            );
        }
        match (inst.opcode, inst.operands()) {
            (Switch, [test]) if selector.is_none() => {
                plain(test)?;
                selector = Some(test.clone());
                labels.clear();
                arms = 0;
                fallback = false;
                ended = false;
            }
            (Case | Default, values) => {
                let test = selector.as_ref().context("case outside switch")?;
                ensure!(!fallback, "case after default");
                if inst.opcode == Default {
                    ensure!(values.is_empty() && arms != 0 && ended, "invalid default");
                    fallback = true;
                } else {
                    let [label] = values else {
                        bail!("invalid switch label")
                    };
                    plain(label)?;
                    let [n] = label.immediate_values.as_slice() else {
                        bail!("nonliteral case")
                    };
                    ensure!(
                        label.reg_type == Reg::Immediate32
                            && label.indices.is_empty()
                            && label.components == Select::OneComponent
                            && labels.insert(*n)
                            && labels.len() <= 64,
                        "invalid, repeated or excessive cases"
                    );
                    if arms != 0 && !ended {
                        // Consecutive labels share a body. Never duplicate its effects.
                        let Some(Instruction {
                            opcode: Case,
                            kind: Kind::Generic { operands },
                            ..
                        }) = code.last_mut()
                        else {
                            bail!("unsupported switch fallthrough")
                        };
                        operands.push(label.clone());
                        continue;
                    }
                    inst.kind = Kind::Generic {
                        operands: [test.clone(), label.clone()].into_iter().collect(),
                    };
                }
                if arms != 0 {
                    let mut otherwise = inst.clone();
                    otherwise.opcode = Else;
                    otherwise.kind = Kind::Generic {
                        operands: std::default::Default::default(),
                    };
                    code.push(otherwise);
                }
                if !fallback {
                    code.push(inst);
                    arms += 1;
                }
                ended = false;
            }
            (EndSwitch, []) if selector.take().is_some() => {
                ensure!(ended && arms != 0, "unterminated switch arm");
                inst.opcode = EndIf;
                code.extend(std::iter::repeat_n(inst, arms));
            }
            (Nop, []) => (),
            (Switch | EndSwitch, _) => bail!("invalid or nested switch"),
            _ if selector.is_some() => {
                ensure!(
                    arms != 0
                        && !ended
                        && !matches!(inst.opcode, If | Else | EndIf | Loop | EndLoop | Breakc),
                    "unsupported switch control flow"
                );
                ended = matches!(inst.opcode, Break | Ret);
                if inst.opcode == Break {
                    ensure!(inst.operands().is_empty(), "invalid switch break");
                } else {
                    code.push(inst);
                }
            }
            _ => code.push(inst),
        }
    }
    ensure!(selector.is_none(), "unclosed switch");
    Ok(())
}

// Turn an outermost "if (...) { ...; return; } <suffix>" into an if/else,
// so the gradient scheduler can still place work ahead of the divergent exit.
fn fold_early_return(code: &mut Vec<Instruction>) {
    let mut depth = 0i32;
    let mut single_arm = false;
    let mut exits = Vec::new();
    let last_sample = code.iter().rposition(|op| op.opcode == Op::Sample);
    for (i, inst) in code.iter().enumerate() {
        match inst.opcode {
            Op::If | Op::Case => {
                if depth == 0 {
                    single_arm = inst.opcode == Op::If;
                }
                depth += 1;
            }
            Op::Else if depth == 1 => single_arm = false,
            Op::EndIf | Op::EndLoop => depth -= 1,
            Op::Loop => {
                if depth == 0 {
                    single_arm = false;
                }
                depth += 1;
            }
            Op::Ret
                if depth == 1
                    && single_arm
                    && i + 2 < code.len()
                    && code[i + 1].opcode == Op::EndIf
                    && inst.operands().is_empty()
                    && inst.precise_mask == 0
                    && !inst.saturate
                    && last_sample.is_some_and(|last| last > i + 1) =>
            {
                exits.push(i);
                if exits.len() == 64 {
                    break; // Liveness accepts at most 64 nested branches.
                }
            }
            _ => (),
        }
    }
    // Work backwards so each suffix stays inside all preceding fallthroughs.
    for i in exits.into_iter().rev() {
        let end = code.remove(i + 1);
        code[i].opcode = Op::Else;
        code.insert(code.len() - 1, end);
    }
}

// A terminal read-only else can run across a whole quad. The first arm then
// replaces its outputs for lanes that missed, with no live temporaries to merge.
fn sampling_tail(body: &mut Vec<Instruction>) -> Option<usize> {
    use Op::*;
    let end = body.iter().rposition(|i| i.opcode != Mov)?;
    if body[end].opcode != EndIf {
        return None;
    }
    let mut depth = 0;
    let mut sample = false;
    let mut split = None;
    for (i, inst) in body[..=end].iter().enumerate().rev() {
        // The fallback restores outputs only. A speculative table store would leak into it.
        if inst
            .operands()
            .iter()
            .any(|op| op.reg_type == Reg::IndexableTemp && matches!(op.components, Select::Mask(_)))
        {
            return None;
        }
        match inst.opcode {
            EndIf => depth += 1,
            If | Case | Else if depth == 1 => {
                if sample && (inst.opcode == Else || (inst.opcode == If && end + 1 < body.len())) {
                    split = Some((i, inst.opcode == If));
                }
                break;
            }
            If | Case => depth -= 1,
            Sample => sample = true,
            op if memory::atomic_target(op).is_some() => break,
            Ret | Retc | Continue | Continuec | StoreStructured | StoreRaw | StoreUavTyped => break,
            _ => (),
        }
    }
    let (i, single) = split?;
    if end + 1 == body.len() {
        return Some(i);
    }
    // Duplicate a trailing chain of output copies into both arms. A single
    // sampling arm becomes the else arm so the other lanes keep their outputs.
    let copies = &body[end + 1..];
    let output = |reg| reg == Reg::Output || scalar_output(reg).is_some();
    if !copies.iter().all(|op| {
        matches!(op.operands(), [dst, src]
        if (dst.reg_type == Reg::Temp || output(dst.reg_type)) && src.reg_type == Reg::Temp)
    }) || !copies.iter().any(|op| output(op.operands()[0].reg_type))
    {
        return None;
    }
    let n = copies.len();
    let mut before = copies.to_vec();
    let close = body.remove(end);
    if single {
        body[i].test_nonzero = !body[i].test_nonzero;
        let mut alternate = close.clone();
        alternate.opcode = Else;
        before.push(alternate);
    }
    let start = i + usize::from(single);
    body.splice(start..start, before);
    body.push(close);
    Some(start + n)
}
