//! Optional capability for a post-processing adapter. Only advertise it
//! after every selectable Metal fragment proves it writes the same local
//! float4 to both color targets. No generated source is changed.
use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};
use regex::Regex;

use crate::{
    blob::{FRAGMENT, Program, Table},
    schema::Shader,
    volume::full_overwrite,
};

const OUTPUT: &str = "struct Mtl_FragmentOut\n{\n    float4 SV_Target0 [[ color(xlt_remap_o[0]) ]];\n    float4 SV_Target1 [[ color(xlt_remap_o[1]) ]];\n};";
const RUST_OUTPUT: &str = "struct Output {\n    float4 o0 [[ color(xlt_remap_o[0]) ]];\n    float4 o1 [[ color(xlt_remap_o[1]) ]];\n};";
const DIRECTIVES: [&str; 7] = [
    "#include <metal_stdlib>",
    "#include <metal_texture>",
    "#if !(__HAVE_FMA__)",
    "#define fma(a,b,c) ((a) * (b) + (c))",
    "#endif",
    "#ifndef XLT_REMAP_O",
    "#define XLT_REMAP_O {0, 1, 2, 3, 4, 5, 6, 7}",
];

struct Proof {
    unsafe_effect: Regex,
    tail: Regex,
    rust_tail: Regex,
    symbol: Regex,
}

impl Proof {
    fn new() -> Result<Self> {
        Ok(Self {
            unsafe_effect: Regex::new(
                r"\b(?:if|for|switch|while|do|discard_fragment|device|threadgroup|volatile|atomic_\w+|write|read_write|depth|sample_mask)\b",
            )?,
            tail: Regex::new(
                r"    output\.SV_Target0 = (u_xlat[0-9]+);\n    output\.SV_Target1 = (u_xlat[0-9]+);\n    return output;\n\}\s*\z",
            )?,
            rust_tail: Regex::new(
                r"    out\.o0 = (v[0-9]+);\n    out\.o1 = (v[0-9]+);\n    return out;\n\}\s*\z",
            )?,
            symbol: Regex::new(r"^#define xlatMtlMain f[0-9a-f]{10}$")?,
        })
    }

    fn accepts(&self, code: &str) -> bool {
        let (output, declarations, body) = if let Some((head, body)) =
            code.split_once("fragment Output xlatMtlMain(")
        {
            (RUST_OUTPUT, head, body)
        } else if let Some((head, body)) = code.split_once("fragment Mtl_FragmentOut xlatMtlMain(")
        {
            (OUTPUT, head, body)
        } else {
            return false;
        };
        if code.matches(output).count() != 1
            || code.matches("[[ color(").count() != 2
            || code.contains("//")
            || code.contains("/*")
            || code.contains('\\')
            || !declarations.contains(output)
            || declarations
                .lines()
                .filter(|l| l.contains('#'))
                .any(|l| !DIRECTIVES.contains(&l.trim()) && !self.symbol.is_match(l))
            || self.unsafe_effect.is_match(body)
            || body.matches("return").count() != 1
        {
            return false;
        }
        if output == RUST_OUTPUT {
            let Some(tail) = self.rust_tail.captures(body) else {
                return false;
            };
            let prefix = &body[..body.len() - tail[0].len()];
            // Only the two generated register initializers may contain braces.
            let Some((args, statements)) = prefix.split_once(") {\n    Output out = {};\n") else {
                return false;
            };
            let statements = statements
                .strip_prefix("    Input in = {};\n")
                .unwrap_or(statements);
            return tail[1] == tail[2]
                && !args.contains(['{', '}', '#'])
                && !statements.contains(['{', '}', '#'])
                && !statements.contains("out")
                && statements.contains(&format!("    const float4 {} = ", &tail[1]));
        }
        let Some(tail) = self.tail.captures(body) else {
            return false;
        };
        let prefix = &body[..body.len() - tail[0].len()];
        code.matches("SV_Target").count() == 4
            && tail[1] == tail[2]
            && prefix.matches('{').count() == 1
            && !prefix.contains(['}', '#'])
            && prefix.matches("output").count() == 1
            && prefix.contains("Mtl_FragmentOut output;")
            && prefix.contains(&format!("    float4 {};\n", &tail[1]))
            && prefix.contains(&format!("\n    {} = ", &tail[1]))
    }
}

