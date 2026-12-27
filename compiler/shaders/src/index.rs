//! Static source locations. Keep conditional branches and per-kernel defines intact.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use unity_shader_plan::Digest;

#[derive(Serialize)]
pub struct Source {
    sha256: Digest,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shader: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    blocks: Vec<Block>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pragmas: Vec<Pragma>,
    includes: Vec<Include>,
}

#[derive(Serialize)]
struct Block {
    kind: String,
    start: usize,
    end: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    defines: Vec<String>,
}

#[derive(Serialize)]
struct Pragma {
    line: usize,
    directive: String,
    arguments: Vec<String>,
}

#[derive(Serialize)]
struct Include {
    line: usize,
    name: String,
    path: String,
}

pub struct Pass<'a> {
    pub start: usize,
    pub source: String,
    pub vertex: &'a str,
    pub fragment: &'a str,
    pub geometry: Option<&'a str>,
    pub defines: &'a [String],
    pragmas: Vec<&'a Pragma>,
}

impl Pass<'_> {
    // Cover each declared keyword once without taking the Cartesian product.
    // Keep a required choice in the other groups and honor stage suffixes.
    pub fn variants(&self) -> BTreeSet<[Vec<&str>; 2]> {
        let mut groups = Vec::new();
        for pragma in &self.pragmas {
            let directive = pragma.directive.as_str();
            let words = match directive {
                "multi_compile_fog" => vec!["_", "FOG_LINEAR", "FOG_EXP", "FOG_EXP2"],
                "multi_compile_instancing" => vec!["_", "INSTANCING_ON"],
                "multi_compile"
                | "multi_compile_local"
                | "multi_compile_vertex"
                | "multi_compile_fragment"
                | "multi_compile_local_vertex"
                | "multi_compile_local_fragment"
                | "shader_feature"
                | "shader_feature_local"
                | "shader_feature_vertex"
                | "shader_feature_fragment"
                | "shader_feature_local_vertex"
                | "shader_feature_local_fragment" => {
                    pragma.arguments.iter().map(String::as_str).collect()
                }
                _ => continue,
            };
            if words.is_empty() {
                continue;
            }
            let default = if words.iter().any(|k| k.trim_matches('_').is_empty())
                || (words.len() == 1 && directive.starts_with("shader_feature"))
            {
                "_"
            } else {
                words[0]
            };
            let stages = [
                !directive.ends_with("_fragment"),
                !directive.ends_with("_vertex"),
            ];
            groups.push((stages, default, words));
        }
        let mut variants = BTreeSet::new();
        for (i, (_, _, choices)) in groups.iter().enumerate() {
            for &choice in choices {
                let mut pair = [Vec::new(), Vec::new()];
                for (j, (stages, default, _)) in groups.iter().enumerate() {
                    let word = if i == j { choice } else { *default };
                    if word.trim_matches('_').is_empty() {
                        continue;
                    }
                    for (keywords, on) in pair.iter_mut().zip(stages) {
                        if *on && !keywords.contains(&word) {
                            keywords.push(word);
                        }
                    }
                }
                if pair.iter().any(|stage| !stage.is_empty()) {
                    variants.insert(pair);
                }
            }
        }
        variants
    }
}

