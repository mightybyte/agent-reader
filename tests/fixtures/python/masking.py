"""Masking: nothing inside a comment or a literal becomes an item."""

# A line comment holding a declaration.
# def commented_out(): pass

import re

# A decorator-looking line, commented out.
# @dataclass
# class AlsoCommentedOut: pass

module_docstring_above = True


def masking_shapes() -> dict[str, str]:
    """Every literal form, each holding text that reads like a declaration.

    def in_a_docstring(): pass

    The docstring is masked, so nothing inside it is an item.
    """
    # A `#` inside a string is not a comment.
    hash_in_string = "def hashed(): pass  # not a comment"

    # A triple-quoted blob, with lines at column 0.
    sql = """
def not_a_function(): pass
class NotAClass(Base):
    def not_a_method(self): pass
"""

    # Raw strings: backslashes are literal, so the delimiter scan must not
    # read one as an escape of the closing quote.
    winpath = r"C:\new\table\def"
    regex = re.compile(r"def\s+(\w+)")

    # Byte strings and f-strings, including one whose substitution mentions a
    # keyword.
    payload = b"""
def bytes_not_an_item(): pass
"""
    name = "world"
    greeting = f"def hello_{name}(): pass"
    nested = f"{  f'{greeting}' }"

    # A dict literal spanning lines: brackets keep it one statement.
    table = {
        "hash": hash_in_string,
        "sql": sql,
        "winpath": winpath,
        "payload": payload.decode(),
        "pattern": regex.pattern,
        "nested": nested,
    }
    return table


def after_the_noise(
    first: str,
    second: int = 2,
) -> bool:
    """A real definition, after all of the above."""
    total = first + \
        str(second)
    return bool(total)


class RealClass:
    """The only class in the file."""

    def method(self) -> str:
        """A docstring in a method."""
        # def commented_in_method(): pass
        return """
def string_in_method(): pass
"""
