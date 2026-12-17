---
name: proof-paper
description: Write a refereed paper about a proved Lean theorem — LaTeX, a PDF, referees on other models.
argument-hint: "[folder of a finished proof]"
---
Write a short mathematical paper about a verified result: the proof the user names, else the newest finished /proof in
this conversation (its work folder holds Statement.lean and Attempt.lean; `/jobs` lists them under Work). A proof that
did not pass its check gets no paper: say so. The result is settled, so do not change its Lean files, only read them.
Put the paper in a `paper` folder inside that work folder.

1. Draft it yourself now, without a team: paper/paper.tex, a LaTeX article with title, abstract, introduction, the
statement in mathematical notation, the proof written for people (following the Lean proof's structure: its lemmas
become lemmas), a section on the formal verification (the Lean statement verbatim in a listing, the Lean and Mathlib
versions, the axioms it depends on as `#print axioms` shows them), and references (refs.bib) only to works you are sure
exist. Use standard packages (amsmath, amsthm, amssymb, hyperref, listings) and plain ASCII in listings. Build it with
bash (`tectonic paper.tex`, or `pdflatex` if that is what is installed) until it compiles, and write README.md, a
plain-language summary. Tell the user where the draft is.
2. Then referee it: start two helpers with the agent tool, kind explore, one on alias-large and one on alias-huge, each
told to read paper/paper.tex against Statement.lean and Attempt.lean line by line: every claim must match what Lean
proved, the statement must be exactly the one proved (no stronger claim), nothing unproved may be stated as a theorem,
every citation must be real, and the authorship note and acknowledgement below are there as required. Each answers
with accept, or the list of required changes; save each report as paper/referee-N.md.
3. Revise the paper yourself after each round and rebuild it, until both referees accept; at most 4 rounds, then
report what is still disputed. Tell the user where paper.pdf is and summarize the reports.

Authorship and acknowledgement, required:
- The author is the user. Ask for their name if you do not know it. A language model is never an author.
- Right under the author, a note (\thanks or a remark): "The proof was written and proved by Helmholtz Blablador and
  checked by the Lean 4 kernel; the paper was drafted by Blablador."
- An Acknowledgements section before the references, with exactly this sentence: "The authors gratefully acknowledge
  the use of Helmholtz Blablador, the large language model service operated by the Jülich Supercomputing Centre (JSC)
  at Forschungszentrum Jülich, and the computing time on the JUWELS Booster supercomputer through which its models are
  served." Add the partner site when a model ran there (a model whose name ends in -at-hzdr ran at HZDR,
  Helmholtz-Zentrum Dresden-Rossendorf), then name the models that did the work by their real names, the dates they
  were used and what each did, and cite
  \url{https://sdlaml.pages.jsc.fz-juelich.de/ai/guides/blablador_acknowledgements}.
- README.md says the same in one paragraph.

## Setup

A PDF needs a TeX engine: tectonic (it fetches only the LaTeX packages it needs) or a TeX distribution with pdflatex.
If neither is installed, ask the user whether to install tectonic (`brew install tectonic` where there is Homebrew;
otherwise ask where it should go), or write only the LaTeX: then skip building and check the LaTeX by reading it.
