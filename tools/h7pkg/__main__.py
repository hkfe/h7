"""``python path/to/h7pkg <command>`` or ``python -m h7pkg <command>``."""

import sys
from pathlib import Path

if sys.version_info < (3, 9):
    sys.exit("h7 plugin needs Python 3.9 or later")

if __package__ in (None, ""):
    # Run as a folder: make the package importable by its name.
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    from h7pkg.cli import main
else:
    from .cli import main

sys.exit(main())
