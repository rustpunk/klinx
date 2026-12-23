"""Compare two local desktop builds on identical disposable example workspaces."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SCENES = (
    ("empty", None, "hybrid"),
    ("split", "customer_etl.yaml", "hybrid"),
    ("composition", "customer_clean.yaml", "canvas"),
    ("editor", "order_fulfillment.yaml", "editor"),
)


def examples(destination):
    # Never copy a local session or point the app at a developer's checkout.
    source = ROOT / "examples/pipelines"
    for path in sorted(source.rglob("*")):
        relative = path.relative_to(source)
        if any(part.startswith(".") for part in relative.parts):
            continue
        if path.suffix not in {".yaml", ".toml", ".csv"} or not path.is_file():
            continue
        if path.resolve() != path:
            raise ValueError(f"Unexpected symlink in examples: {relative}")
        target = destination / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, target)


def capture(binary, scene, active, layout, output):
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp)
        workspace = home / "pipelines"
        examples(workspace)
        tabs = [str(workspace / name) for _, name, _ in SCENES if name]
        if not all(Path(tab).is_file() for tab in tabs):
            raise ValueError("Missing example pipeline")
        state = {
            "version": 1,
            "navigation": {
                "active_context": "pipeline",
                "pipeline_layout_mode": layout,
                "activity_bar_visible": True,
            },
            "tabs": {
                "open": tabs if active else [],
                "active": str(workspace / active) if active else None,
            },
            "theme": "oxide",
        }
        (workspace / ".kiln-state.json").write_text(json.dumps(state))
        env = dict(os.environ, HOME=str(home), KLINX_BIN=str(binary),
                   KLINX_XVFB_SIZE="1400x900x24", KLINX_PARK_POINTER="1",
                   GTK_OVERLAY_SCROLLING="0")
        for key in ("CONFIG", "DATA", "CACHE", "STATE"):
            env[f"XDG_{key}_HOME"] = str(home / key)
        subprocess.run([ROOT / "scripts/shot.sh", output, workspace],
                       cwd=home, env=env, check=True)
    dimensions, colors = subprocess.check_output(
        ["identify", "-format", "%wx%h %k", output], text=True
    ).split()
    if dimensions != "1400x900" or int(colors) < 100:
        raise ValueError(f"Missing or incomplete render for {scene}")
    pixels = subprocess.check_output(["convert", output, "-depth", "8", "rgb:-"])
    print(scene, hashlib.sha256(pixels).hexdigest(), flush=True)
    return pixels


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    if args.reference.samefile(args.candidate):
        parser.error("Provide separate reference and candidate binaries")
    different = []
    seen = set()
    for scene, active, layout in SCENES:
        before, after = [
            capture(binary.resolve(), scene, active, layout, out / f"{scene}-{label}.png")
            for label, binary in (("before", args.reference), ("after", args.candidate))
        ]
        if before in seen:
            raise ValueError(f"Reference repeated a previous view for {scene}")
        seen.add(before)
        if before != after:
            different.append(scene)
    if different:
        raise SystemExit("Inspect changed renders for " + ", ".join(different))
    print("All desktop scenes match. Inspect the captures for expected content.")


if __name__ == "__main__":
    main()
