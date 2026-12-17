---
name: proof
description: Prove or disprove a mathematical statement in Lean 4 with Mathlib, and say plainly what was proved.
argument-hint: "[statement to prove]"
metadata:
  work: team
---
Prove the statement in Lean 4 with Mathlib, or disprove it. Use the Lean tools you have: the lean_ tools
(lean_run_code, lean_diagnostic_messages, lean_multi_attempt, lean_local_search, lean_verify), another Lean server's,
or `lake env lean FILE` with bash in a Mathlib project. Keep the files in the work folder named below.

1. Formalize. Write the statement as one theorem in Statement.lean (`import Mathlib`, then
`theorem NAME : STATEMENT := by sorry`) and check that it compiles. Use current Mathlib syntax
(`∑ i ∈ Finset.range n, f i`, not `∑ i in`) and look names up rather than guessing them. Make sure it says what the
user means and is not vacuous: no hypotheses that cannot all hold, no ℕ subtraction or division where the user meant
real numbers. An `example` that instantiates it shows both.
2. Confirm. Show the user the statement in plain words next to the Lean, and ask once (ask_user) whether it is what
they mean. Skip the question when they gave the Lean themselves, said not to ask, or nobody can answer: then decide
yourself, and start your final answer with "What I proved:". From here on never change Statement.lean; if it turns out
to be wrong, stop and say so.
3. Explore. Try small cases first, with Python through bash (sympy, numpy, z3) if it is there. If the statement looks
false, look for a counterexample and prove the negation instead: `theorem NAME_false : ¬ (STATEMENT)`.
4. Prove, one step at a time. Write the proof to Attempt.lean: helper lemmas, then the theorem with the same name and
the statement exactly as in Statement.lean. Fix the first error before anything else. Try automation first (simp,
omega, linarith, nlinarith, positivity, norm_num, decide, aesop, exact?); then split the proof into lemmas, each with a
sorry, and fill the hardest one first, since if it fails the rest was wasted. Try several tactics at a sorry at once.
Write each dead end and why it failed in notes.md, and read it before choosing a new approach, so you do not repeat
one. Never "prove" an infinite claim by checking finitely many cases, and do not stop after one or two tries.
5. Check it. It is proved only when all of Attempt.lean compiles, nothing in it uses sorry, the theorem's statement is
exactly the one in Statement.lean, and `#print axioms NAME` shows only propext, Quot.sound and Classical.choice
(sorry, native_decide and an axiom of its own each add another). Show the user Lean's own output for this.
6. Tell the user what was proved or disproved, the proof, and its idea in a few sentences. /proof-paper writes a paper
about it.

To carry on with earlier work the user names, read its folder's Statement.lean, Attempt.lean and notes.md (a project
from before keeps Challenge.lean and ledger.jsonl instead) and go on from there; `/jobs` lists them under Work.

## Setup

The lean_ tools need Lean and Mathlib: lean_setup with no action reports what is installed. If something is missing,
look for what the user already has (an elan install, a Mathlib project of theirs), tell them what is missing and how
big it is (Mathlib: about 5 GB to download, 7.6 GB on disk), and ask where to put it. Never choose a folder for them.
Then call lean_setup with that folder: action use for a Mathlib project they already have, install to install there.
Without the lean_ tools, do the same with elan and lake through bash.

Python with sympy, numpy, scipy, mpmath and z3 helps with step 3, and is optional. If it is not there, ask before
installing it, and where.

## As a team

This is a theorem to prove in Lean 4 with Mathlib. First formalize it yourself and confirm it with the user, as in
steps 1 and 2, so Statement.lean is in the work folder. Then start the team: bla runs it in that work folder, so every
unit works there, on the same Statement.lean, which no unit changes.

Start with one unit: the most direct strategy, writing its whole proof to its own file, Attempt-UNIT.lean, checked by a
vote. A reviewer compiles that file with Lean and accepts it only if it compiles, uses no sorry, proves exactly the
statement in Statement.lean, and depends only on the standard axioms. Most statements fall to that one unit. Only when
it gives up, add two or three units at once in one race group, each a different strategy (automation and library
search; induction; an explicit construction; a counterexample hunt), each with its own Attempt-UNIT.lean: the first one
accepted wins. A unit that finds the statement false proves `theorem NAME_false : ¬ (STATEMENT)` instead. When a
strategy gives up, read why before splitting it. Finish with what was proved, the proof's idea in plain words, and the
offer of /proof-paper.
