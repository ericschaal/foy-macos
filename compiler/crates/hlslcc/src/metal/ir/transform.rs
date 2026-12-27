//! Recognize a 3D transform composed with a uniform transform. The three
//! spatial rows often precede sampling, with the homogeneous row used later.
use super::*;
use crate::values::operand;

#[derive(Clone)]
struct Product {
    input: [Lane; 4],
    output: [u32; 4],
}

#[derive(Clone)]
pub(super) struct Transform {
    products: [Product; 3],
    columns: [Base; 4],
}

fn product(code: &[Statement]) -> Option<(Product, [Base; 4])> {
    let mut origin = None;
    let mut columns = [(0, 0); 4];
    for (column, s) in columns.iter_mut().zip(code.first_chunk::<4>()?) {
        let (id, 1, Op::Dp4, [x, y]) = s.plain_float()? else {
            return None;
        };
        let Base::Constant(slot, offset) = float_vector(y, 4)? else {
            return None;
        };
        if *origin.get_or_insert((x, slot)) != (x, slot) {
            return None;
        }
        *column = (offset, id);
    }
    let (x, slot) = origin?;
    if x.size != 4 {
        return None;
    }
    columns.sort_unstable();
    if columns
        .windows(2)
        .any(|p| p[0].0.checked_add(1) != Some(p[1].0))
    {
        return None;
    }
    Some((
        Product {
            input: x.lanes,
            output: columns.map(|(_, id)| id),
        },
        columns.map(|(offset, _)| Base::Constant(slot, offset)),
    ))
}

impl Transform {
    fn find(code: &[Statement]) -> Option<(Self, usize, usize)> {
        let (first, columns) = product(code)?;
        // All rows must already be available at the first dot product.
        let sources = first.input.map(Lane::result_id);
        if sources.contains(&None) {
            return None;
        }
        let next = |from: usize| {
            for i in from..=from + 4 {
                let s = code.get(i)?;
                if let Some((row, rhs)) = product(&code[i..]) {
                    return (rhs == columns && row.input.map(Lane::result_id) == sources)
                        .then_some((row, i));
                }
                if !s.pure_arithmetic() {
                    break;
                }
            }
            None
        };
        let (second, j) = next(4)?;
        let (third, k) = next(j + 4)?;
        Some((
            Self {
                products: [first, second, third],
                columns,
            },
            j,
            k,
        ))
    }

    pub(super) fn visit_inputs(&self, mut visit: impl FnMut(&[Lane])) {
        for column in self.columns {
            visit(&float_lanes(column));
        }
        for p in &self.products {
            visit(&p.input);
        }
    }

    pub(super) fn render(&self, out: &mut String, indent: usize) -> Result<()> {
        let id = self.products[0].output[0];
        let [a, b, c] = self.products.each_ref().map(|p| operand(&p.input, Float));
        let [x, y, z, w] = self.columns;
        write!(
            out,
            "const float3x4 mtx{id} = transformRows(float3x4({a}, {b}, {c}), float4x4({x}, {y}, {z}, {w}));"
        )?;
        for (i, p) in self.products.iter().enumerate() {
            for (j, dst) in p.output.iter().enumerate() {
                write!(
                    out,
                    "\n{:indent$}const float v{dst} = mtx{id}[{i}][{j}];",
                    ""
                )?;
            }
        }
        Ok(())
    }
}

impl Block {
    // Only version one tight group. Additional branches can outweigh the saved dots.
    pub(super) fn specialize_transform(&mut self) {
        for i in 0..self.len() {
            if let Some((matrix, j, k)) = Transform::find(&self.0[i..]) {
                self.0.drain(i + k..i + k + 4);
                self.0.drain(i + j..i + j + 4);
                self.0
                    .splice(i..i + 4, [Statement::Transform(Box::new(matrix))]);
                break;
            }
        }
    }

    pub(in crate::metal) fn uses_transform(&self) -> bool {
        self.0.iter().any(|s| matches!(s, Statement::Transform(_)))
    }
}
