//! Simulated meshes can supply zero normals. Guard only the
//! reciprocal used to normalize that same normal, never a general rsqrt.
use super::*;

fn scalar(lane: Lane, id: u32) -> bool {
    matches!(lane, Lane::Value {
        base: Base::Result { id: value, width: 1, .. }, ty: Float, component: None
    } if id == value)
}

fn matrix_row(src: &Source, rows: &[Row]) -> Option<Row> {
    match float_vector(src, 3)? {
        Base::Constant(slot, offset) => Some(Row {
            array: Array::Constant(slot),
            offset,
            lane: Lane::Literal(0),
        }),
        Base::Named(id, Symbol::BufferRow) => {
            let row = *rows.get(id as usize)?;
            matches!(row.array, Array::Instance(_, stride) if row.offset < stride).then_some(row)
        }
        _ => None,
    }
}

fn measured_normal(
    vector: &[Lane],
    before: &[Statement],
    normals: u32,
    rows: &[Row],
) -> Option<()> {
    if let Lane::Value {
        base: Base::Input(slot, false),
        ..
    } = vector[0]
    {
        let mut mask = 0u8;
        for &v in vector {
            let Lane::Value {
                base: Base::Input(n, false),
                ty: Float,
                component: Some(i),
            } = v
            else {
                return None;
            };
            if n != slot || mask & (1 << i) != 0 {
                return None;
            }
            mask |= 1 << i;
        }
        return (normals & (1 << slot) != 0).then_some(());
    }

    // Three DP3s must read NORMAL.xyz and successive rows of one matrix.
    // For instancing the relative index must agree too.
    if vector.len() != 3 || before.len() < 3 {
        return None;
    }
    let mut origin = None;
    for (i, stmt) in before[before.len() - 3..].iter().enumerate() {
        let (id, _, Op::Dp3, [input, matrix]) = stmt.plain_float()? else {
            return None;
        };
        let Base::Input(slot, false) = float_vector(input, 3)? else {
            return None;
        };
        if normals & (1 << slot) == 0 || !scalar(vector[i], id) {
            return None;
        }
        let mut row = matrix_row(matrix, rows)?;
        row.offset = row.offset.checked_sub(i as u32)?;
        if *origin.get_or_insert((slot, row)) != (slot, row) {
            return None;
        }
    }
    Some(())
}

fn normal_scale(code: &[Statement], normals: u32, rows: &[Row], live: &Live) -> Option<Lane> {
    let [before @ .., dot, rsq, mul] = code else {
        return None;
    };
    let (_, _, Op::Mul, [a, b]) = mul.plain_float()? else {
        return None;
    };
    let (scale, _, Op::Rsq, [d]) = rsq.plain_float()? else {
        return None;
    };
    let (length, _, Op::Dp2 | Op::Dp3 | Op::Dp4, [x, y]) = dot.plain_float()? else {
        return None;
    };
    if live.values[scale as usize]
        || live.values[length as usize]
        || d.size != 1
        || !scalar(d.lanes[0], length)
        || x != y
    {
        return None;
    }
    let (factor, vector) = if scalar(a.lanes[0], scale) {
        (a, b)
    } else {
        (b, a)
    };
    let measured = x.values();
    if !factor.values().iter().all(|&v| scalar(v, scale))
        || !vector.values().starts_with(measured)
        || !vector.values().iter().all(|v| measured.contains(v))
    {
        return None;
    }
    measured_normal(measured, before, normals, rows)?;
    Some(d.lanes[0])
}

impl Block {
    pub(super) fn guard_normals(&mut self, normals: u32, rows: &[Row], live: &mut Live) {
        // Adjacency excludes earlier consumers. Liveness excludes later ones.
        for i in (0..self.len()).rev() {
            if let Some(length) = normal_scale(&self.0[..=i], normals, rows, live)
                && let Statement::Define { rhs, .. } = &mut self.0[i - 1]
            {
                *rhs = Expression::NormalScale(length);
            }
            let stmt = &mut self.0[i];
            stmt.visit_inputs(|v| live.keep(v));
            for block in stmt.children_mut().rev() {
                block.guard_normals(normals, rows, live);
            }
        }
    }
}
