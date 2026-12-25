use super::*;

#[test]
#[ignore = "requires Windows player build 27436499 and Metal"]
fn timing() -> Result<()> {
    let data = PathBuf::from(
        env::var_os("PLAYER_DATA").context("set PLAYER_DATA to Survival Fountain of Youth_Data")?,
    );
    let temp = tempfile::tempdir()?;
    let bundle = temp.path().join("islands");
    replay::freeze(&data, &bundle)?;
    replay::run(
        &bundle,
        &temp.path().join("results"),
        replay::Baseline::Cpp,
        None,
        false,
    )
}
