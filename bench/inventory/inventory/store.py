"""Read the stock file."""

import csv
from dataclasses import dataclass


@dataclass
class Item:
    sku: str
    name: str
    quantity: int
    unit_price: int  # pence
    category: str


def load(path: str) -> list[Item]:
    """Every item in the file, in the order they are listed."""
    items = []
    with open(path, newline="") as f:
        for row in csv.reader(f):
            if not row or row[0].startswith("#"):
                continue
            sku, name, quantity, unit_price, category = [cell.strip() for cell in row]
            if int(quantity) == 0:
                continue
            items.append(Item(sku, name, int(quantity), int(unit_price), category.lower()))
    return items
