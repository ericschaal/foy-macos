//! Separate the frequently repeated sample from its conditional exit.
//! The inner loop can continue on a single quad vote when no lane hits
//! or crosses a bound. All four lanes still sample at the same step.
use super::*;
use texture::TextureOp;

mod deferred;
use deferred::Deferred;

#[derive(Clone)]
pub(in crate::metal) struct March {
    pub(super) check: Block,
    pub(super) step: Block,
    pub(super) shade: Block,
    pub(super) deferred: Option<Deferred>,
    pub(super) stop: Predicate,
    pub(super) test: Predicate,
    active: u32,
    hit: u32,
    exports: Vec<(u32, Type, usize)>,
}

fn flow(s: &Statement) -> Option<&Flow> {
    if let Statement::Flow(f) = s {
        Some(f)
    } else {
        None
    }
}

fn arithmetic(s: &Statement) -> bool {
    matches!(s, Statement::Define {rhs:Expression::Arithmetic {key,..},..}
        if !crate::alu::derivative(key.opcode))
}

#[derive(Default)]
struct Uses {
    heads: BTreeSet<u32>,
    merges: BTreeSet<u32>,
    values: BTreeSet<u32>,
}

impl Uses {
    fn read(&mut self, s: &Statement) {
        s.visit_all_inputs(&mut |lanes| {
            for lane in lanes {
                if let Lane::Value { base, .. } = lane {
                    match *base {
                        Base::Head { id, .. } => {
                            self.heads.insert(id);
                        }
                        Base::Merge(id) => {
                            self.merges.insert(id);
                        }
                        Base::Result { id, .. } => {
                            self.values.insert(id);
                        }
                        _ => (),
                    }
                }
            }
        });
    }
}

impl Block {
    pub(super) fn schedule_march(&mut self) {
        // Only terminal sampling arms have a complete list of observable exits.
        let Some(Statement::Flow(tail)) = self.0.last_mut() else {
            return;
        };
        let Flow::Tail { sample, .. } = tail.as_mut() else {
            return;
        };
        let mut after = Uses::default();
        for s in sample.0.iter_mut().rev() {
            if matches!(s, Statement::Output(_)) {
                after.read(s);
                continue;
            }
            if let Some(Flow::Loop(Header::Masked { active, peel: true }, body)) = flow(s)
                && let Some(march) = March::recognize(*active, body, &after.merges)
            {
                *s = Statement::Flow(Box::new(Flow::March(Box::new(march))));
            }
            return;
        }
    }
}

impl March {
    fn recognize(active: u32, body: &Block, outputs: &BTreeSet<u32>) -> Option<Self> {
        let start = body
            .0
            .iter()
            .position(|s| matches!(s, Statement::Flow(_)))?;
        let (head, rest) = body.0.split_at(start);
        let (guard, rest) = rest.split_first()?;
        let Flow::Retire {
            active: a,
            mask: Mask::When(b, ref stop),
            vote: true,
        } = *flow(guard)?
        else {
            return None;
        };
        let at = rest.iter().position(|s| matches!(s, Statement::Flow(_)))?;
        let (work, rest) = rest.split_at(at);
        let [flag, branch, advance @ ..] = rest else {
            return None;
        };
        let Flow::Hit {
            id: hit,
            active: c,
            ref test,
        } = *flow(flag)?
        else {
            return None;
        };
        let Flow::If(Predicate::AnyHit(id), exit, None) = flow(branch)? else {
            return None;
        };
        let (retire, exit) = exit.0.split_last()?;
        if [a, b, c] != [active; 3]
            || *id != hit
            || !matches!(flow(retire)?, Flow::Retire {active:a,mask:Mask::Hit(h),vote:false} if *h==hit && *a==active)
            || work.iter().filter_map(Statement::simple_sample_id).count() != 1
            || work
                .iter()
                .any(|s| !arithmetic(s) && s.simple_sample_id().is_none())
        {
            return None;
        }
        let count = head
            .iter()
            .take_while(|s| matches!(s, Statement::Snapshot(_)))
            .count();
        if !head[count..].iter().all(arithmetic) {
            return None;
        }

        // Only a read-only exit ending in masked assignments can be postponed.
        let mut uses = Uses::default();
        let mut hit_writes = BTreeMap::new();
        for (i, s) in exit.iter().enumerate() {
            uses.read(s);
            match flow(s) {
                Some(Flow::Assign {
                    id,
                    value,
                    mask: Some(Mask::Hit(h)),
                    ..
                }) if *h == hit => {
                    hit_writes.insert(*id, (i, *value));
                }
                Some(Flow::Blend { .. }) => (),
                None if arithmetic(s) || s.simple_sample_id().is_some() => (),
                _ => return None,
            }
        }
        if !uses.heads.is_empty() || !uses.merges.is_empty() {
            return None;
        }
        let mut exports = Vec::new();
        let mut step = Block(head[..count].to_vec());
        for s in work {
            match s {
                Statement::Define { id, ty, width, rhs } if uses.values.contains(id) => {
                    exports.push((*id, *ty, *width));
                    step.flow(Flow::Set {
                        id: *id,
                        rhs: rhs.clone(),
                    });
                }
                Statement::Texture(t) if matches!(t.as_ref(), TextureOp::Read{id,..} if uses.values.contains(id)) =>
                {
                    return None;
                }
                _ => step.0.push(s.clone()),
            }
            uses.read(s);
        }
        uses.read(flag);
        let mut remove = BTreeSet::new();
        for s in advance {
            if arithmetic(s) {
                step.0.push(s.clone());
            } else {
                let Flow::Assign {
                    id,
                    value,
                    ty,
                    mask: Some(Mask::Active(a)),
                } = *flow(s)?
                else {
                    return None;
                };
                if a != active || uses.merges.contains(&id) {
                    return None;
                }
                if let Some(&(i, other)) = hit_writes.get(&id) {
                    // Hit and continue commit the same value. Freeze retired
                    // coordinates for the neighboring lanes' next derivatives.
                    if value != other {
                        return None;
                    }
                    remove.insert(i);
                    step.0.push(s.clone());
                } else {
                    // The loop counter can advance for retired lanes only if
                    // neither sampling nor a final output observes it.
                    if outputs.contains(&id) || uses.heads.contains(&id) {
                        return None;
                    }
                    step.flow(Flow::Assign {
                        id,
                        value,
                        ty,
                        mask: None,
                    });
                }
            }
        }
        for s in advance {
            uses.read(s);
        }
        if remove.is_empty()
            || head[count..]
                .iter()
                .any(|s| matches!(s, Statement::Define{id,..} if uses.values.contains(id)))
        {
            return None;
        }
        let mut shade = Block(
            exit.iter()
                .enumerate()
                .filter(|(i, _)| !remove.contains(i))
                .map(|(_, s)| s.clone())
                .collect(),
        );
        let deferred = Deferred::plan(&mut shade, &exports, hit);
        Some(Self {
            deferred,
            active,
            hit,
            stop: stop.clone(),
            test: test.clone(),
            check: Block(head.to_vec()),
            step,
            shade,
            exports,
        })
    }

