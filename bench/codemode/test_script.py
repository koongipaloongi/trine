"""The script prototype (CHEAPER.md): what it accepts, and that its guide is true."""
import unittest
import langs
from shop import Shop


def go(code):
    return langs.run("script", code, Shop())


class Scripts(unittest.TestCase):
    def test_functions_that_use_tools_get_the_network(self):
        out = go('fn one(id: Int) -> Order:\n  tools.get_order(id)\n\nfn two(id: Int) -> Int:\n  one(\n    id).id\n\nprint([two(i) for i in [1001, 1002]], f"{two(1003)} {{two(1)}}")\n')
        self.assertEqual((out.stage, out.text), ("ok", "[1001, 1002] 1003 {two(1)}\n"))

    def test_a_failed_tool_stops_the_script_unless_tried(self):
        out = go('print("a")\ntools.get_order(9)\nprint("b")\n')
        self.assertEqual((out.stage, out.text), ("run", "a\nstopped: get_order failed: no order 9\n"))
        out = go('match try tools.get_order(9):\n  Ok(o) => print(o.id)\n  Err(e) => print("no: " + e)\n')
        self.assertEqual((out.stage, out.text), ("ok", "no: no order 9\n"))

    def test_messages_point_at_the_script(self):
        out = go('fn f(a: Int) -> Int:\n  a + 1\n\nlet s = "x"\nprint(f(s))\n')
        self.assertEqual((out.stage, out.text), ("check", "line 5: type error: expected Int, found Str\n  print(f(s))"))
        out = go('let m = {"a": 1}\nprint(m["b"])\n')
        self.assertEqual((out.stage, out.text.strip()), ("run", 'line 2: runtime error: key "b" is not in the map\n  print(m["b"])'))
        self.assertIn("top level", go("fn main(sys):\n  print(1)\n").text)
        self.assertEqual(go("fn main(sys):\n  tools.cancel_order(1001)\n").stage, "check")

    def test_the_guide_is_true(self):
        out = go('''var m = {}
for w in ["b", "a", "b"]:
  m[w] = (get(m, w) ?? 0) + 1
print(m, keys(m), values(m), "a" in m, [k for k in m])
var xs = [3, 1]
xs = push(xs, 2)
xs += [9]
print(sort(xs), sort_by(xs, fn(x) => (-x, x)), sum(xs, 0), xs[1:3], reverse(xs), min(4, 2), max(4, 2), abs(-3))
print(lower("Ab"), trim(" a "), split("a,b", ","), join(["a", "b"], ", "), replace("aXa", "X", "-"), starts_with("abc", "a"), str(5) + "!")
let y = if len(xs) > 2: 1 else: 2
let some = Some(3)
print(y, some == None, some ?? 0, not (7 in xs), 7 / 2, -7 / 2, float(1) / 2.0, int(2.7), round(2.6))
print({x: x * 2 for x in [1]}, add(set([1, 1]), 2) == set([1, 2]), true)
let s = "hi"
print(f"ANSWER: \\"{s}\\"")
print(f"ANSWER: {["a", "b"]}")
print(f"ANSWER: {m}")
''')
        self.assertEqual(out.stage, "ok", out.text)
        self.assertEqual(out.text.split("\n"), [
            '{"b": 2, "a": 1} ["b", "a"] [2, 1] true ["b", "a"]', '[1, 2, 3, 9] [9, 3, 2, 1] 15 [1, 2] [9, 2, 1, 3] 2 4 3',
            'ab a ["a", "b"] a, b a-a true 5!', '1 false 3 true 3 -4 0.5 2 3', '{1: 2} true true', 'ANSWER: "hi"', 'ANSWER: ["a", "b"]', 'ANSWER: {"b": 2, "a": 1}', ''])


if __name__ == "__main__":
    unittest.main()