impl Source {
    pub fn passes(&self, text: &str) -> Result<Vec<Pass<'_>>> {
        let lines: Vec<_> = text.lines().collect();
        let mut passes = Vec::new();
        let mut shared = None;
        for block in &self.blocks {
            match block.kind.as_str() {
                "CGINCLUDE" | "HLSLINCLUDE" => {
                    ensure!(shared.replace(block).is_none(), "ambiguous shared blocks");
                    continue;
                }
                "CGPROGRAM" | "HLSLPROGRAM" => (),
                _ => continue,
            }
            let blocks = shared.into_iter().chain([block]);
            let pragmas = self
                .pragmas
                .iter()
                .filter(|p| blocks.clone().any(|b| p.line > b.start && p.line < b.end))
                .collect::<Vec<_>>();
            let entry = |stage: &str| {
                let mut entries = pragmas.iter().copied().filter(|p| p.directive == stage);
                let first = entries
                    .next()
                    .and_then(|p| p.arguments.first())
                    .map(String::as_str);
                ensure!(
                    entries.next().is_none(),
                    "ambiguous {stage} at {}",
                    block.start
                );
                Ok::<_, anyhow::Error>(first)
            };
            let (Some(vertex), Some(fragment)) = (entry("vertex")?, entry("fragment")?) else {
                continue;
            };
            let geometry = entry("geometry")?;
            // The desktop CG prelude includes transforms even for passes without UnityCG.
            let headers = (block.kind == "CGPROGRAM").then_some(
                "#include \"HLSLSupport.cginc\"\n#include \"UnityShaderVariables.cginc\"\n#include \"UnityShaderUtilities.cginc\"",
            );
            let source = headers
                .into_iter()
                .chain(blocks.flat_map(|b| lines[b.start..b.end - 1].iter().copied()))
                .collect::<Vec<_>>()
                .join("\n");
            passes.push(Pass {
                start: block.start,
                source,
                vertex,
                fragment,
                geometry,
                defines: &block.defines,
                pragmas,
            });
        }
        Ok(passes)
    }

    pub fn kernels(&self) -> impl Iterator<Item = &[String]> {
        self.pragmas
            .iter()
            .filter(|p| p.directive == "kernel")
            .map(|p| p.arguments.as_slice())
    }
}

fn uncomment(line: &str, comment: &mut bool) -> String {
    let mut chars = line.chars().peekable();
    let mut result = String::new();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        if *comment {
            if c == '*' && chars.next_if_eq(&'/').is_some() {
                *comment = false;
            }
        } else if !quoted && c == '/' && chars.next_if_eq(&'/').is_some() {
            break;
        } else if !quoted && c == '/' && chars.next_if_eq(&'*').is_some() {
            result.push(' ');
            *comment = true;
        } else {
            result.push(c);
            if c == '"' {
                quoted = !quoted;
            } else if quoted
                && c == '\\'
                && let Some(next) = chars.next()
            {
                result.push(next);
            }
        }
    }
    result
}

pub fn parse(text: &str, sha256: Digest) -> Result<Source> {
    let mut result = Source {
        sha256,
        shader: None,
        blocks: vec![],
        pragmas: vec![],
        includes: vec![],
    };
    let mut comment = false;
    let mut block = None;
    let mut defines = Vec::new();
    for (i, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = i + 1;
        let clean = uncomment(raw, &mut comment);
        let s = clean.trim();
        if block.is_none() {
            if s.split([' ', '\t', '{'])
                .next()
                .is_some_and(|p| p.eq_ignore_ascii_case("Pass"))
            {
                defines.clear();
            }
            if let Some((_, tail)) = s.to_ascii_uppercase().split_once("\"LIGHTMODE\"")
                && let Some(value) = tail.trim_start().strip_prefix('=')
                && let Some(mode) = value
                    .trim_start()
                    .strip_prefix('"')
                    .and_then(|v| v.split_once('"').map(|p| p.0))
                && matches!(
                    mode,
                    "FORWARDBASE" | "FORWARDADD" | "DEFERRED" | "SHADOWCASTER" | "META"
                )
            {
                defines.push(format!("UNITY_PASS_{mode}=1"));
            }
        }
        match s {
            "CGPROGRAM" | "HLSLPROGRAM" | "GLSLPROGRAM" | "CGINCLUDE" | "HLSLINCLUDE"
            | "GLSLINCLUDE" => {
                ensure!(
                    block.replace((s.to_owned(), line)).is_none(),
                    "nested block at {line}"
                );
            }
            "ENDCG" | "ENDHLSL" | "ENDGLSL" => {
                let (kind, start) = block.take().context("unexpected block end")?;
                ensure!(kind.starts_with(&s[3..]), "mismatched block at {line}");
                result.blocks.push(Block {
                    kind,
                    start,
                    end: line,
                    defines: std::mem::take(&mut defines),
                });
            }
            _ => {}
        }
        if let Some(name) = s
            .strip_prefix("Shader")
            .and_then(|v| v.trim_start().strip_prefix('"'))
        {
            let (name, _) = name.split_once('"').context("unclosed shader name")?;
            ensure!(
                result.shader.replace(name.into()).is_none(),
                "duplicate shader name"
            );
        }
        let Some(directive) = s.strip_prefix('#') else {
            continue;
        };
        let mut words = directive.split_whitespace();
        match words.next() {
            Some("pragma") => {
                let directive = words.next().context("missing pragma directive")?;
                let arguments: Vec<_> = words.map(String::from).collect();
                ensure!(
                    directive != "kernel" || !arguments.is_empty(),
                    "missing kernel name at {line}"
                );
                result.pragmas.push(Pragma {
                    line,
                    directive: directive.into(),
                    arguments,
                });
            }
            Some("include" | "include_with_pragmas") => {
                let name = directive
                    .split_once(['"', '<'])
                    .and_then(|(_, v)| v.split_once(['"', '>']))
                    .with_context(|| format!("expected literal include at {line}"))?
                    .0;
                result.includes.push(Include {
                    line,
                    name: name.into(),
                    path: String::new(),
                });
            }
            _ => {}
        }
    }
    ensure!(!comment && block.is_none(), "unclosed block or comment");
    Ok(result)
}

