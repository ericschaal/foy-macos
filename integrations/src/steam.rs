//! Build and check Steamworks.NET without starting a client or logging in.
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use object::{Architecture, BinaryFormat, Object};
use unity_packager::{copy, output, run, sha256, sign, verify, verify_signature};

use super::{Build, sources};

pub(super) const VERSION: &str = "20.1.0";
pub(super) const WINDOWS_DLL: &str = "Plugins/x86_64/steam_api64.dll";
const REV: &str = "53d17180582752d7d8c9a757742da3a52dfc33d4";
const PACKAGE: &str = "com.rlabrecque.steamworks.net";
const WRAPPER: &str = "8283bbd1f619a5e2f6ec4b098ffc65d06a4e334201ddca007cd444bb4e4f8c24";
const UNIVERSAL: &str = "162b0c71e1e724582a884c95f2748cb20944a003e858c017dc6bdd10c18e1536";
const PLIST: &str = "aec8ccc1d50d8d5b88865c59e25f64aa6d998342d28b5dc03e1ebd029d8fd2cd";
const NOTICE: &str = "62a2721fc455344e00030d589dd8212e3b6716b586e68ce54e4c265e70b64c99";
const ARM64: &str = "d4d9db2856c538ac5545d5b32a86a6c6eebf48de235c199d1325d1f229a3e540";
const SYMBOLS: &str =
    "UNITY_STANDALONE_OSX,UNITY_STANDALONE,UNITY_64,UNITY_2017_1_OR_NEWER,UNITY_2022_3_OR_NEWER";

pub(super) fn assembly() -> (String, String) {
    (format!("{PACKAGE}.dll"), WRAPPER.to_owned())
}

fn tool(name: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/xcrun");
    cmd.args(["--sdk", "macosx", name]);
    cmd
}

pub(super) fn installed(contents: &Path) -> Result<serde_json::Value> {
    let plugin = contents.join("PlugIns/steam_api.bundle/Contents");
    verify(&plugin.join("Info.plist"), PLIST)?;
    ensure!(
        unity_packager::library_payload(&plugin.join("MacOS/libsteam_api.dylib"))? == ARM64,
        "unexpected Steam arm64 payload"
    );
    verify(
        &contents.join("Resources/Notices/Steamworks.NET.txt"),
        NOTICE,
    )?;
    verify(
        &contents
            .join("Resources/Data/Managed")
            .join(format!("{PACKAGE}.dll")),
        WRAPPER,
    )?;
    Ok(serde_json::json!({
        "revision": REV, "macos_library_sha256_before_thinning": UNIVERSAL,
        "managed_sha256": WRAPPER, "native_sha256": ARM64,
        "steam_api_imports": 930, "matched_windows_exports": 924, "matched_arm64_exports": 924
    }))
}

fn git(path: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.args([
        "--no-replace-objects",
        "-c",
        "core.hooksPath=/dev/null",
        "-C",
    ])
    .arg(path);
    cmd
}

fn check_revision(repo: &Path) -> Result<()> {
    ensure!(
        repo.canonicalize()? == repo && repo.join(".git").symlink_metadata()?.is_dir(),
        "expected an unlinked Steamworks.NET checkout"
    );
    let head = output(git(repo).args(["rev-parse", "--verify", "HEAD"]))?;
    ensure!(
        head.trim() == REV,
        "expected Steamworks.NET {VERSION} at {REV}"
    );
    Ok(())
}

fn unpack(build: &Build<'_>, work: &Path) -> Result<PathBuf> {
    let base = build.cache.join("steam");
    let repo = base.join("source");
    if !repo.try_exists()? && !repo.is_symlink() {
        ensure!(
            !build.offline,
            "missing offline Steamworks.NET source at {}",
            repo.display()
        );
        unity_packager::cache_directory(&base)?;
        let temp = tempfile::tempdir_in(&base)?;
        // Keep the upstream license at the cache root. Only the package is
        // extracted below, so the SDK tools and code generators stay packed.
        run(git(temp.path()).args([
            "clone",
            "--sparse",
            "--depth",
            "1",
            "--branch",
            VERSION,
            "https://github.com/rlabrecque/Steamworks.NET.git",
            "source",
        ]))?;
        let source = temp.path().join("source");
        check_revision(&source)?;
        fs::rename(source, &repo)?;
    }
    check_revision(&repo)?;
    // Always use the pinned Git object. Working tree edits, ignored binaries and
    // platform-specific checkout settings must not affect the source build.
    let archive = work.join("steam.tar");
    run(git(&repo)
        .args(["archive", "--format=tar", "-o"])
        .arg(&archive)
        .args([REV, "--", PACKAGE]))?;
    run(Command::new("/usr/bin/tar")
        .arg("-xf")
        .arg(&archive)
        .arg("-C")
        .arg(work))?;
    Ok(work.join(PACKAGE))
}

