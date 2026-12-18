//! Recover small constant-buffer lookups from integer masks, one SSA lane at a time.
use super::*;
use Lane::Literal;

struct Lookup {
    index: Lane,
    entries: [Lane; 4],
}

impl Lookup {
    fn select(&self) -> Option<String> {
        if !self.entries.iter().all(|v| {
            matches!(
                v,
                Lane::Value {
                    base: Base::Constant(..),
                    ..
                }
            )
        }) {
            return None;
        }
        // Positive integer thresholds implement clamped truncation, including NaN -> 0.
        let x = expression(&[self.index], Float);
        let mut rhs = expression(&self.entries[3..], Uint);
        for i in (1..4).rev() {
            if self.entries[i - 1] != self.entries[i] {
                let a = expression(&self.entries[i - 1..i], Uint);
                rhs = format!("select({a}, {rhs}, {x} >= {i}.0f)");
            }
        }
        Some(rhs)
    }
}

#[derive(Default)]
pub(super) struct Lookups(HashMap<(u32, usize), Lookup>);

impl Lookups {
    pub(super) fn seed(&mut self, id: u32, src: &Source, caps: &[Lane]) {
        if src.abs || src.negate {
            return;
        }
        for (c, (&index, &cap)) in src.values().iter().zip(caps).enumerate() {
            if let Literal(n @ 1..=3) = cap {
                let entries = [0, 1, 2, 3].map(|i| Literal(i.min(n)));
                self.0.insert((id, c), Lookup { index, entries });
            }
        }
    }

    fn get(&self, lane: Lane) -> Option<&Lookup> {
        let Lane::Value {
            base: Base::Result { id, .. },
            component,
            ..
        } = lane
        else {
            return None;
        };
        self.0.get(&(id, usize::from(component.unwrap_or(0))))
    }

    fn evaluate(&self, op: Op, args: &[Source], c: usize) -> Option<Lookup> {
        let index = args.iter().find_map(|s| self.get(s.values()[c]))?.index;
        let mut entries = [Literal(0); 4];
        for (i, entry) in entries.iter_mut().enumerate() {
            let read = |j: usize| {
                let lane = args[j].values()[c];
                self.get(lane)
                    .filter(|v| v.index == index)
                    .map_or(lane, |v| v.entries[i])
            };
            *entry = match (op, read(0), read(1)) {
                (Op::Iadd, Literal(a), Literal(b)) => Literal(a.wrapping_add(b)),
                (Op::ULt, Literal(a), Literal(b)) => Literal(0u32.wrapping_sub(u32::from(a < b))),
                (Op::IEq, Literal(a), Literal(b)) => Literal(0u32.wrapping_sub(u32::from(a == b))),
                (Op::Movc, Literal(0), _) => read(2),
                (Op::Movc, Literal(_), a) => a,
                (Op::And, Literal(0), _) | (Op::And, _, Literal(0)) => Literal(0),
                (Op::And, Literal(u32::MAX), a)
                | (Op::And, a, Literal(u32::MAX))
                | (Op::Or, Literal(0), a)
                | (Op::Or, a, Literal(0)) => a,
                _ => return None,
            };
        }
        Some(Lookup { index, entries })
    }

    pub(super) fn fold(&mut self, id: u32, op: Op, args: &[Source], rhs: &mut String) {
        if self.0.is_empty()
            || !matches!(
                op,
                Op::Iadd | Op::ULt | Op::IEq | Op::Movc | Op::And | Op::Or
            )
            || args.iter().any(|a| a.abs || a.negate)
        {
            return;
        }
        let width = args[0].values().len();
        for c in 0..width {
            let Some(lookup) = self.evaluate(op, args, c) else {
                continue;
            };
            if width == 1
                && op == Op::Or
                && let Some(select) = lookup.select()
            {
                *rhs = select;
            }
            self.0.insert((id, c), lookup);
        }
    }
}
