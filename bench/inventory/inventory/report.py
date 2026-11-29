"""Lay the stock out as a report."""

from inventory.levels import low
from inventory.pricing import line_value, pounds
from inventory.store import Item


def grouped(items: list[Item]) -> dict[str, list[Item]]:
    """The items by category, categories in alphabetical order, items by SKU."""
    groups: dict[str, list[Item]] = {}
    for item in items:
        groups.setdefault(item.category, []).append(item)
    return {category: sorted(groups[category], key=lambda i: i.name) for category in sorted(groups)}


def render(items: list[Item]) -> str:
    lines = []
    total = 0
    for category, members in grouped(items).items():
        lines.append(category.upper())
        subtotal = 0
        for item in members:
            value = line_value(item.quantity, item.unit_price)
            subtotal += value
            mark = "  LOW" if low(item.category, item.quantity) else ""
            lines.append(f"  {item.sku:<8} {item.name:<24} {item.quantity:>5} {pounds(value):>12}{mark}")
        lines.append(f"  {'subtotal':<39} {pounds(subtotal):>12}")
        total += subtotal
    lines.append(f"{'TOTAL':<41} {pounds(total):>12}")
    return "\n".join(lines)
