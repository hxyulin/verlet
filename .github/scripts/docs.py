"""Build the searchable manual from the same Markdown that GitHub renders."""
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

target = Path(sys.argv[1] if len(sys.argv) > 1 else "target").resolve()
output = target / "pages/docs"
repo = "https://github.com/hxyulin/verlet/blob/main/"

# Stage the book so links to source code can leave the Pages project root.
with tempfile.TemporaryDirectory() as tmp:
    book = Path(tmp)
    src = book / "src"
    src.mkdir()
    (book / "theme").mkdir()
    shutil.copy("docs/assets/verlet.svg", book / "theme/favicon.svg")
    shutil.copy("site/book.toml", book)
    shutil.copy("site/verlet.css", book)
    shutil.copy("site/verlet.js", book)
    shutil.copy("site/SUMMARY.md", src)
    for folder in ["assets", "examples"]:
        shutil.copytree(Path("docs") / folder, src / folder)
    for name in re.findall(r"\]\(([\w-]+\.md)\)", Path("site/SUMMARY.md").read_text()):
        chapter = (Path("docs") / name).read_text()
        chapter = chapter.replace("](../", "](" + repo)
        (src / name).write_text(chapter)
    subprocess.run(["mdbook", "build", book, "--dest-dir", output], check=True)
