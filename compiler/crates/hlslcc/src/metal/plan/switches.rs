//! Give each switch its own labels and break target. The result uses the
//! ordinary branch joins, so every label tests the original selector.
use super::*;
use Op::*;

pub(super) fn run(code: &mut Vec<Instruction>) -> Result<()> {
    if !code
        .iter()
        .any(|i| matches!(i.opcode, Switch | Case | Default | EndSwitch))
    {
        return Ok(());
    }
    for i in code.iter() {
        let n = match i.opcode {
            Switch | Case | Breakc => 1,
            Default | EndSwitch | Break | Else | EndIf | Nop => 0,
            _ => continue,
        };
        ensure!(
            !i.saturate && i.precise_mask == 0 && i.operands().len() == n,
            "invalid {:?} instruction",
            i.opcode
        );
    }
    code.retain(|i| i.opcode != Nop);
    let source = std::mem::take(code);
    let mut lower = Lower {
        input: &source,
        out: code,
    };
    lower.block(0, false)?;
    ensure!(lower.input.is_empty(), "unexpected control delimiter");
    Ok(())
}

struct Lower<'a> {
    input: &'a [Instruction],
    out: &'a mut Vec<Instruction>,
}

#[derive(Clone, Copy, PartialEq)]
enum Exit {
    Next,
    Return,
    Break,
}

fn marker(template: &Instruction, opcode: Op) -> Instruction {
    let mut i = template.clone();
    i.opcode = opcode;
    i.kind = Kind::Generic {
        operands: std::default::Default::default(),
    };
    i
}

impl<'a> Lower<'a> {
    fn take(&mut self, opcode: Op) -> Option<&'a Instruction> {
        self.input.first().filter(|i| i.opcode == opcode)?;
        self.input.split_off_first()
    }

    fn switch(&mut self, selector: &Operand, depth: usize) -> Result<()> {
        plain(selector)?;
        let mut labels = BTreeSet::new();
        let mut arms = 0;
        while let Some(case) = self.take(Case) {
            if arms != 0 {
                self.out.push(marker(case, Else));
            }
            arms += 1;
            let mut branch = case.clone();
            let Kind::Generic { operands } = &mut branch.kind else {
                bail!("invalid switch label")
            };
            while let Some(next) = self.take(Case) {
                ensure!(labels.len() + operands.len() < 64, "excessive cases");
                operands.push(next.operands()[0].clone());
            }
            for label in operands.iter() {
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
            }
            operands.insert(0, selector.clone());
            self.out.push(branch);
            ensure!(
                self.block(depth, true)? != Exit::Next,
                "unterminated switch arm"
            );
        }
        ensure!(arms != 0, "missing switch case");
        if let Some(otherwise) = self.take(Default) {
            self.out.push(marker(otherwise, Else));
            ensure!(
                self.block(depth, true)? != Exit::Next,
                "unterminated default"
            );
        }
        let end = self.take(EndSwitch).context("expected endswitch")?;
        self.out
            .extend(std::iter::repeat_n(marker(end, EndIf), arms));
        Ok(())
    }

    fn block(&mut self, depth: usize, in_case: bool) -> Result<Exit> {
        ensure!(depth <= 64, "excessive nesting");
        let mut exit = Exit::Next;
        let mut guards = Vec::new();
        while let Some(i) = self.input.first() {
            if matches!(
                i.opcode,
                Case | Default | EndSwitch | Else | EndIf | EndLoop
            ) {
                break;
            }
            ensure!(exit == Exit::Next, "instruction after switch exit");
            self.input = &self.input[1..];
            match i.opcode {
                Switch => self.switch(&i.operands()[0], depth + 1)?,
                Loop => {
                    self.out.push(i.clone());
                    self.block(depth + 1, false)?;
                    let end = self.take(EndLoop).context("expected endloop")?;
                    self.out.push(end.clone());
                }
                If => {
                    self.out.push(i.clone());
                    let yes = self.block(depth + 1, in_case)?;
                    let split = self.out.len();
                    let no = if let Some(other) = self.take(Else) {
                        self.out.push(other.clone());
                        self.block(depth + 1, in_case)?
                    } else {
                        Exit::Next
                    };
                    let end = self.take(EndIf).context("expected endif")?;
                    // Leave a continuing arm open until its suffix exits. A
                    // deferred else keeps all effects in the original branch.
                    match (yes, no) {
                        (Exit::Next, Exit::Break) => guards.push((self.out.split_off(split), end)),
                        (Exit::Break, Exit::Next) => {
                            if split == self.out.len() {
                                self.out.push(marker(end, Else));
                            }
                            guards.push((Vec::new(), end));
                        }
                        _ => {
                            self.out.push(end.clone());
                            if yes != Exit::Next && no != Exit::Next {
                                exit = if yes == no { yes } else { Exit::Break };
                            }
                        }
                    }
                }
                Break if in_case => exit = Exit::Break,
                Breakc if in_case => {
                    let mut guard = i.clone();
                    guard.opcode = If;
                    guard.test_nonzero ^= true;
                    self.out.push(guard);
                    guards.push((Vec::new(), i));
                }
                _ => {
                    if in_case && i.opcode == Ret {
                        exit = Exit::Return;
                    }
                    self.out.push(i.clone());
                }
            }
        }
        ensure!(
            guards.is_empty() || exit != Exit::Next,
            "unresolved conditional break"
        );
        for (alternate, end) in guards.into_iter().rev() {
            exit = Exit::Break;
            self.out.extend(alternate);
            self.out.push(marker(end, EndIf));
        }
        Ok(exit)
    }
}
