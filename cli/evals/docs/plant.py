"""Copies bla's settings code and their documentation into DEST and plants five false defaults in the documentation.

Prints the planted settings, one per line, which is what a run is scored against. Taken from the live files each
time, so the task follows bla as it changes; a default that is no longer documented is skipped and not printed.
"""
import re, shutil, sys
from pathlib import Path

CLI = Path(__file__).resolve().parents[2]
FALSE = {"maxSteps": 400, "maxAgents": 12, "maxAgentDepth": 2, "goalMaxSteps": 250, "previewLines": 10}

def main(dest: Path) -> None:
    (dest / "src").mkdir(parents=True, exist_ok=True)
    (dest / "docs").mkdir(parents=True, exist_ok=True)
    shutil.copy(CLI / "src" / "config.rs", dest / "src" / "config.rs")
    text = (CLI / "docs" / "configuration.md").read_text()
    lines = text.split("\n")
    for i, line in enumerate(lines):
        for name, wrong in FALSE.items():
            if line.startswith(f"| `{name}` |"):
                m = re.search(r"\((\d+)\)", line)
                if m and int(m.group(1)) != wrong:
                    lines[i] = line[: m.start()] + f"({wrong})" + line[m.end() :]
                    print(name)
    (dest / "docs" / "configuration.md").write_text("\n".join(lines))

if __name__ == "__main__":
    main(Path(sys.argv[1]))
