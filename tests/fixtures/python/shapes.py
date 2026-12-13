"""Shapes that a naive column-0 scanner gets wrong.

Every item here fails one of the rules a simpler scanner would use, so this
fixture is the regression corpus for the boundary logic: decorator runs, one-line
bodies, tab indentation, and a class whose members are not `def`s.
"""

import functools
from abc import ABC, abstractmethod
from typing import Final, overload

# A `try`/`except` import guard is still an import. The `try:` itself is not an
# item, and neither is the `except` branch's assignment.
try:
    import uvloop
except ImportError:
    uvloop = None

__all__ = [
    "alpha",
    "beta",
]

ALPHA: Final[int] = 1
BETA = 2


class Empty:
    pass


class OneLiner(Base):
    pass


class DocstringOnly:
    """Only a docstring, so the body is one line of text."""

    def method(self):
        return 1


def decorator(fn):
    @functools.wraps(fn)
    def wrapper(*args, **kwargs):
        return fn(*args, **kwargs)

    return wrapper


# Two decorators on one class: both belong to its span.
@decorator
@functools.total_ordering
class Shape(ABC):
    """An abstract shape."""

    @property
    @functools.cached_property  # type: ignore[misc]
    def name(self) -> str:
        return type(self).__name__

    @abstractmethod
    def area(self) -> float: ...

    @staticmethod
    def make(kind: str) -> "Shape":
        """A factory, whose body defines a closure."""

        def inner() -> "Shape":
            return Shape()

        return inner()

    @overload
    def scale(self, by: int) -> "Shape": ...

    @overload
    def scale(self, by: float) -> "Shape": ...

    def scale(self, by):
        """Three `def`s named `scale`, three items."""
        return self


class TabIndented:
	"""Indented with tabs, which Python counts to the next multiple of 8."""

	def one(self):
		return 1

	def two(self):
		def nested():
			return 2

		return nested()


X = 1; Y = 2


def after_the_semicolon():
    pass
