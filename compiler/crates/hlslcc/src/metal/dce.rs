//! Remove unused arithmetic from straight-line SSA after folding. Only explicit
//! pure definitions are candidates. Other instructions keep their inputs live.
use super::*;
use std::ops::Range;

struct Definition {
    id: usize,
    text: Range<usize>,
    inputs: Range<usize>,
}

pub(super) struct Dce {
    live: Vec<bool>,
    inputs: Vec<usize>,
    definitions: Vec<Definition>,
}

fn result(lane: &Lane) -> Option<usize> {
    match lane {
        Lane::Value {
            base: Base::Result { id, .. },
            ..
        } => Some(*id as usize),
        _ => None,
    }
}

impl Dce {
    pub(super) fn new(body: &[Instruction]) -> Option<Self> {
        // Branches can move, copy or merge definitions during lowering.
        if body
            .iter()
            .any(|i| matches!(i.opcode, Op::If | Op::Case | Op::Loop))
        {
            return None;
        }
        Some(Self {
            live: vec![false; body.len()],
            inputs: Vec::new(),
            definitions: Vec::new(),
        })
    }

    pub(super) fn keep(&mut self, values: &[Lane]) {
        for id in values.iter().filter_map(result) {
            self.live[id] = true;
        }
    }

    pub(super) fn operands<'a>(&mut self, values: impl Iterator<Item = &'a Lane>) {
        self.inputs.extend(values.filter_map(result));
    }

    pub(super) fn define(&mut self, id: u32, text: Range<usize>) {
        let start = self.definitions.last().map_or(0, |d| d.inputs.end);
        self.definitions.push(Definition {
            id: id as usize,
            text,
            inputs: start..self.inputs.len(),
        });
    }

    pub(super) fn eliminate(mut self, body: &mut String) {
        // SSA references point backwards, so one reverse walk reaches every dependency.
        for def in self.definitions.iter().rev() {
            if self.live[def.id] {
                for &id in &self.inputs[def.inputs.clone()] {
                    self.live[id] = true;
                }
            }
        }
        let mut start = 0;
        let mut compact = String::new();
        for def in self.definitions {
            if !self.live[def.id] {
                compact.push_str(&body[start..def.text.start]);
                start = def.text.end;
            }
        }
        if start != 0 {
            compact.push_str(&body[start..]);
            *body = compact;
        }
    }
}
