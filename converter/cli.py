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
    parser.add_argument("--aa", choices=settings.AA, help="Override anti-aliasing for the main camera")
    parser.add_argument("--resolution", type=settings.resolution, metavar="WIDTHxHEIGHT|game",
                        help="Override the initial size when using play or the launcher")
    parser.add_argument("--window", choices=settings.WINDOW, help="Override the initial window mode")
    parser.add_argument("--reset", action="store_true", help="Return all three choices to the game")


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
        ("rollback", "Swap in the most recent prior conversion"),
        ("recover", "Reverse an interrupted installation"),
        ("clean", "Preview removal of obsolete generated test copies"),
    ):
        cmd = commands.add_parser(action, help=purpose, description=purpose)
        cmd.add_argument("--json", action="store_true", help="Emit machine-readable output on stdout")
        if action in ("doctor", "convert", "verify"):
            cmd.add_argument("game", type=Path, nargs="?", help="Windows folder or .exe with its Data folder (default: game/)")
        if action not in ("doctor", "clean", "test"):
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
            cmd.add_argument("--launcher", action="store_true", help="Show the launcher instead of starting the game")
        if action == "clean":
            cmd.add_argument("--apply", action="store_true", help="Remove only the recognized artifacts in the preview")
            cmd.add_argument("--captures", action="store_true", help="Include completed raw test frames and shadow planes")
    return parser.parse_args(argv)


def overrides(args):
    result = {key: getattr(args, key) for key in ("aa", "window", "resolution", "reset")}
    settings.update(settings.DEFAULTS, **result)
    return result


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
        initial = settings.read(out)
        if args.command == "fixes":
            result = settings.update(initial, **overrides(args))
            if result["aa"] != "game" and not report.get("fixes", {}).get("aa"):
                raise ValueError("This app predates AA overrides. Run 'foy convert' to update it first.")
            if result != initial:
                settings.write(out, result)
            return dict(fixes=result, changed=result != initial)
        app = out / (publish.LAUNCHER if args.launcher else APP_NAME)
        if not app.is_dir():
            raise ValueError("Use 'foy convert --launcher' to include the optional launcher")
        publish.ensure_idle("FOYLauncher" if args.launcher else "FountainOfYouth")
        extra = [] if args.launcher else settings.launch_args(initial)
        subprocess.run(["/usr/bin/open", app, *(["--args", *extra] if extra else [])], check=True)
        return dict(opened=str(app), fixes=initial)


def dispatch(args):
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
                                    overrides=overrides(args))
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
    else:
        for key, value in result.items():
            if isinstance(value, dict):
                value = ", ".join(f"{k}={v}" for k, v in value.items())
            print(f"{key.replace('_', ' ').capitalize():<18} {value}")
    return 0 if ok else 1
