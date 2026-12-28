import os
import subprocess
import sys
from pathlib import Path

APP_DIR = Path(__file__).resolve().parent.parent
CSC_PATH = (
    Path(os.environ.get("WINDIR", r"C:\Windows"))
    / "Microsoft.NET"
    / "Framework64"
    / "v4.0.30319"
    / "csc.exe"
)
SRC_PATH = APP_DIR / "scripts" / "FocusNoiseLauncher.cs"
OUT_PATH = APP_DIR / "FocusNoise.exe"


def main() -> int:
    if not CSC_PATH.is_file():
        print(f"csc.exe not found: {CSC_PATH}", file=sys.stderr)
        return 1
    if not SRC_PATH.is_file():
        print(f"Source file not found: {SRC_PATH}", file=sys.stderr)
        return 1

    cmd = [
        str(CSC_PATH),
        "/nologo",
        "/target:winexe",
        "/optimize+",
        f"/out:{OUT_PATH}",
        str(SRC_PATH),
    ]
    result = subprocess.run(cmd)
    if result.returncode == 0:
        print(f"Built {OUT_PATH}")
    return result.returncode


if __name__ == "__main__":
    raise SystemExit(main())
