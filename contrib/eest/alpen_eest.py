"""Pytest plugin that applies Alpen's skips to an upstream EEST checkout.

Loaded by contrib/run-eest-remote.sh with `-p alpen_eest`.
"""

from fnmatch import fnmatchcase
from pathlib import Path

import pytest

SKIPS_FILE = Path(__file__).with_name("skips.txt")


@pytest.hookimpl(trylast=True)  # after EEST deselects the tests it won't run
def pytest_collection_modifyitems(config: pytest.Config, items: list[pytest.Item]) -> None:
    lines = (line.strip() for line in SKIPS_FILE.read_text().splitlines())
    patterns = [line for line in lines if line and not line.startswith("#")]
    unused = set(patterns)
    for item in items:
        for pattern in patterns:
            # Only `*` is a wildcard: node IDs contain literal brackets.
            if fnmatchcase(item.nodeid, pattern.replace("[", "[[]")):
                item.add_marker(pytest.mark.skip(reason=f"alpen: {pattern}"))
                unused.discard(pattern)
                break

    # Only a full collection can tell that a skip is stale, so the runner does one
    # before the real run.
    if config.option.collectonly and unused:
        raise pytest.UsageError(
            f"{SKIPS_FILE} has skips that match no test:\n" + "\n".join(sorted(unused))
        )
