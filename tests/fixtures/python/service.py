#!/usr/bin/env python3
"""Service discovery for the agent session transport.

Exercises every item shape the summarizer claims: the shebang and module
docstring, an import block, module-level constants, a decorated class with
methods and accessors, async definitions, a private helper, and the
`__main__` guard.

The examples in this docstring must not become items:

    def fake_documented(fn): pass
    class Documented: pass
"""

import asyncio
import logging
import os
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Awaitable, Optional

from .transport import Connection, Registry
from .transport.errors import TransportError

# A module-level constant, in the convention the summarizer requires: an
# all-upper-case name, so `app = Flask(__name__)` is not one.
DEFAULT_TIMEOUT = 30.0
MAX_CONNECTIONS = 16
_VERSION: str = "1.4.2"

logger = logging.getLogger(__name__)

# Not a constant: lower case, so no item.
registry = Registry()


@dataclass(frozen=True)
class SessionConfig:
    """Configuration for one session.

    A decorated class is one item, and its span starts at the decorator.
    """

    root: Path
    timeout: float = DEFAULT_TIMEOUT
    tags: dict[str, str] = field(default_factory=dict)

    @property
    def resolved(self) -> Path:
        return self.root.resolve()

    @classmethod
    def from_mapping(cls, mapping: dict[str, Any]) -> "SessionConfig":
        return cls(root=Path(mapping["root"]))

    @staticmethod
    def _check(value: float) -> None:
        if value <= 0:
            raise TransportError("timeout must be positive")

    async def open(self, *, retries: int = 0) -> Connection:
        """Open the underlying connection."""
        self._check(self.timeout)
        # A nested definition belongs to the method, not to the module.
        async def attempt(n: int) -> Connection:
            return await Connection.connect(self.resolved, timeout=self.timeout)

        return await attempt(retries)


class SessionPool:
    """A pool of open sessions, keyed by root."""

    def __init__(self, config: SessionConfig) -> None:
        self.config = config
        self._open: dict[Path, Connection] = {}

    async def acquire(self) -> Connection:
        key = self.config.resolved
        if key not in self._open:
            self._open[key] = await self.config.open()
        return self._open[key]

    def release(self, connection: Connection) -> None:
        self._open.pop(connection.root, None)
        connection.close()

    def __len__(self) -> int:
        return len(self._open)

    class Stats:
        """A nested class, reported one level further in."""

        def __init__(self) -> None:
            self.count = 0

        def bump(self) -> None:
            self.count += 1


async def open_session(config: SessionConfig) -> Connection:
    """Open a session, retrying on transport failure."""
    for attempt in range(3):
        try:
            return await config.open(retries=attempt)
        except TransportError:
            if attempt == 2:
                raise
            await asyncio.sleep(0.1 * attempt)
    raise AssertionError("unreachable")


def _discover_venv(root: Path) -> Optional[Path]:
    """Find a virtualenv under `root`.

    A private helper: still a `function`, because a reader navigating a module
    wants its top-level names whether or not they are exported.

    The SQL below is a string, so nothing in it is an item:

        def not_in_the_sql(): pass
    """
    query = """
def also_not_an_item(): pass
class NotAClass: pass
"""
    del query
    for candidate in (".venv", "venv", "env"):
        path = root / candidate
        if (path / "pyvenv.cfg").is_file():
            return path
    return None


def main(argv: list[str]) -> int:
    """Entry point."""
    root = Path(argv[1] if len(argv) > 1 else os.getcwd())
    venv = _discover_venv(root)
    logger.info("venv=%s", venv)
    config = SessionConfig.from_mapping({"root": str(root)})
    asyncio.run(open_session(config))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
