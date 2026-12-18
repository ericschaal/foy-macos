//! Normalize control flow before deriving instruction IDs and liveness.
//! A derivative scheduling retry must use the exact same instructions and joins.
use super::*;

pub(super) struct Plan {
    pub stage: Stage,
    pub body: Vec<Instruction>,
    pub joins: BTreeMap<usize, crate::liveness::Join>,
    pub sampling_tail: Option<usize>,
}

impl Plan {
    pub(super) fn new(stage: Stage, program: Program) -> Result<Self> {
        let mut body = program.instructions;
        lower_switches(&mut body)?;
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
        let joins = crate::liveness::joins(&body)?;
        let sampling_tail = if stage == Stage::Fragment {
            sampling_tail(&body)
        } else {
            None
        };
        Ok(Self {
            stage,
            body,
            joins,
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
    let mut arms = BTreeSet::new();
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
                arms.clear();
                fallback = false;
                ended = false;
            }
            (Case | Default, values) => {
                let test = selector.as_ref().context("case outside switch")?;
                ensure!(
                    !fallback && (arms.is_empty() || ended),
                    "unsupported switch fallthrough"
                );
                if !arms.is_empty() {
                    let mut otherwise = inst.clone();
                    otherwise.opcode = Else;
                    otherwise.kind = Kind::Generic {
                        operands: std::default::Default::default(),
                    };
                    code.push(otherwise);
                }
                if inst.opcode == Default {
                    ensure!(values.is_empty() && !arms.is_empty(), "invalid default");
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
                        label.reg_type == Reg::Immediate32 && arms.insert(*n) && arms.len() <= 64,
                        "invalid, repeated or excessive cases"
                    );
                    inst.kind = Kind::Generic {
                        operands: [test.clone(), label.clone()].into_iter().collect(),
                    };
                    code.push(inst);
                }
                ended = false;
            }
            (EndSwitch, []) if selector.take().is_some() => {
                ensure!(ended && !arms.is_empty(), "unterminated switch arm");
                inst.opcode = EndIf;
                code.extend(std::iter::repeat_n(inst, arms.len()));
            }
            (Nop, []) => (),
            (Switch | EndSwitch, _) => bail!("invalid or nested switch"),
            _ if selector.is_some() => {
                ensure!(
                    !arms.is_empty()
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
                    && code[i + 2..].iter().any(|op| op.opcode == Op::Sample) =>
            {
                let end = code.remove(i + 1);
                code[i].opcode = Op::Else;
                code.insert(code.len() - 1, end);
                return;
            }
            _ => (),
        }
    }
}

// A terminal read-only else can run across a whole quad. The first arm then
// replaces its outputs for lanes that missed, with no live temporaries to merge.
fn sampling_tail(body: &[Instruction]) -> Option<usize> {
    use Op::*;
    if body.last()?.opcode != EndIf {
        return None;
    }
    let mut depth = 0;
    let mut sample = false;
    for (i, inst) in body.iter().enumerate().rev() {
        match inst.opcode {
            EndIf => depth += 1,
            If | Case if depth == 1 => break,
            If | Case => depth -= 1,
            Else if depth == 1 => return sample.then_some(i),
            Sample => sample = true,
            op if memory::atomic_target(op).is_some() => break,
            Ret | Retc | Continue | Continuec | StoreStructured | StoreRaw | StoreUavTyped => break,
            _ => (),
        }
    }
    None
}
