//! MSL §5.11 requires a vertex function writing device memory to return void.
//! A write-only UAV lets two passes replay the same immutable draw inputs.
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Pass {
    Stores,
    Raster,
}

impl Block {
    pub(in crate::metal) fn split_vertex_stores(
        &mut self,
        defs: &Definitions,
    ) -> Result<Option<Self>> {
        if !self.check_vertex_stores()? {
            return Ok(None);
        }
        let mut stores = self.clone();
        stores.project_vertex(Pass::Stores);
        stores.eliminate_dead(&mut Live::new(defs));
        if self.direct_outputs() {
            self.0.retain(|stmt| matches!(stmt, Statement::Output(_)));
        } else {
            self.project_vertex(Pass::Raster);
            self.eliminate_dead(&mut Live::new(defs));
        }
        Ok(Some(stores))
    }

    fn check_vertex_stores(&self) -> Result<bool> {
        let mut writes = false;
        for stmt in &self.0 {
            if let Statement::Buffer(op) = stmt {
                match op.as_ref() {
                    BufferOp::Store { .. } => writes = true,
                    BufferOp::Load { address, .. } if address.view.read_only() => (),
                    BufferOp::Load { .. } | BufferOp::Counter { .. } | BufferOp::Atomic { .. } => {
                        bail!("vertex storage requires write-only UAVs")
                    }
                    BufferOp::Indexed { .. }
                    | BufferOp::TableStore { .. }
                    | BufferOp::Length { .. } => (),
                    BufferOp::Barrier(_) | BufferOp::Shared { .. } => {
                        bail!("invalid vertex synchronization")
                    }
                }
            }
            for block in stmt.children() {
                writes |= block.check_vertex_stores()?;
            }
        }
        Ok(writes)
    }

    fn project_vertex(&mut self, pass: Pass) {
        self.0.retain_mut(|stmt| {
            for block in stmt.children_mut() {
                block.project_vertex(pass);
            }
            match stmt {
                Statement::Output(_) => pass == Pass::Raster,
                Statement::Buffer(op) if matches!(op.as_ref(), BufferOp::Store { .. }) => {
                    pass == Pass::Stores
                }
                Statement::Flow(flow) if pass == Pass::Stores => {
                    if let Flow::Return { output, .. } = flow.as_mut() {
                        *output = ReturnValue::Void;
                    }
                    true
                }
                _ => true,
            }
        });
    }

    // Skip entire storage loops when all outputs are unconditional copies
    // of entry values. Early returns or nested writes keep the original flow.
    fn direct_outputs(&self) -> bool {
        let returns =
            |s: &Statement| matches!(s, Statement::Flow(f) if matches!(**f, Flow::Return { .. }));
        self.0.iter().all(|stmt| {
            if matches!(stmt, Statement::Output(_)) {
                let mut direct = true;
                stmt.visit_inputs(|args| {
                    direct &= args.iter().all(|lane| {
                        matches!(
                            lane,
                            Lane::Literal(_)
                                | Lane::Value {
                                    base: Base::Constant(..) | Base::Input(..) | Base::Builtin(_),
                                    ..
                                }
                        )
                    });
                });
                direct
            } else {
                !returns(stmt)
                    && !stmt
                        .children()
                        .any(|b| b.any(&|s| returns(s) || matches!(s, Statement::Output(_))))
            }
        })
    }
}
