/-
Checks for the proof problems whose statements are read from a URL when a run starts (see problems.json). Each
`example` shows that a statement's hypotheses can all hold together, so the statement is not true merely because
nothing satisfies them. The ported statements in statements/ carry their own checks.

Compile it from a Mathlib project: `lake env lean /path/to/checks.lean`.
-/
import Mathlib

/-! ## imo_1977_p6 (miniF2F)

`f : ℕ → ℕ` with `0 < f n` for every n (f 0 included) and `f (f n) < f (n + 1)` for `n > 0`; the conclusion is
`f n = n` for `n > 0`. The original problem is on the positive integers. Because `f n ≥ 1`, the hypothesis for
`n > 0` only ever evaluates f at positive arguments, so the free value `f 0` changes nothing. There is no ℕ
subtraction. -/

/-- The identity, with f 0 = 1, satisfies both hypotheses. -/
example : ∃ f : ℕ → ℕ, (∀ n, 0 < f n) ∧ ∀ n, 0 < n → f (f n) < f (n + 1) :=
  ⟨fun n => max n 1, fun n => show 0 < max n 1 by omega,
    fun n hn => show max (max n 1) 1 < max (n + 1) 1 by omega⟩

/-! ## imo_1968_p5_1 (miniF2F)

`f (x + a) = 1 / 2 + √(f x - (f x) ^ 2)` with `a > 0`; the conclusion is that f is periodic. This is part (a) of
IMO 1968 problem 5. Lean's `Real.sqrt` is 0 on negative numbers, but that junk value is never reached: every value
of f is `f (y + a)` for `y = x - a`, so it lies in [1/2, 1] (since `t - t² ≤ 1/4`). On [1/2, 1], `t - t²` is not
negative. -/

/-- The constant `1/2 + √2/4` satisfies the equation, for any period, `a = 1` say. -/
example : ∃ (a : ℝ) (f : ℝ → ℝ), 0 < a ∧ ∀ x, f (x + a) = 1 / 2 + Real.sqrt (f x - (f x) ^ 2) := by
  refine ⟨1, fun _ => 1 / 2 + Real.sqrt 2 / 4, one_pos, fun x => ?_⟩
  have h2 : Real.sqrt 2 ^ 2 = 2 := Real.sq_sqrt (by norm_num)
  have : (1 / 2 + Real.sqrt 2 / 4) - (1 / 2 + Real.sqrt 2 / 4) ^ 2 = (Real.sqrt 2 / 4) ^ 2 := by
    linear_combination (-1 / 8 : ℝ) * h2
  simp only [this, Real.sqrt_sq (by positivity : (0 : ℝ) ≤ Real.sqrt 2 / 4)]

/-! ## putnam_1971_a1 (PutnamBench)

A set S of 9 lattice points in ℤ³ (`S.ncard = 9`; `ncard` is 0 for an infinite set, so S is finite with exactly
9 points) and `L (P, Q)`, the points `t • P + (1 - t) • Q` for `t ∈ (0, 1)`: the open segment between P and Q.
The conclusion is a lattice point on `L (P, Q)` for some `P ≠ Q` in S, which is the problem's "interior of some
line segment that joins two distinct points". It needs all 9 points: the 8 points of {0, 1}³ have no lattice point
strictly between any two of them. The file has no `putnam_1971_a1_solution` to fill in: it is a "prove that"
problem. -/

/-- Nine lattice points on a line, with L as the statement defines it, satisfy both hypotheses. -/
example : ∃ (S : Set (ℤ × ℤ × ℤ)) (L : (ℤ × ℤ × ℤ) × (ℤ × ℤ × ℤ) → Set (ℝ × ℝ × ℝ)), S.ncard = 9 ∧
    L = fun ((a, b, c), (d, e, f)) =>
      {(t*a + (1-t)*d, t*b + (1-t)*e, t*c + (1-t)*f) | t ∈ Set.Ioo (0 : ℝ) 1} := by
  refine ⟨((Finset.range 9).image fun i : ℕ => ((i : ℤ), (0 : ℤ), (0 : ℤ)) : Set (ℤ × ℤ × ℤ)), _, ?_, rfl⟩
  rw [Set.ncard_coe_finset]
  decide
