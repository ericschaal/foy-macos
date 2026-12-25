//! Resolve retained single-function Metal libraries without persisting their source.
use super::*;

struct Library<'a> {
    symbol: &'a str,
    stage: Stage,
    file: &'a str,
}

fn library<'a>(doc: &'a Value, wanted: &BTreeSet<&str>) -> Result<Option<Library<'a>>> {
    let rows = doc["children"]
        .as_array()
        .context("missing library members")?;
    let [source, entry] = rows.as_slice() else {
        return Ok(None);
    };
    let symbol = text(entry, "name")?;
    if doc["totalCount"] != 2 || !wanted.contains(symbol) || source["actions"] != "info, fetch" {
        return Ok(None);
    }
    let file = text(source, "name")?;
    // Only the debugger's numeric source IDs may enter a command.
    ensure!(
        file.len() <= 16 && file.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid library source ID"
    );
    Ok(Some(Library {
        symbol,
        file,
        stage: Stage::deserialize(&entry["values"][0]["value"])?,
    }))
}

impl Library<'_> {
    fn digest(&self, doc: &Value) -> Result<Digest> {
        let data = &doc["source"];
        let (header, source) = text(data, "source")?
            .split_once('\n')
            .context("missing packed shader header")?;
        let hash = Digest::of(source.as_bytes());
        ensure!(
            data["filename"] == self.file
                && header.strip_prefix("#define xlatMtlMain ") == Some(self.symbol)
                && self.stage.metal_entry(hash) == self.symbol,
            "captured source disagrees with {}",
            self.symbol
        );
        Ok(hash)
    }
}

impl Trace {
    pub fn sources(
        &self,
        wanted: &BTreeSet<&str>,
        mut visit: impl FnMut(&str, Stage, Digest) -> Result<()>,
    ) -> Result<()> {
        if wanted.is_empty() {
            return Ok(());
        }
        let docs = self.query(&["go /resources/libraries", "list 0-32767"])?;
        let rows = table(&docs, |s| s.starts_with("lib"))?;
        for chunk in rows.chunks(256) {
            let paths = chunk
                .iter()
                .map(|row| {
                    let id = text(row, "name")?
                        .strip_prefix("lib")
                        .context("invalid library ID")?
                        .parse::<u32>()?;
                    Ok(format!("go /resources/libraries/lib{id}"))
                })
                .collect::<Result<Vec<_>>>()?;
            let catalog = self.query(&paths.iter().map(String::as_str).collect::<Vec<_>>())?;
            ensure!(
                catalog.len() == paths.len(),
                "incomplete Metal library catalog"
            );
            let mut selected = Vec::new();
            let mut commands = Vec::new();
            for (path, doc) in paths.into_iter().zip(&catalog) {
                if let Some(lib) = library(doc, wanted)? {
                    commands.push(path);
                    commands.push(format!("info {} --all", lib.file));
                    selected.push(lib);
                }
            }
            if selected.is_empty() {
                continue;
            }
            let docs = self.query(&commands.iter().map(String::as_str).collect::<Vec<_>>())?;
            ensure!(
                docs.len() == commands.len(),
                "incomplete Metal source report"
            );
            for (lib, [_, source]) in selected.iter().zip(docs.as_chunks::<2>().0) {
                visit(lib.symbol, lib.stage, lib.digest(source)?)?;
            }
        }
        Ok(())
    }
}

#[test]
fn short_names_cannot_substitute_for_source_verification() -> Result<()> {
    use serde_json::json;
    let digest = Digest::of(b"msl");
    let symbol = Stage::Fragment.metal_entry(digest);
    let wanted = BTreeSet::from([symbol.as_str()]);
    let mut doc = json!({"totalCount":2,"children":[
        {"name":"84ABC","actions":"info, fetch"},
        {"name":symbol,"values":[{"value":"fragment"}]}
    ]});
    let lib = library(&doc, &wanted)?.context("missing entry")?;
    let source = |text| json!({"source":{"filename":"84ABC", "source":format!("#define xlatMtlMain {symbol}\n{text}")}});
    assert_eq!(lib.digest(&source("msl"))?, digest);
    assert!(lib.digest(&source("other")).is_err());
    doc["children"][0]["name"] = json!("BAD\nexit");
    assert!(library(&doc, &wanted).is_err());
    doc["totalCount"] = json!(3);
    assert!(library(&doc, &wanted)?.is_none());
    Ok(())
}
