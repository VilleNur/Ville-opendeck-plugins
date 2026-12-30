#!/usr/bin/env python3
"""Build the six downloads for a release into release/. Installs and publishes nothing.

  package.py          for a release: stops if a program needs a newer glibc than Ubuntu 24.04 has.
                      GitHub runs it there (.github/workflows/packages.yml)
  package.py --local  for trying the files on this computer: only warns about that

Also stops if something isn't committed, or a file holds a path of the computer it was built on.
"""
import json, os, re, subprocess, sys, zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent
TARGET = "x86_64-unknown-linux-gnu"
GLIBC = (2, 39)  # Ubuntu 24.04, Debian 13, Fedora 40
# The program's name, and the name people know it by.
PLUGINS = {
    "activevolume": "volume",
    "weather": "weather",
    "bosstimer": "boss-timer",
    "timer": "countdown-timer",
    "sysmon": "system-monitor",
    "dashboard": "alerts",
}
# As in install.sh.
PARTS = ("manifest.json", "icons", "layouts", "pi")


def fail(text):
    sys.exit(f"package.py: {text}")


def run(*cmd, **kw):
    return subprocess.run(cmd, cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE, **kw).stdout


def licences(name, packages):
    """The licence texts of the libraries that end up in this plugin."""
    tree = run("cargo", "tree", "--locked", "-p", name, "--target", TARGET,
               "-e", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}")
    used = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    out = ["The plugin contains these Rust libraries, each under its own licence.\n"]
    for p in sorted(packages, key=lambda p: (p["name"], p["version"])):
        if (p["name"], "v" + p["version"]) not in used or p["source"] is None:
            continue  # not in the plugin, or our own
        files = sorted(f for f in Path(p["manifest_path"]).parent.iterdir()
                       if f.is_file() and re.match(r"(licen[cs]e|copying|copyright|notice|unlicense)", f.name, re.I))
        # Where there is a choice, MIT.
        mit = [f for f in files if "mit" in f.name.lower()]
        if "MIT" in p["license"] and " AND " not in p["license"] and mit:
            files = mit
        if not files:
            fail(f"no licence text for {p['name']} {p['version']}")
        out.append(f"{'=' * 78}\n{p['name']} {p['version']}  ({p['license']})\n{p['repository'] or ''}\n{'=' * 78}\n")
        out += [f.read_text(errors="replace").strip() + "\n" for f in files]
    return "\n".join(out)


def rust_licence():
    sysroot = Path(run("rustc", "--print", "sysroot").strip())
    for f in (sysroot / "share/doc/rust/COPYRIGHT-library.html", Path("/usr/share/licenses/rust/COPYRIGHT-library.html.rustc")):
        if f.is_file():
            return f.read_bytes()
    fail("no licence text for Rust's standard library")


def pack(target, files):
    with zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for name, data in sorted(files.items()):
            for word in {str(Path.home()), str(ROOT), "/home/"}:
                if word.encode() in data:
                    fail(f"{name} contains '{word}'")
            info = zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3
            info.external_attr = (0o100755 if "/bin/" in name else 0o100644) << 16
            z.writestr(info, data)


def main():
    if sys.argv[1:] not in ([], ["--local"]):
        sys.exit(__doc__)
    local = "--local" in sys.argv
    if run("git", "status", "--porcelain"):
        fail("commit first, so that the downloads match a commit")

    # A folder of its own, so that install.sh's build stays as it is.
    flags = [f"--remap-path-prefix={Path.home()}=/user", f"--remap-path-prefix={ROOT}=/src"]
    env = os.environ | {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags), "CARGO_TARGET_DIR": str(ROOT / "target/package")}
    subprocess.run(["cargo", "build", "--release", "--locked", *(a for n in PLUGINS for a in ("-p", n))], cwd=ROOT, env=env, check=True)

    packages = json.loads(run("cargo", "metadata", "--format-version", "1", "--locked"))["packages"]
    licence, rust = (ROOT / "LICENSE").read_bytes(), rust_licence()
    out = ROOT / "release"
    out.mkdir(exist_ok=True)
    for old in out.glob("*.streamDeckPlugin"):
        old.unlink()
    for name, title in PLUGINS.items():
        folder = f"dev.deckplugins.{name}.sdPlugin"
        program = ROOT / f"target/package/release/opendeck-{name}"
        needs = re.findall(r"GLIBC_(\d+)\.(\d+)", run("objdump", "-T", str(program)))
        newest = max(tuple(map(int, n)) for n in needs)
        if newest > GLIBC:
            text = f"{title} needs glibc {newest[0]}.{newest[1]}, too new for a release"
            print(f"Only for this computer: {text}") if local else fail(f"{text}. Let GitHub build it, or use --local")

        tracked = run("git", "ls-files", *(f"plugins/{folder}/{p}" for p in PARTS)).splitlines()
        files = {f.removeprefix("plugins/"): (ROOT / f).read_bytes() for f in tracked}
        files |= {
            f"{folder}/{TARGET}/bin/opendeck-{name}": program.read_bytes(),
            f"{folder}/LICENSE.txt": licence,
            f"{folder}/THIRD-PARTY.txt": licences(name, packages).encode(),
            f"{folder}/THIRD-PARTY-rust.html": rust,
        }
        version = json.loads(files[f"{folder}/manifest.json"])["Version"]
        target = out / f"{title}-{version}.streamDeckPlugin"
        pack(target, files)
        print(f"{run('sha256sum', str(target)).split()[0]}  {target.name}")


main()
