#!/usr/bin/env python3
"""Check a stable tag against the checkout or a proposed dev-to-main merge."""
import argparse
from pathlib import Path
import re
import subprocess
import tomllib


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def check_promotion():
    main = git("rev-parse", "--verify", "refs/remotes/origin/main^{commit}")
    dev = git("rev-parse", "--verify", "refs/remotes/origin/dev^{commit}")
    try:
        merged = git("merge-tree", "--write-tree", main, dev)
    except subprocess.CalledProcessError:
        raise SystemExit("Could not merge dev into main cleanly. Inspect conflicts and Git errors.")
    if merged.splitlines()[0] != git("rev-parse", f"{dev}^{{tree}}"):
        raise SystemExit("The merge would change the tested dev tree. Review main-only changes.")
    print(f"Promotion preserves the dev tree ({dev}) on main ({main}).")
    return dev


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag", help="expected stable tag, e.g. v1.2.3")
    parser.add_argument("--promotion", action="store_true",
                        help="use freshly fetched origin/dev and simulate its merge into origin/main")
    args = parser.parse_args()
    ref = check_promotion() if args.promotion else None

    def read(name):
        text = git("show", f"{ref}:{name}") if ref else Path(name).read_text(encoding="utf-8")
        return tomllib.loads(text)

    package = read("Cargo.toml")["package"]
    version = package["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version) or args.tag != f"v{version}":
        raise SystemExit(f"Expected a stable tag matching Cargo.toml (v{version}).")
    locked = [p["version"] for p in read("Cargo.lock")["package"]
              if p["name"] == package["name"] and "source" not in p]
    if locked != [version]:
        raise SystemExit(f"Cargo.lock does not match {package['name']} {version}.")
    print(f"{args.tag} matches Cargo.toml and Cargo.lock.")


if __name__ == "__main__":
    main()
