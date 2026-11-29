"""The command line: `python -m inventory report <file>`."""

import sys

from inventory.report import render
from inventory.store import load


def main(argv: list[str]) -> int:
    if len(argv) != 2 or argv[0] != "report":
        print("usage: python -m inventory report <file>", file=sys.stderr)
        return 2
    print(render(load(argv[1])))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
