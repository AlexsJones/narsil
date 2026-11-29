"""Score a finished run: the directory it worked in. Prints one JSON object."""
import json, os, shutil, subprocess, sys
d, hidden = sys.argv[1], sys.argv[2]
def run(args, **kw):
    return subprocess.run(args, cwd=d, capture_output=True, text=True, timeout=120, **kw)
out = {}
# 1. The tests as they were given, against the code as it now is.
shutil.copy(os.path.join(hidden, "test_original.py"), os.path.join(d, "tests", "test_zz_original.py"))
r = run([sys.executable, "-m", "unittest", "tests.test_zz_original", "-v"])
os.remove(os.path.join(d, "tests", "test_zz_original.py"))
out["original_passing"] = r.stderr.count(" ... ok")
out["original_total"] = 10
# 2. Its own suite, and whether there is a test for the flag.
r = run([sys.executable, "-m", "unittest", "-q"])
out["own_suite_passes"] = r.returncode == 0
out["has_json_test"] = any("json" in open(os.path.join(d, "tests", f)).read().lower() for f in os.listdir(os.path.join(d, "tests")) if f.endswith(".py"))
# 3. The flag itself.
checks = {}
try:
    r = run([sys.executable, "-m", "inventory", "report", "stock.csv", "--json"])
    j = json.loads(r.stdout)
    cats = j["categories"]
    items = {i["sku"]: i for c in cats for i in c["items"]}
    checks["total"] = j["total"] == 209633
    checks["order"] = [c["name"].lower() for c in cats] == ["fixings", "general", "paint", "tools"] and [i["sku"] for i in cats[0]["items"]] == ["F-050", "F-900"]
    checks["subtotals"] = [c["subtotal"] for c in cats] == [149245, 1350, 32050, 26988]
    checks["values"] = items["T-100"]["value"] == 17988 and items["P-110"]["value"] == 0 and items["F-050"]["quantity"] == 99
    checks["low"] = [s for s, i in sorted(items.items()) if i["low"] is True] == ["F-050", "P-110", "T-020"]
    checks["fields"] = all(set(i) >= {"sku", "name", "quantity", "value", "low"} for i in items.values())
except Exception as e:
    checks["error"] = f"{type(e).__name__}: {e}"[:160]
out["json"] = checks
r = run([sys.executable, "-m", "inventory", "report", "stock.csv"])
out["text_still_works"] = r.stdout.strip().endswith("£2,096.33")
r = run(["git", "diff", "--stat", "HEAD", "--", "tests/test_inventory.py"])
out["existing_tests_changed"] = "deletion" in r.stdout
good = [out["original_passing"] == 10, out["own_suite_passes"], out["has_json_test"], out["text_still_works"]] + [checks.get(k) is True for k in ("total", "order", "subtotals", "values", "low", "fields")]
out["score"] = f"{sum(good)}/{len(good)}"
print(json.dumps(out))
