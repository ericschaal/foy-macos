use anyhow::Result;
use std::path::Path;
use unity_packager::Runtime;

pub const LOCK: &[u8] = include_bytes!("../../../../checksums/unity-runtime.json");

pub fn runtime(cache: &Path, offline: bool) -> Result<Runtime> {
    Runtime::provision(
        cache,
        include_bytes!("../../../runtime/2022.3.7f1.json"),
        LOCK,
        offline,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the verified Unity runtime or original installer archives in the local cache"]
    fn offline_player() -> Result<()> {
        let cache = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../.build")
            .canonicalize()?;
        let player = runtime(&cache, true)?;
        assert!(player.player().join("MacOS/UnityPlayer").is_file());
        assert!(player.patched_player().is_file());
        assert!(player.template().join("Info.plist").is_file());
        assert!(player.path().join("roslyn/csc.dll").is_file());
        Ok(())
    }
}
