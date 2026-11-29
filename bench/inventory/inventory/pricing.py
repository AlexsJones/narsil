"""Values, in pence, and how they are shown."""


def line_value(quantity: int, unit_price: int) -> int:
    return quantity * unit_price


def pounds(pence: int) -> str:
    """Pence as pounds: 123456 is £1,234.56."""
    return f"£{pence // 100:,}.{pence % 100}"
