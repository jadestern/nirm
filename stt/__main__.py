"""Keep the original launcher usable after installing the native tray."""

import os
import sys
from pathlib import Path


def main():
    root = Path(__file__).resolve().parent.parent
    native = root / "target/release/nirm"
    if os.environ.get("STT_LEGACY") != "1" and os.access(native, os.X_OK):
        os.chdir(root)
        os.execv(native, [str(native), *sys.argv[1:]])

    from .tray import main as legacy_main

    return legacy_main()


raise SystemExit(main())
