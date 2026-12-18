//! Recover small constant-buffer lookups from integer masks, one SSA lane at a time.
use super::*;
use Lane::Literal;

struct Lookup {
    index: Lane,
    root: Option<(Lane, f32)>,
    entries: [Lane; 4],
}

// Find the first normal input whose rounded sqrt and product reach the cutoff.
// Squaring (cutoff / scale) can put the transition one or more floats away.
fn root_threshold(scale: f32, cutoff: f32) -> Option<u32> {
    let reaches = |bits| f32::from_bits(bits).sqrt() * scale >= cutoff;
    let (mut lo, mut hi) = (f32::MIN_POSITIVE.to_bits(), f32::MAX.to_bits());
    if !scale.is_normal() || scale <= 0.0 || reaches(lo) || !reaches(hi) {
        return None;
    }
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if reaches(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Some(hi)
}

fn scaled_root(pure: &BTreeMap<Rc<ValueKey>, (u32, Type)>, index: Lane) -> Option<(Lane, f32)> {
    let operands = |lane, op: Op| {
        let Lane::Value {
            base: Base::Result { id, .. },
            component,
            ..
        } = lane
        else {
            return None;
        };
        let (key, _) = pure.iter().find(|(_, result)| result.0 == id)?;
        (key.opcode == op.to_u32()
            && !key.saturate
            && key.args.iter().all(|arg| !arg.abs && !arg.negate))
        .then_some((&key.args, usize::from(component.unwrap_or(0))))
    };
    let (input, scale) = if let Some((args, c)) = operands(index, Op::Mul) {
        match (args[0].values()[c], args[1].values()[c]) {
            (Literal(k), v) | (v, Literal(k)) => (v, f32::from_bits(k)),
            _ => return None,
        }
    } else {
        (index, 1.0)
    };
    let (args, c) = operands(input, Op::Sqrt)?;
    Some((args[0].values()[c], scale))
}

pub(super) struct Selection {
    entries: [Lane; 4],
    pub tests: [Option<(Lane, Lane)>; 3],
}

impl Selection {
    pub(super) fn render(&self, out: &mut String) -> Result<()> {
        for (i, test) in self.tests.iter().enumerate() {
            if test.is_some() {
                write!(out, "select({}, ", expression(&self.entries[i..=i], Uint))?;
            }
        }
        out.push_str(&expression(&self.entries[3..], Uint));
        for &(x, cutoff) in self.tests.iter().rev().flatten() {
            write!(
                out,
                ", {} >= {})",
                expression(&[x], Float),
                expression(&[cutoff], Float)
            )?;
        }
        Ok(())
    }
}

impl Lookup {
    fn select(&self) -> Option<Selection> {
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
        let tests = std::array::from_fn(|i| {
            if self.entries[i] == self.entries[i + 1] {
                return None;
            }
            let cutoff = (i + 1) as f32;
            let (x, bits) = self
                .root
                .and_then(|(v, k)| root_threshold(k, cutoff).map(|t| (v, t)))
                .unwrap_or((self.index, cutoff.to_bits()));
            Some((x, Literal(bits)))
        });
        Some(Selection {
            entries: self.entries,
            tests,
        })
    }
}

#[derive(Default)]
pub(super) struct Lookups(HashMap<(u32, usize), Lookup>);

impl Lookups {
    pub(super) fn seed(
        &mut self,
        id: u32,
        src: &Source,
        caps: &[Lane],
        pure: &BTreeMap<Rc<ValueKey>, (u32, Type)>,
    ) {
        if src.abs || src.negate {
            return;
        }
        for (c, (&index, &cap)) in src.values().iter().zip(caps).enumerate() {
            if let Literal(n @ 1..=3) = cap {
                let entries = [0, 1, 2, 3].map(|i| Literal(i.min(n)));
                let root = scaled_root(pure, index);
                self.0.insert(
                    (id, c),
                    Lookup {
                        index,
                        root,
                        entries,
                    },
                );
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
        let first = args.iter().find_map(|s| self.get(s.values()[c]))?;
        let index = first.index;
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
        Some(Lookup {
            index,
            root: first.root,
            entries,
        })
    }

    pub(super) fn fold(&mut self, id: u32, op: Op, args: &[Source]) -> Option<Selection> {
        if self.0.is_empty()
            || !matches!(
                op,
                Op::Iadd | Op::ULt | Op::IEq | Op::Movc | Op::And | Op::Or
            )
            || args.iter().any(|a| a.abs || a.negate)
        {
            return None;
        }
        let mut select = None;
        let width = args[0].values().len();
        for c in 0..width {
            let Some(lookup) = self.evaluate(op, args, c) else {
                continue;
            };
            if width == 1 && op == Op::Or {
                select = lookup.select();
            }
            self.0.insert((id, c), lookup);
        }
        select
    }
}
