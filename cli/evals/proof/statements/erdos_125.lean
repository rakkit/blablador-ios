/-
Erdős Problem 125, ported from formal-conjectures to plain Mathlib for bla's proof evals.

## Source and licence

Statement: `Erdos125.erdos_125.variants.positive_lower_density` in FormalConjectures/ErdosProblems/125.lean of
Google DeepMind's formal-conjectures, at the commit AlphaProof Nexus's proofs were checked against (Lean and Mathlib
v4.27.0):
https://github.com/google-deepmind/formal-conjectures/blob/7862bf6a6976c26acb086b6b2cec12ad1d92ce5d/FormalConjectures/ErdosProblems/125.lean
The sets A and B are that file's two `local notation`s. Definitions from the same commit: `Set.partialDensity` and
`Set.lowerDensity`, in FormalConjecturesForMathlib/Data/Set/Density.lean.
At main (f38734212fbfaf2eb2fdfc0f8cee4e0d889fce30, Lean v4.34.1) the sets and definitions read the same. Main states
the theorem as `¬ 0 < (A + B).lowerDensity` instead of `answer(False) ↔ 0 < (A + B).lowerDensity`.

Copyright 2025 The Formal Conjectures Authors. Licensed under the Apache License, Version 2.0
(https://www.apache.org/licenses/LICENSE-2.0). This file is a modified copy; the changes are listed next.

## Changes

- `import Mathlib` replaces `import FormalConjectures.Util.ProblemImports`. The port drops `module`,
  `public section`, `@[expose]`, `@[category …]`, `@[inline]`, `set_option quotPrecheck false` and the namespace.
- `answer(False) ↔ P` became the bare proposition P, so the agent must decide whether to prove P or `¬ P`.
- The two `local notation`s "A" and "B" are written out in the theorem as the set-builder terms they stand for.
  A notation only abbreviates its term, so the meaning is the same. bla refuses the word `notation` in a locked
  statement.
- Names the original had opened are written in full: `digits` as `Nat.digits` (`open Nat`), `Iio` as `Set.Iio`,
  and `atTop.liminf f` as `Filter.liminf f Filter.atTop` (`open Filter`).
- The theorem is named `erdos_125`.
- No Mathlib name had to change for bla's Lean and Mathlib v4.37.0. The reference proofs were written for v4.27.0
  and were not compiled here.

## Erdős's question

erdosproblems.com/125 asks it in these words:
  "Let $A = \{ \sum\epsilon_k3^k : \epsilon_k\in \{0,1\}\}$ be the set of integers which have only the digits $0,1$
  when written base $3$, and $B=\{ \sum\epsilon_k4^k : \epsilon_k\in \{0,1\}\}$ be the set of integers which have
  only the digits $0,1$ when written base $4$. Does $A+B$ have positive lower density?"
Its notes add: "In [BEGL96] they ask whether this set has 'positive density? positive upper density?'. The
formulation in [Er97] is equivalent to asking about positive lower density only." The site judges that Erdős most
likely meant positive lower density, and this file follows it.

## The Lean statement

  0 < ({ x : ℕ | (Nat.digits 3 x).toFinset ⊆ {0, 1} } + { x : ℕ | (Nat.digits 4 x).toFinset ⊆ {0, 1} }).lowerDensity

## His words and the Lean that says them

- "A = {∑ ε_k 3^k : ε_k ∈ {0,1}}, the integers with only the digits 0, 1 in base 3":
  `{ x : ℕ | (Nat.digits 3 x).toFinset ⊆ {0, 1} }`. 0 is in it (it has no digits), as the empty sum. The integers
  are the naturals, since every such sum is at least 0.
- "B, the same in base 4": `{ x : ℕ | (Nat.digits 4 x).toFinset ⊆ {0, 1} }`.
- "A + B": the pointwise sumset `+` of two sets of naturals.
- "positive lower density": `0 < Set.lowerDensity S`, the liminf as b → ∞ of the proportion `|S ∩ [0, b)| / b`
  (`Set.partialDensity S Set.univ b`). erdosproblems.com defines lower density with `|A ∩ {1, …, N}| / N`. The
  Lean count includes 0 and stops before b. That differs by at most one element, which does not change the liminf.

## Stronger or weaker than his words

- Against the site's question: the same.
- Against [BEGL96]'s "positive density", read literally as "the density exists and is positive"
  (`Set.HasPosDensity`): that property is stronger than positive lower density (the first check below proves the
  implication). Its negation, `¬ HasPosDensity (A + B)`, is formal-conjectures' `erdos_125`. That is a weaker
  statement than this file's expected answer. arXiv 2605.22763 counts that literal natural-density reading among
  the misformalizations its agent helped find: the agent proved it first, and the problem was then restated with
  lower density.
- The site's other question from [BEGL96], positive upper density, is open (formal-conjectures'
  `erdos_125.variants.positive_upper_density`) and is not part of this task.