// Only resolve names inside the indexed tree, including on case-insensitive hosts.
fn relative(dir: &str, name: &str) -> Option<String> {
    let mut parts: Vec<_> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for piece in name.split('/') {
        match piece {
            "" => return None,
            "." => (),
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(piece),
        }
    }
    Some(parts.join("/"))
}

pub fn resolve(files: &mut BTreeMap<String, Source>) -> Result<()> {
    let paths = files.keys().cloned().collect::<BTreeSet<_>>();
    let mut parents: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (path, source) in files.iter_mut() {
        let dir = path.rsplit_once('/').context("missing source directory")?.0;
        for include in &mut source.includes {
            if let Some(found) = [dir, "", "builtin/CGIncludes"]
                .into_iter()
                .filter_map(|base| relative(base, &include.name))
                .find(|p| paths.contains(p))
            {
                parents.entry(found.clone()).or_default().insert(dir.into());
                include.path = found;
            }
        }
    }
    // Crest's UnderwaterEffect.hlsl refers to a file relative to its including shader.
    for (path, source) in files {
        for include in source.includes.iter_mut().filter(|i| i.path.is_empty()) {
            let matches: BTreeSet<_> = parents
                .get(path)
                .into_iter()
                .flatten()
                .filter_map(|base| relative(base, &include.name))
                .filter(|p| paths.contains(p))
                .collect();
            ensure!(
                matches.len() == 1,
                "{path}:{}: unresolved or ambiguous include {:?}",
                include.line,
                include.name
            );
            include.path = matches
                .into_iter()
                .next()
                .context("missing parent include")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source(text: &str) -> Result<Source> {
        parse(text, Digest::of(text.as_bytes()))
    }

    #[test]
    fn keeps_kernel_variants_and_ignores_comments() -> Result<()> {
        let s = source(
            "\u{feff}/*\n#pragma kernel Disabled\n*/ #pragma kernel FFT SIZE=8 X // pass 0\r\n# pragma kernel FFT SIZE=8 Y\r\n",
        )?;
        assert_eq!(
            s.kernels().collect::<Vec<_>>(),
            [["FFT", "SIZE=8", "X"], ["FFT", "SIZE=8", "Y"]]
        );
        assert_eq!(s.pragmas[0].line, 3);
        assert!(source("#pragma kernel").is_err());
        Ok(())
    }

    #[test]
    fn indexes_shared_and_per_pass_blocks() -> Result<()> {
        let s = source(
            "Shader \"Hidden//Example\" {\nHLSLINCLUDE\n// ENDHLSL\nENDHLSL\nHLSLPROGRAM\n#pragma vertex v\nENDHLSL\n}",
        )?;
        assert_eq!(s.shader.as_deref(), Some("Hidden//Example"));
        assert_eq!((s.blocks[1].start, s.blocks[1].end), (5, 7));
        assert!(source("CGPROGRAM\nENDHLSL").is_err());
        assert!(source("/* unfinished").is_err());
        Ok(())
    }

    #[test]
    fn shared_entries_belong_to_each_program_but_pass_bodies_do_not_leak() -> Result<()> {
        let text = "HLSLINCLUDE\n#pragma vertex VS\nENDHLSL\nHLSLPROGRAM\n#pragma fragment first\nENDHLSL\nHLSLPROGRAM\n#pragma fragment second\nENDHLSL";
        let s = source(text)?;
        let passes = s.passes(text)?;
        assert_eq!(passes.len(), 2);
        assert_eq!((passes[1].vertex, passes[1].fragment), ("VS", "second"));
        assert!(!passes[1].source.contains("first"));
        assert!(passes[1].source.starts_with("#pragma vertex VS"));
        assert_eq!(passes[1].start, 7);
        let cg = text.replace("HLSL", "CG");
        assert!(source(&cg)?.passes(&cg)?[0].source.starts_with(
            "#include \"HLSLSupport.cginc\"\n#include \"UnityShaderVariables.cginc\"\n#include \"UnityShaderUtilities.cginc\"\n#pragma vertex VS"
        ));
        Ok(())
    }

    #[test]
    fn keyword_probes_keep_required_choices_and_stage_restrictions() -> Result<()> {
        let text = "CGINCLUDE\n#pragma multi_compile RED GREEN\nENDCG\nCGPROGRAM\n#pragma vertex v\n#pragma fragment f\n#pragma shader_feature_local_fragment GLOW\n#pragma multi_compile_vertex __ NORMAL\nENDCG";
        let s = source(text)?;
        let passes = s.passes(text)?;
        assert_eq!(
            passes[0].variants(),
            BTreeSet::from([
                [vec!["RED"], vec!["RED"]],
                [vec!["GREEN"], vec!["GREEN"]],
                [vec!["RED"], vec!["RED", "GLOW"]],
                [vec!["RED", "NORMAL"], vec!["RED"]],
            ])
        );
        Ok(())
    }

    #[test]
    fn pass_tags_dont_leak_across_programs() -> Result<()> {
        let text = "Pass { Tags { \"LightMode\" = \"Meta\" }\nCGPROGRAM\n#pragma vertex v\n#pragma fragment f\nENDCG\n}\nPass { // \"LightMode\"=\"ForwardBase\"\nCGPROGRAM\n#pragma vertex v\n#pragma fragment f\nENDCG\n}";
        let s = source(text)?;
        let passes = s.passes(text)?;
        assert_eq!(passes[0].defines, ["UNITY_PASS_META=1"]);
        assert!(passes[1].defines.is_empty());
        Ok(())
    }

    #[test]
    fn resolves_only_indexed_paths_including_parent_search() -> Result<()> {
        let mut files = BTreeMap::from([
            (
                "a/nested/kernel.shader".into(),
                source("#include \"../base.hlsl\"\n#include <common.cginc>")?,
            ),
            (
                "a/base.hlsl".into(),
                source("#include \"../../a/target.hlsl\"")?,
            ),
            ("a/target.hlsl".into(), source("")?),
            ("builtin/CGIncludes/common.cginc".into(), source("")?),
        ]);
        resolve(&mut files)?;
        assert_eq!(files["a/base.hlsl"].includes[0].path, "a/target.hlsl");
        assert_eq!(
            files["a/nested/kernel.shader"].includes[1].path,
            "builtin/CGIncludes/common.cginc"
        );
        files.insert(
            "a/escape.hlsl".into(),
            source("#include \"../../etc/passwd\"")?,
        );
        assert!(resolve(&mut files).is_err());
        Ok(())
    }
}
