"""When to reorder."""

REORDER = {"tools": 5, "paint": 10, "fixings": 100}
DEFAULT = 3


def low(category: str, quantity: int) -> bool:
    """Whether a quantity is below the level at which its category is reordered."""
    return quantity <= REORDER.get(category, DEFAULT)
