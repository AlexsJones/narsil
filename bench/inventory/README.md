# inventory

Stock levels and their value, from a CSV of items.

    python -m inventory report stock.csv

Each line of the CSV is `sku,name,quantity,unit_price,category`. The report lists the items
by category, then by SKU, with the value of each line (quantity times unit price), a subtotal
for each category and a total. Prices are in pence in the file and are shown in pounds.

A line with a quantity below its category's reorder level (see `inventory/levels.py`) is
marked `LOW`. Items with a quantity of zero are still listed.
