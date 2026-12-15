"""Convert a local Windows installation of Survival: Fountain of Youth for Apple silicon."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import subprocess
import sys

from paths import APP_NAME, ROOT, STEAM_BUILD, get_game
import source_check
from . import environment, pipeline, publish, settings


def _output(parser):
    parser.add_argument("-o", "--output", type=Path, default=ROOT / "out",
                        help="Directory holding the app and its sidecars (default: out beside this CLI)")


def _fixes(parser):
    parser.add_argument("--aa", choices=settings.AA,
                        help="Follow the game preset or override AA. taa-shared previews shared HDR output")
    parser.add_argument("--prewarm", action=argparse.BooleanOptionalAction, default=None,
                        help="Prepare the shader list on first launch with progress, then use bounded warm-up. Off by default")
    parser.add_argument("--hang-reports", action=argparse.BooleanOptionalAction, default=None,
                        help="Save local game thread samples in ~/Library/Logs/FOY during hangs. Off by default")
    parser.add_argument("--reset", action="store_true",
                        help="Follow the game's AA setting and disable shader warm-up and hang reports")


class _UsageError(ValueError):
    pass


class _Parser(argparse.ArgumentParser):
    def error(self, message):
        raise _UsageError(message)


def parse(argv=None):
    factory = _Parser if argv and "--json" in argv else argparse.ArgumentParser
    parser = factory(prog="foy", description=__doc__,
                     epilog=f"Supports Steam build {STEAM_BUILD}. Conversion never launches the game.")
    commands = parser.add_subparsers(dest="command", required=True)
    for action, purpose in (
        ("doctor", "Check the Mac toolchain and optionally inspect a Windows installation"),
        ("convert", "Build, sign and verify a local Mac app"),
        ("verify", "Compare a converted app with the Windows installation"),
        ("test", "Run source tests without the game, Steam or a GPU"),
        ("fixes", "Read or change optional settings for the next launch"),
        ("play", "Open the Mac game directly or show its optional launcher"),
        ("hangs", "Summarize a local hang report without starting the game"),
        ("rollback", "Swap in the most recent prior conversion"),
        ("recover", "Reverse an interrupted installation"),
        ("clean", "Preview removal of obsolete generated test copies"),
    ):
        cmd = commands.add_parser(action, help=purpose, description=purpose)
        cmd.add_argument("--json", action="store_true", help="Emit machine-readable output on stdout")
        if action in ("doctor", "convert", "verify"):
            cmd.add_argument("game", type=Path, nargs="?", help="Windows folder or .exe with its Data folder (default: game/)")
        if action == "hangs":
            cmd.add_argument("report", type=Path, nargs="?", help="Report to read (default is the latest in ~/Library/Logs/FOY)")
        if action not in ("doctor", "clean", "test", "hangs"):
            _output(cmd)
        if action in ("convert", "verify", "test"):
            cmd.add_argument("--offline", action="store_true", help="Use only locally cached dependencies")
        if action in ("convert", "fixes"):
            _fixes(cmd)
        if action == "convert":
            cmd.add_argument("--launcher", action=argparse.BooleanOptionalAction, default=None,
                             help="Include the optional ARM64 launcher (preserved on update)")
            cmd.add_argument("--memory", choices=("game", "compact"), help="Use compact for an 8 GB Mac")
        if action == "verify":
            cmd.add_argument("--gpu", action="store_true", help="Also compile and exercise Metal kernels")
        if action == "play":
            play = cmd.add_mutually_exclusive_group()
            play.add_argument("--launcher", action="store_true", help="Show the launcher instead of starting the game")
            play.add_argument("--prepare-shaders", action="store_true",
                              help="During this game launch, prepare the full shader list. Can take several minutes")
        if action == "clean":
            cmd.add_argument("--apply", action="store_true", help="Remove only the recognized artifacts in the preview")
            cmd.add_argument("--captures", action="store_true", help="Include completed raw test frames and shadow planes")
    args = parser.parse_args(argv)
    if args.command in ("convert", "fixes") and args.reset and any(
            v is not None for v in (args.aa, args.prewarm, args.hang_reports)):
        parser.error("Use --reset on its own without AA, prewarm or hang report options")
    return args


def direct(args):
    out = pipeline.output_directory(args.output)
    with settings.locked(out):
        if args.command == "recover":
            publish.ensure_idle()
            return dict(recovered=True, retained=str(publish.recover(out)))
        if args.command == "rollback":
            publish.ensure_idle()
            return dict(restored=str(out / APP_NAME), backup=str(publish.rollback(out)))
        report = publish.installed(out)
        legacy = publish.legacy_settings(report)
        initial = settings.read(out, legacy=legacy)
        capabilities = report.get("fixes", {})
        if not isinstance(capabilities, dict):
            raise ValueError("Invalid settings capabilities in the installation manifest")
        result = initial
        if args.command == "fixes":
            result = settings.update(initial, aa=args.aa, prewarm=args.prewarm,
                                     hang_reports=args.hang_reports, reset=args.reset)
            if result["aa"] != "game" and not capabilities.get("aa"):
                raise ValueError("This app predates AA overrides. Run 'foy convert' to update it first.")
        controls = capabilities.get("controls")
        if result["aa"] == settings.SHARED_TAA and not (
                capabilities.get("aa") is True and isinstance(controls, list) and settings.SHARED_TAA in controls):
            raise ValueError("This app lacks shared TAA. Run 'foy convert' or choose '--aa taa'.")
        if result.get("prewarm") and not (isinstance(controls, list) and "prewarm" in controls):
            raise ValueError("This app predates shader warm-up. Run 'foy convert' to update it first.")
        if result.get("hang_reports") and not (isinstance(controls, list) and "hang-reports" in controls):
            raise ValueError("This app predates hang reports. Run 'foy convert' to update it first.")
        if args.command == "fixes":
            if result != initial:
                settings.write(out, result, legacy=legacy)
            return dict(fixes=result, changed=result != initial)
        if args.prepare_shaders and not (isinstance(controls, list) and "prepare-shaders" in controls):
            raise ValueError("This app predates full shader preparation. Run 'foy convert' to update it first.")
        app = out / (publish.LAUNCHER if args.launcher else APP_NAME)
        if not app.is_dir():
            raise ValueError("Use 'foy convert --launcher' to include the optional launcher")
        publish.ensure_idle("FOYLauncher" if args.launcher else "FountainOfYouth")
    # The launcher takes this same lock while reading the preferences. Let it
    # acquire the lock immediately, even when Launch Services starts it fast.
    command = ["/usr/bin/open", app]
    if args.prepare_shaders:
        pipeline.progress("Preparing shaders during this launch. The game may pause for several minutes.")
        command.extend(["--args", *settings.PREPARE_ARGS])
    subprocess.run(command, check=True)
    return dict(opened=str(app), fixes=initial, prepare_shaders=args.prepare_shaders)


def dispatch(args):
    if args.command == "hangs":
        from diagnostics.hangs import summarize
        return summarize(args.report)
    if args.command == "doctor":
        result = environment.preflight()
        if args.game is not None or get_game().is_dir():
            result["installation"] = source_check.verify(args.game, full=False)
        return result
    if args.command in ("fixes", "play", "recover", "rollback"):
        return direct(args)
    build = environment.BUILD
    if build.is_symlink():
        raise ValueError("Refusing to use a linked converter cache")
    if args.command == "test":
        build.mkdir(exist_ok=True)
        with settings.locked(build):
            python = environment.prepare_python(offline=args.offline)
        subprocess.run([python, "-B", ROOT / "tools/test_source.py"], cwd=ROOT, check=True, stdout=sys.stderr)
        return dict(source_tests="passed")
    if args.command == "clean":
        import maintenance
        if not build.exists():
            return maintenance.clean(ROOT, captures=args.captures, apply=args.apply)
        with settings.locked(build):
            if args.apply:
                publish.ensure_idle()
            return maintenance.clean(ROOT, captures=args.captures, apply=args.apply)
    game = get_game(args.game)
    out = pipeline.output_directory(args.output, game)
    if not game.is_dir():
        raise ValueError(f"Windows installation not found: {game}")
    build.mkdir(exist_ok=True)
    with settings.locked(build):
        if args.command == "convert":
            return pipeline.convert(game, out, offline=args.offline, launcher=args.launcher, memory=args.memory,
                                    overrides=dict(aa=args.aa, prewarm=args.prewarm,
                                                   hang_reports=args.hang_reports, reset=args.reset))
        with settings.locked(out):
            source = source_check.verify(game)
            job = pipeline.Pipeline(game, offline=args.offline)
            report = job.verify(out, gpu=args.gpu, source=source)
            saved = out / publish.RECEIPT
            if saved.exists():
                recorded = json.loads(saved.read_bytes())
                for key in ("manifest_sha256", "source", "launcher"):
                    if recorded.get(key) != report[key]:
                        raise ValueError(f"Verification receipt mismatch: {key}")
            return dict(verified=True, app=str(out / APP_NAME), crossplay=report["crossplay"],
                        warmup=report.get("warmup"),
                        hardware=args.gpu, native_files=len(report["compatibility"]["bundle"]["native"]))


def main(argv=None):
    try:
        args = parse(sys.argv[1:] if argv is None else argv)
    except _UsageError as error:
        print(json.dumps(dict(ok=False, error=str(error))))
        return 2
    try:
        result = dispatch(args)
        ok = result.get("ready", True)
    except (OSError, ValueError, RuntimeError, KeyError, TypeError, plistlib.InvalidFileException,
            subprocess.CalledProcessError) as error:
        result, ok = dict(error=str(error)), False
    if args.json:
        print(json.dumps(dict(ok=ok, **result), sort_keys=True))
    elif "error" in result:
        print(f"foy: {result['error']}", file=sys.stderr)
    elif args.command == "hangs":
        from diagnostics.hangs import describe
        print(describe(result))
    else:
        for key, value in result.items():
            if isinstance(value, dict):
                value = ", ".join(f"{k}={v}" for k, v in value.items())
            print(f"{key.replace('_', ' ').capitalize():<18} {value}")
    return 0 if ok else 1