    pub(super) fn render(&self, out: &mut String, indent: usize) -> Result<()> {
        let (a, h) = (self.active, self.hit);
        let pad = " ".repeat(indent);
        writeln!(out, "bool active{a} = takeTail;\n{pad}do {{\n{pad}    {{")?;
        self.check.render_at(out, indent + 8)?;
        writeln!(
            out,
            "{pad}        active{a} &= !({});\n{pad}    }}",
            self.stop
        )?;
        writeln!(out, "{pad}    if (!quad_any(active{a})) break;")?;
        for (id, ty, width) in &self.exports {
            writeln!(out, "{pad}    {} v{id};", ty.vector(*width))?;
        }
        if let Some(deferred) = &self.deferred {
            writeln!(out, "{pad}    bool hit{h};")?;
            self.render_deferred(deferred, out, indent + 4)?;
            write!(out, "{pad}}} while (false);")?;
            return Ok(());
        }
        writeln!(out, "{pad}    bool hit{h}, live{a};")?;
        self.iteration(out, indent + 4, false)?;
        self.exit(out, indent + 4)?;
        writeln!(out, "{pad}    if (!quad_any(active{a})) break;")?;
        writeln!(out, "{pad}    do {{\n{pad}        while (true) {{")?;
        for _ in 0..2 {
            self.iteration(out, indent + 12, true)?;
        }
        writeln!(out, "{pad}        }}")?;
        self.exit(out, indent + 8)?;
        write!(
            out,
            "{pad}    }} while (quad_any(active{a}));\n{pad}}} while (false);"
        )?;
        Ok(())
    }

    fn sample_step(&self, out: &mut String, indent: usize) -> Result<()> {
        let (a, h) = (self.active, self.hit);
        let pad = " ".repeat(indent);
        self.step.render_at(out, indent)?;
        writeln!(out, "{pad}hit{h} = active{a} & ({});", self.test)?;
        writeln!(out, "{pad}bool inRange;\n{pad}{{")?;
        self.check.render_at(out, indent + 4)?;
        writeln!(out, "{pad}    inRange = !({});\n{pad}}}", self.stop)?;
        Ok(())
    }

    fn iteration(&self, out: &mut String, indent: usize, repeat: bool) -> Result<()> {
        let (a, h) = (self.active, self.hit);
        let pad = " ".repeat(indent);
        writeln!(out, "{pad}{{")?;
        self.sample_step(out, indent + 4)?;
        // A frozen helper can remain out of range for many more samples.
        writeln!(
            out,
            "{pad}    const bool retire = hit{h} | (active{a} & !inRange);"
        )?;
        writeln!(out, "{pad}    live{a} = active{a} && !retire;")?;
        if repeat {
            writeln!(out, "{pad}    if (quad_any(retire)) break;")?;
        }
        writeln!(out, "{pad}}}")?;
        Ok(())
    }

    fn exit(&self, out: &mut String, indent: usize) -> Result<()> {
        let (a, h) = (self.active, self.hit);
        let pad = " ".repeat(indent);
        writeln!(out, "{pad}if (quad_any(hit{h})) {{")?;
        self.shade.render_at(out, indent + 4)?;
        writeln!(out, "{pad}}}\n{pad}active{a} = live{a};")?;
        Ok(())
    }
}