fn eligible(shader: &Shader, table: &Table) -> Result<bool> {
    let parsed = &shader.parsed_form;
    let [sub] = parsed.sub_shaders.as_slice() else {
        return Ok(false);
    };
    if !parsed.fallback_name.is_empty()
        || !parsed.dependencies.is_empty()
        || !shader.dependencies.is_empty()
        || sub.passes.is_empty()
    {
        return Ok(false);
    }
    let mut indices = BTreeSet::new();
    for pass in &sub.passes {
        if !full_overwrite(pass) || pass.state.rt_blend0 != pass.state.rt_blend1 {
            return Ok(false);
        }
        let stage = &pass.prog_fragment;
        let variants = stage.player_sub_programs.iter().flatten();
        let metal = variants
            .clone()
            .filter(|e| e.gpu_program_type == FRAGMENT as i8)
            .collect::<Vec<_>>();
        if !stage.sub_programs.is_empty() || metal.is_empty() || variants.count() != metal.len() * 2
        {
            return Ok(false);
        }
        indices.extend(metal.iter().map(|v| v.blob_index as usize));
    }
    let proof = Proof::new()?;
    for index in indices {
        let program = Program::parse(table.records.get(index).context("missing fragment")?)?;
        let source = program.metal_source()?;
        if program.kind != FRAGMENT || !proof.accepts(source) {
            return Ok(false);
        }
    }
    Ok(true)
}

const CAPABILITY: &str = "float4-v1";

fn tags<'a>(shader: &'a Shader, tag: &'a str) -> impl Iterator<Item = &'a str> {
    shader
        .parsed_form
        .sub_shaders
        .iter()
        .flat_map(|s| s.tags.tags.iter())
        .filter(move |(key, _)| key.eq_ignore_ascii_case(tag))
        .map(|(_, value)| value.as_str())
}

pub fn annotate(shader: &mut Shader, table: &Table, tag: &str) -> Result<()> {
    ensure!(
        tags(shader, tag).next().is_none(),
        "color capability tag is already in use"
    );
    if eligible(shader, table)? {
        shader.parsed_form.sub_shaders[0]
            .tags
            .tags
            .insert(tag.into(), CAPABILITY.into());
    }
    Ok(())
}

pub fn verified(shader: &Shader, table: &Table, tag: Option<&str>) -> Result<bool> {
    let Some(tag) = tag else { return Ok(false) };
    let expected = eligible(shader, table)?;
    ensure!(
        tags(shader, tag).eq(expected.then_some(CAPABILITY)),
        "incorrect color capability tag"
    );
    Ok(expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_colors_must_be_the_same_unconditional_result() -> Result<()> {
        let proof = Proof::new()?;
        let fragment = format!(
            "{OUTPUT}\nfragment Mtl_FragmentOut xlatMtlMain() {{\n    Mtl_FragmentOut output;\n    float4 u_xlat0;\n    u_xlat0 = float4(1);\n    output.SV_Target0 = u_xlat0;\n    output.SV_Target1 = u_xlat0;\n    return output;\n}}\n"
        );
        assert!(proof.accepts(&fragment));
        assert!(!proof.accepts(&fragment.replace("Target1 = u_xlat0", "Target1 = u_xlat1")));
        assert!(!proof.accepts(&fragment.replace("float4(1);", "float4(1); discard_fragment();")));
        Ok(())
    }

    #[test]
    fn rust_outputs_require_one_shared_constant_and_no_other_effects() -> Result<()> {
        let proof = Proof::new()?;
        let code = format!(
            "{RUST_OUTPUT}\nfragment Output xlatMtlMain() {{\n    Output out = {{}};\n    Input in = {{}};\n    const float4 v7 = in.v1;\n    out.o0 = v7;\n    out.o1 = v7;\n    return out;\n}}\n"
        );
        assert!(proof.accepts(&code));
        for (from, to) in [
            ("o1 = v7", "o1 = v8"),
            ("const float4", "float4"),
            ("in.v1;", "in.v1; out.o1.x = 0;"),
            ("in.v1;", "in.v1; discard_fragment();"),
            ("in.v1;", "in.v1; if (false)"),
            ("float4 o0", "half4 o0"),
        ] {
            assert!(!proof.accepts(&code.replace(from, to)));
        }
        Ok(())
    }
}
