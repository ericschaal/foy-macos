//! Recover the Windows player's icon without executing the PE. A group icon
//! refers to separate resources by ID, whereas ICO directories use offsets.
use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use object::{
    LittleEndian as LE,
    pe::{RT_GROUP_ICON, RT_ICON},
    read::pe::{PeFile64, ResourceDirectory, ResourceDirectoryTable},
};

use crate::run;

fn table<'a>(
    dir: ResourceDirectory<'a>,
    from: &ResourceDirectoryTable<'a>,
    id: Option<u16>,
) -> Result<ResourceDirectoryTable<'a>> {
    from.entries
        .iter()
        .find(|r| id.is_none() || r.name_or_id().id() == id)
        .context("missing Windows icon entry")?
        .data(dir)?
        .table()
        .context("missing resource directory")
}

fn make_ico<'a>(group: &[u8], image: impl Fn(u16) -> Result<&'a [u8]>) -> Result<Vec<u8>> {
    ensure!(
        group.len() >= 6 && group[..4] == [0, 0, 1, 0],
        "invalid Windows icon group"
    );
    let count = usize::from(u16::from_le_bytes([group[4], group[5]]));
    ensure!(
        count > 0 && group.len() == 6 + 14 * count,
        "invalid Windows icon count"
    );
    let first = 6 + 16 * count;
    let mut output = Vec::with_capacity(first);
    output.extend_from_slice(&group[..6]);
    let mut images = Vec::new();
    for record in group[6..].as_chunks::<14>().0 {
        let bytes = image(u16::from_le_bytes([record[12], record[13]]))?;
        let size = u32::from_le_bytes(record[8..12].try_into()?) as usize;
        ensure!(
            bytes.len() == size && size != 0,
            "mismatched PE icon resource"
        );
        output.extend_from_slice(&record[..12]);
        output.extend_from_slice(&u32::try_from(first + images.len())?.to_le_bytes());
        images.extend_from_slice(bytes);
    }
    output.extend_from_slice(&images);
    Ok(output)
}

fn extract(executable: &[u8]) -> Result<Vec<u8>> {
    let pe = PeFile64::parse(executable)?;
    let sections = pe.section_table();
    let dir = pe
        .data_directories()
        .resource_directory(executable, &sections)?
        .context("missing PE resources")?;
    let payload = |item: ResourceDirectoryTable<'_>| -> Result<&[u8]> {
        let entry = item
            .entries
            .first()
            .context("missing Windows icon language")?
            .data(dir)?
            .data()
            .context("no icon payload")?;
        sections
            .pe_data_at(executable, entry.offset_to_data.get(LE))
            .and_then(|bytes| bytes.get(..entry.size.get(LE) as usize))
            .context("icon outside PE section")
    };
    let root = dir.root()?;
    let groups = table(dir, &root, Some(RT_GROUP_ICON))?;
    let group = payload(table(dir, &groups, None)?)?;
    let icons = table(dir, &root, Some(RT_ICON))?;
    make_ico(group, |id| payload(table(dir, &icons, Some(id))?))
}

pub(crate) fn convert(player: &Path, destination: &Path) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let ico = tmp.path().join("PlayerIcon.ico");
    fs::write(&ico, extract(&fs::read(player)?)?)?;
    run(Command::new("/usr/bin/sips")
        .args(["-s", "format", "icns"])
        .arg(&ico)
        .arg("--out")
        .arg(destination))?;
    let result = fs::read(destination)?;
    ensure!(
        result.len() > 16 && result.starts_with(b"icns"),
        "failed to convert the player icon"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn converts_resource_ids_to_ico_offsets_and_checks_sizes() -> Result<()> {
        let mut group = vec![0, 0, 1, 0, 2, 0];
        for id in [42u16, 17] {
            group.extend_from_slice(&[16, 16, 0, 0, 1, 0, 32, 0, 3, 0, 0, 0]);
            group.extend_from_slice(&id.to_le_bytes());
        }
        let ico = make_ico(&group, |id| Ok(if id == 42 { b"abc" } else { b"xyz" }))?;
        assert_eq!(&ico[18..22], &38u32.to_le_bytes());
        assert_eq!(&ico[34..38], &41u32.to_le_bytes());
        assert_eq!(&ico[38..], b"abcxyz");
        assert!(make_ico(&group, |_| Ok(b"xx")).is_err());
        assert!(make_ico(&group[..6], |_| Ok(b"abc")).is_err());
        Ok(())
    }
}
