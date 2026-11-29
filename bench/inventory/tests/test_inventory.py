import os
import tempfile
import unittest

from inventory.levels import low
from inventory.pricing import line_value, pounds
from inventory.report import grouped, render
from inventory.store import Item, load

STOCK = os.path.join(os.path.dirname(__file__), "..", "stock.csv")


class LoadTest(unittest.TestCase):
    def test_every_item_is_read_and_categories_are_lower_case(self):
        items = load(STOCK)
        self.assertEqual(len(items), 7)
        self.assertEqual({i.category for i in items}, {"tools", "paint", "fixings", "general"})

    def test_an_item_with_none_in_stock_is_still_listed(self):
        self.assertIn("P-110", [i.sku for i in load(STOCK)])

    def test_blank_lines_and_comments_are_skipped(self):
        with tempfile.NamedTemporaryFile("w", suffix=".csv", delete=False) as f:
            f.write("# a comment\n\nA-1,Thing,2,100,misc\n")
        try:
            self.assertEqual([i.sku for i in load(f.name)], ["A-1"])
        finally:
            os.unlink(f.name)


class PricingTest(unittest.TestCase):
    def test_a_line_is_worth_quantity_times_price(self):
        self.assertEqual(line_value(12, 1499), 17988)

    def test_pence_are_shown_as_pounds_with_two_places(self):
        self.assertEqual(pounds(123456), "£1,234.56")
        self.assertEqual(pounds(32050), "£320.50")
        self.assertEqual(pounds(1005), "£10.05")
        self.assertEqual(pounds(0), "£0.00")


class LevelsTest(unittest.TestCase):
    def test_low_is_below_the_level_not_at_it(self):
        self.assertTrue(low("tools", 4))
        self.assertFalse(low("tools", 5))
        self.assertFalse(low("paint", 10))

    def test_a_category_with_no_level_uses_the_default(self):
        self.assertTrue(low("general", 2))
        self.assertFalse(low("general", 3))


class ReportTest(unittest.TestCase):
    def test_items_are_by_category_then_by_sku(self):
        groups = grouped(load(STOCK))
        self.assertEqual(list(groups), ["fixings", "general", "paint", "tools"])
        self.assertEqual([i.sku for i in groups["fixings"]], ["F-050", "F-900"])
        self.assertEqual([i.sku for i in groups["tools"]], ["T-020", "T-100"])

    def test_the_report_has_subtotals_a_total_and_marks_what_is_low(self):
        text = render(load(STOCK))
        self.assertIn("TOOLS", text)
        self.assertIn('T-020    Spirit level                 4       £90.00  LOW', text)
        self.assertIn('P-300    Masonry paint 5l            10      £320.50', text)
        self.assertNotIn('P-300    Masonry paint 5l            10      £320.50  LOW', text)
        self.assertIn('P-110    Primer 1l                    0        £0.00  LOW', text)
        self.assertTrue(text.splitlines()[-1].endswith("£2,096.33"), text.splitlines()[-1])

    def test_an_empty_file_is_a_report_with_a_total_of_nothing(self):
        self.assertEqual(render([]), f"{'TOTAL':<41} {'£0.00':>12}")


if __name__ == "__main__":
    unittest.main()
