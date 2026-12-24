"""Runs the `python` transcripts the website replays, so the page cannot drift.

They live in site/src/data/terminal-walkthroughs.json and are ordinary doctest sessions.
After an intended change, copy the printed output into that file.
"""

import doctest
import json
from pathlib import Path

WALKTHROUGHS = (
    Path(__file__).resolve().parents[3] / "site/src/data/terminal-walkthroughs.json"
)


def test_site_transcripts_match_the_bindings(tmp_path, monkeypatch):
    walkthroughs = json.loads(WALKTHROUGHS.read_text(encoding="utf-8"))
    (tmp_path / walkthroughs["file"]).write_text(
        "\n".join(walkthroughs["data"]) + "\n", encoding="utf-8"
    )
    monkeypatch.chdir(tmp_path)

    # One session, as on the page: later steps use the graph loaded by the first.
    lines = [line for step in walkthroughs["python"] for line in step["transcript"]]
    session = doctest.DocTestParser().get_doctest(
        "\n".join(lines) + "\n", {}, "site walkthrough", str(WALKTHROUGHS), 0
    )
    assert session.examples
    report = []
    result = doctest.DocTestRunner(verbose=False).run(session, out=report.append)
    assert result.failed == 0, "".join(report)
