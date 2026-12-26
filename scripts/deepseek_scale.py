"""Run paired offline arms in fresh processes. Write one JSON record per arm."""
import json
import os
import subprocess
import sys

sizes = (32, 128, 256, 512, 1024, 4096)
names = ("PATH", "HOME", "TMPDIR", "CARGO_HOME", "CARGO_TARGET_DIR", "RUSTUP_HOME")
environment = {name: os.environ[name] for name in names if name in os.environ}
build = subprocess.check_output(
    ["cargo", "test", "-p", "hocket-tests", "--test", "deepseek_scale",
     "--locked", "--no-run", "--message-format=json"], text=True, env=environment
)
binary, = [item["executable"] for item in map(json.loads, build.splitlines())
           if item.get("executable") and item["target"]["name"] == "deepseek_scale"]

for size in list(map(int, sys.argv[1:])) or sizes:
    if size not in sizes:
        sys.exit(f"Choose a size from {sizes}")
    for pair in range(1, 4):
        arms = ("hold", "release") if pair % 2 else ("release", "hold")
        for arm in arms:
            print(f"{size} pair {pair} {arm}", file=sys.stderr)
            run = subprocess.run(
                [binary, "--ignored", "--exact", "offline_scale", "--nocapture"],
                env=dict(environment, HOCKET_N=str(size), HOCKET_ARM=arm),
                stdout=subprocess.PIPE, text=True, timeout=300,
            )
            for line in run.stdout.splitlines():
                if line.startswith("SCALE "):
                    print(json.dumps(dict(json.loads(line[6:]), pair=pair),
                                     separators=(",", ":")), flush=True)
                    break
            else:
                sys.exit("Missing measurement")
            run.check_returncode()