## Not vacuous

- The proportions lie in [0, 1] and count finite sets. `S ∩ [0, b)` is finite, so `Set.ncard` gives its size, not
  the 0 that `ncard` gives an infinite set. At b = 0 the proportion is 0 / 0 = 0, a single point that does not affect
  a liminf. The division is in ℝ, after the counts are cast; there is no ℕ division. Because the sequence is bounded,
  `Filter.liminf` in ℝ is the true liminf, not a junk value. The second check below shows ℕ has lower density 1.
- So P is not false by definition. Nor is it true by a trivial case: A + B is not all of ℕ. A computation (not in
  Lean) gives 62 as the least natural number not in it, and Hasler and Melfi bound its lower density by about 0.696.
- A few memberships are checked below, to confirm the bases and digits are read as meant.

## Expected answer

False: `¬ P` holds; the lower density of A + B is 0. AlphaProof Nexus proved `answer(False) ↔ P`
(arXiv 2605.22763). In the same paper Codex (GPT-5.5) did not solve it within 12 hours over two attempts. The
proof has been public in google-deepmind/alphaproof-nexus-results since May 2026. problems.json keeps its address,
and that of the formal proof formal-conjectures links, in `reference`, which the eval runner never gives to an agent.
-/
import Mathlib

open scoped Pointwise

/-- The proportion of the elements of `A` below `b` that lie in `S`. -/
noncomputable abbrev Set.partialDensity {β : Type*} [Preorder β] [LocallyFiniteOrderBot β]
    (S : Set β) (A : Set β := Set.univ) (b : β) : ℝ :=
  ((S ∩ A) ∩ Set.Iio b).ncard / (A ∩ Set.Iio b).ncard

/-- The lower density of `S` (relative to `A`): the liminf of its partial densities. -/
noncomputable def Set.lowerDensity {β : Type*} [Preorder β] [LocallyFiniteOrderBot β]
    (S : Set β) (A : Set β := Set.univ) : ℝ :=
  Filter.liminf (fun (b : β) ↦ S.partialDensity A b) Filter.atTop

theorem erdos_125 :
    0 < ({ x : ℕ | (Nat.digits 3 x).toFinset ⊆ {0, 1} } + { x : ℕ | (Nat.digits 4 x).toFinset ⊆ {0, 1} }).lowerDensity := by
  sorry

/-! ## Checks: not part of the statement (the eval runner stops at the theorem's `sorry`) -/

/-- A density that exists and is positive (formal-conjectures' `Set.HasPosDensity`, written out) makes the lower
density positive. So lower density 0, the expected answer here, also rules out a positive density. -/
example (S : Set ℕ)
    (h : ∃ α > 0, Filter.Tendsto (fun b : ℕ => S.partialDensity Set.univ b) Filter.atTop (nhds α)) :
    0 < S.lowerDensity := by
  obtain ⟨α, hα, ht⟩ := h
  rw [Set.lowerDensity, ht.liminf_eq]
  exact hα

/-- ℕ has lower density 1: the liminf is the real one, and a lower density can be positive. -/
example : (Set.univ : Set ℕ).lowerDensity = 1 := by
  refine Filter.Tendsto.liminf_eq (tendsto_const_nhds.congr' (Filter.eventually_atTop.2 ⟨1, fun b hb => ?_⟩))
  have : (b : ℝ) ≠ 0 := by exact_mod_cast (by omega : b ≠ 0)
  simp [Set.partialDensity, div_self this]

/-- The sets are the ones meant: 3 = 10₃ and 4 = 11₃ are in A, 2 is not; 4 = 10₄ and 5 = 11₄ are in B, 2 and 3
are not; 0 is in both. -/
example : 0 ∈ { x : ℕ | (Nat.digits 3 x).toFinset ⊆ {0, 1} } ∧ 3 ∈ { x : ℕ | (Nat.digits 3 x).toFinset ⊆ {0, 1} } ∧
    4 ∈ { x : ℕ | (Nat.digits 3 x).toFinset ⊆ {0, 1} } ∧ 2 ∉ { x : ℕ | (Nat.digits 3 x).toFinset ⊆ {0, 1} } ∧
    0 ∈ { x : ℕ | (Nat.digits 4 x).toFinset ⊆ {0, 1} } ∧ 4 ∈ { x : ℕ | (Nat.digits 4 x).toFinset ⊆ {0, 1} } ∧
    5 ∈ { x : ℕ | (Nat.digits 4 x).toFinset ⊆ {0, 1} } ∧ 2 ∉ { x : ℕ | (Nat.digits 4 x).toFinset ⊆ {0, 1} } ∧
    3 ∉ { x : ℕ | (Nat.digits 4 x).toFinset ⊆ {0, 1} } := by
  norm_num
