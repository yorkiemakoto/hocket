"""Package a native build, then assemble a checked release and Homebrew formula."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PLATFORMS = {
    "aarch64-apple-darwin": ("macos", "arm"),
    "x86_64-apple-darwin": ("macos", "intel"),
    "aarch64-unknown-linux-gnu": ("linux", "arm"),
    "x86_64-unknown-linux-gnu": ("linux", "intel"),
}
BINS = ("hocket", "hocketd")
DOWNLOAD = "https://github.com/yorkiemakoto/hocket/releases/download"


def archive(version, target):
    return f"hocket-v{version}-{target}.tar.gz"


def package(out, version, target, binaries):
    host = subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
    if f"host: {target}" not in host:
        raise ValueError(f"expected a native {target} runner")
    name = archive(version, target)
    folder = name.removesuffix(".tar.gz")
    with tarfile.open(out / name, "w:gz") as tar:
        for binary in BINS:
            tar.add(binaries / binary, arcname=f"{folder}/{binary}")
        tar.add(ROOT / "LICENSE", arcname=f"{folder}/LICENSE")

    # Smoke-test only the extracted files, outside the source checkout.
    with tempfile.TemporaryDirectory() as work:
        subprocess.run(["tar", "-xzf", out / name, "-C", work], check=True)
        for binary in BINS:
            line = subprocess.check_output(
                [Path(work) / folder / binary, "--version"], cwd=work, text=True
            )
            if line.strip() != f"{binary} {version}":
                raise ValueError(f"unexpected {binary} version: {line}")
        subprocess.run([Path(work) / folder / "hocket", "demo"], cwd=work, check=True)


def assemble(out, version):
    expected = {archive(version, target) for target in PLATFORMS}
    if {file.name for file in out.glob("*.tar.gz")} != expected:
        raise ValueError(f"expected exactly the four archives for v{version}")
    checksums = []
    blocks = []
    for target, (system, cpu) in PLATFORMS.items():
        name = archive(version, target)
        path = out / name
        with tarfile.open(path, "r:gz") as tar:
            folder = name.removesuffix(".tar.gz")
            if tar.getnames() != [f"{folder}/{file}" for file in (*BINS, "LICENSE")]:
                raise ValueError(f"unexpected files in {name}")
            for member in tar.getmembers():
                if not member.isfile() or not member.size or (
                    member.name.endswith(BINS) and not member.mode & 0o111
                ):
                    raise ValueError(f"bad release file: {member.name}")
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        checksums.append(f"{digest}  {name}\n")
        blocks.append(
            f'  on_{system} do\n'
            f'    on_{cpu} do\n'
            f'      url "{DOWNLOAD}/v{version}/{name}"\n'
            f'      sha256 "{digest}"\n'
            f'    end\n'
            f'  end\n'
        )

    # Replace only the release section, including any previous stable version.
    template = (ROOT / "Formula/hocket.rb").read_text()
    start = template.index("\n", template.index("  # Release binaries")) + 1
    end = template.index("  head do", start)
    formula = template[:start] + f'  version "{version}"\n' + "\n".join(blocks) + "\n" + template[end:]
    (out / "hocket.rb").write_text(formula)
    (out / "SHA256SUMS").write_text("".join(checksums))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("package", "assemble"))
    parser.add_argument("--target", choices=PLATFORMS)
    parser.add_argument("--output", type=Path, default=Path("dist"))
    args = parser.parse_args()
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version=1", "--locked"], cwd=ROOT
    ))
    versions = {p["version"] for p in meta["packages"] if p["name"] in ("hocket-cli", "hocketd")}
    if len(versions) != 1:
        parser.error("CLI and daemon versions must match")
    version = versions.pop()
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        parser.error("expected a stable workspace version")
    if os.environ.get("GITHUB_REF_TYPE") == "tag" and os.environ.get("GITHUB_REF_NAME") != f"v{version}":
        parser.error(f"expected the tag v{version}")
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if args.operation == "package":
        if not args.target:
            parser.error("package requires --target")
        package(out, version, args.target, Path(meta["target_directory"]) / "release")
    else:
        assemble(out, version)


if __name__ == "__main__":
    main()
