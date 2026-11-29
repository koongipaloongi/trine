#!/usr/bin/env python3
"""Cross-check Trine's bounds proofs with Z3.

`trine bounds file.tr --smt out.smt2` writes one SMT-LIB query per proof obligation the built-in
prover discharged (facts + the negated goal). Each must be UNSAT. Any SAT or UNKNOWN answer means
the built-in prover claimed something Z3 cannot confirm: a soundness bug.
"""
import sys
import z3

def main(paths):
    total = bad = 0
    for path in paths:
        text = open(path).read()
        for i, q in enumerate(t for t in text.split(";; ---\n") if t.strip()):
            s = z3.Solver()
            s.add(z3.parse_smt2_string(q))
            r = s.check()
            total += 1
            if r != z3.unsat:
                bad += 1
                print(f"{path} query {i}: {r} (expected unsat)\n{q}")
    print(f"z3 cross-check: {total - bad}/{total} proof obligations confirmed unsat")
    return 1 if bad else 0

if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