pub(super) fn build(build: &Build<'_>) -> Result<()> {
    let work = build.stage.join("steam");
    fs::create_dir(&work)?;
    let src = unpack(build, &work)?;
    let win_dll = build.data.join(WINDOWS_DLL);
    verify(&src.join("Plugins/steam_api64.dll"), &sha256(&win_dll)?)
        .context("Steam SDK does not match the Windows player")?;

    let payload = build.runtime.join("module/TargetSupport.pkg.tmp/Payload");
    let windows = build.data.join("Managed");
    let engine = payload.join("Variations/mono/Managed");
    let mut refs = vec![
        windows.join("mscorlib.dll"),
        windows.join("System.dll"),
        windows.join("netstandard.dll"),
        engine.join("UnityEngine.CoreModule.dll"),
    ];
    let wrapper = build.managed.join(format!("{PACKAGE}.dll"));
    let mut files = sources(&src.join("Runtime"))?;
    *files.get_mut("Steam.cs").context("missing Steam.cs")? =
        build.vendor.join("steamworks.net/Steam.cs");
    build.compile(
        &wrapper,
        &files.into_values().collect::<Vec<_>>(),
        &refs,
        Some(SYMBOLS),
        &[],
    )?;
    verify(&wrapper, WRAPPER)?;
    refs.push(wrapper);
    let mono = payload.join("Variations/macos_arm64_player_nondevelopment_mono/UnityPlayer.app/Contents/Frameworks/libmonobdwgc-2.0.dylib");
    let api = check_layout(build, &work, &refs, &mono, &engine, &windows)?;

    let bundle = src.join("Plugins/steam_api.bundle/Contents");
    let universal = bundle.join("MacOS/libsteam_api.dylib");
    verify(&universal, UNIVERSAL)?;
    verify(&bundle.join("Info.plist"), PLIST)?;
    let plugin = build.stage.join("Contents/PlugIns/steam_api.bundle");
    let native = plugin.join("Contents/MacOS/libsteam_api.dylib");
    fs::create_dir_all(plugin.join("Contents/MacOS"))?;
    copy(
        &bundle.join("Info.plist"),
        &plugin.join("Contents/Info.plist"),
    )?;
    run(tool("lipo")
        .arg(&universal)
        .args(["-thin", "arm64", "-output"])
        .arg(&native))?;
    sign(&plugin)?;
    verify_signature(&plugin)?;
    check_exports(&api, &win_dll, &native)?;
    verify(&src.join("LICENSE.md"), NOTICE)?;
    copy(
        &src.join("LICENSE.md"),
        &build.notices.join("Steamworks.NET.txt"),
    )
}

fn check_layout(
    build: &Build<'_>,
    work: &Path,
    refs: &[PathBuf],
    mono: &Path,
    engine: &Path,
    windows: &Path,
) -> Result<String> {
    let fixture = work.join("CheckLayout.dll");
    let entry = work.join("CheckSurface.cs");
    fs::write(&entry, include_str!("CheckSurface.cs"))?;
    build.compile(
        &fixture,
        &[build.recipes.join("steam/CheckLayout.cs"), entry],
        refs,
        None,
        &[],
    )?;
    let source = work.join("mono-check.c");
    let runner = work.join("mono-check");
    fs::write(&source, include_str!("mono-check.c"))?;
    run(tool("clang")
        .args([
            "-arch",
            "arm64",
            "-mmacosx-version-min=11.0",
            "-std=c17",
            "-Wall",
            "-Wextra",
            "-Werror",
        ])
        .arg(&source)
        .arg("-o")
        .arg(&runner))?;

    let surface = |platform: &str, paths: &[&Path]| -> Result<String> {
        output(
            Command::new(&runner)
                .current_dir(work)
                .env_remove("MONO_ENV_OPTIONS")
                .env("MONO_PATH", env::join_paths(paths)?)
                .arg(mono)
                .arg(&fixture)
                .arg(platform),
        )
        .with_context(|| format!("checking {platform} Steamworks.NET under Unity Mono"))
    };
    let original = surface("windows", &[engine, windows])?;
    let mac = surface("mac", &[&build.managed, engine, windows])?;
    let normalized = original
        .replace("import steam_api64 ", "import steam_api ")
        .replace(
            "import sdkencryptedappticket64 ",
            "import sdkencryptedappticket ",
        );
    ensure!(
        normalized == mac,
        "Steamworks.NET public API or imports changed"
    );
    ensure!(
        mac.lines().filter(|s| s.starts_with("type ")).count() == 473
            && mac.lines().filter(|s| s.starts_with("member ")).count() == 4617,
        "incomplete Steamworks.NET API"
    );
    Ok(mac)
}

fn check_exports(api: &str, windows: &Path, native: &Path) -> Result<()> {
    let imports = api
        .lines()
        .filter_map(|line| {
            line.strip_prefix("import steam_api ")?
                .split_whitespace()
                .next()
        })
        .collect::<BTreeSet<_>>();
    ensure!(imports.len() == 930, "unexpected Steam import count");
    let pe = fs::read(windows)?;
    let macho = fs::read(native)?;
    let required = exports(&pe, BinaryFormat::Pe, Architecture::X86_64)?;
    let provided = exports(&macho, BinaryFormat::MachO, Architecture::Aarch64)?;
    ensure!(
        required.intersection(&imports).count() == 924,
        "unexpected Windows Steam export count"
    );
    // Both SDK builds expose a larger ABI than the wrapper calls. Require the
    // complete exported surface to match, including functions outside those 924.
    ensure!(
        required == provided,
        "Steam exports differ, missing {:?}, additional {:?}",
        required.difference(&provided).collect::<Vec<_>>(),
        provided.difference(&required).collect::<Vec<_>>()
    );
    Ok(())
}

fn exports(data: &[u8], format: BinaryFormat, arch: Architecture) -> Result<BTreeSet<&str>> {
    let file = object::File::parse(data)?;
    ensure!(
        file.format() == format && file.architecture() == arch,
        "expected {arch:?} {format:?} Steam library"
    );
    file.exports()?
        .into_iter()
        .map(|symbol| {
            let name = std::str::from_utf8(symbol.name())?;
            if format == BinaryFormat::MachO {
                name.strip_prefix('_').context("unexpected Mach-O symbol")
            } else {
                Ok(name)
            }
        })
        .collect()
}
