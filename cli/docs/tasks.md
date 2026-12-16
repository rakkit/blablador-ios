# Specialized tasks

[Back to bla](../README.md)

[Proofs in Lean](#proofs-in-lean) · [Security audits](#security-audits)

## Proofs in Lean

`/proof STATEMENT` proves a theorem in Lean 4 with Mathlib (or disproves it), after NousResearch's
[proof-finder](https://github.com/NousResearch/proof-finder) for Hermes, rewritten in Rust as a bla plugin.

```text
/proof the sum of the first n odd numbers is n²
/proof theorem foo (a b : ℝ) (h : 0 < a) : a / (a + b^2 + 1) < 1
/swarm recipe proof STATEMENT   # several provers and a verifier on one board
/proof paper SLUG         # a refereed LaTeX paper about a settled project (add `tex` for the source only)
/proof list               # projects and their verdicts
/proof continue SLUG      # back to one
/proof status             # what is installed, and the setup's progress
```

**Nothing is installed until you ask.** The first `/proof` lists what is missing and how this machine would get
it, and `/proof setup` installs it in the background (`/proof status` shows how far it is):

| What | How |
|---|---|
| Lean 4 (elan, lean, lake) | `brew install elan-init` when Homebrew is there, otherwise elan's own installer (`elan-init.sh`, `elan-init.ps1` on Windows) into `~/.elan` |
| Mathlib, prebuilt | `lake +leanprover-community/mathlib4:lean-toolchain new base math` in `~/.bla/proof`, then `lake exe cache get`, so nothing is compiled. Measured at **7.6 GB** in `~/.bla/proof/base`, plus about 3 GB of Lean toolchain in `~/.elan`: keep 12 GB free |
| Python for `math_python` (optional) | a virtual environment in `~/.bla/proof/venv` (about 340 MB) with sympy, numpy, scipy, mpmath and z3-solver, made with `uv` when you already have it, otherwise `python3 -m venv` and pip. Setting up Lean does not install a Python package manager for you |

The log is `~/.bla/proof/setup.log`; setup ends with a first `import Mathlib` check. `BLA_PROOF_HOME` moves the
whole folder, and **`BLA_PROOF_BASE` points at a Mathlib project you already have** instead of bla building a
second one — Lean has no system-wide library install, so a project has to exist somewhere, but there is no
reason it has to be bla's. A project of yours is only ever read: bla compiles in it and never creates, fills or
deletes it, so you build it with `lake exe cache get` yourself and `/proof status` says which project is in use. To remove it all: `rm -rf ~/.bla/proof` (and `elan self uninstall` or `brew uninstall elan-init`).

How a proof goes (the prompt `/proof` sends walks the model through it):

1. **Formalize**: the model writes the statement in Lean, compiles it with `lean_check`, looks Mathlib up with
   `lean_search`, checks the statement isn't vacuous, and shows it to you next to your words. When you agree,
   `proof_start` **locks** it: `~/.bla/proof/projects/<slug>/Challenge.lean` and its SHA-256.
2. **Explore**: `math_python` tries small cases and hunts counterexamples (sympy, numpy, scipy, mpmath, z3). On
   macOS it runs under `sandbox-exec` with no network and writes only its own temporary folder; on Linux under
   bubblewrap when installed (`apt install bubblewrap`); elsewhere it asks before each run.
3. **Prove**: automation first, then lemmas with `sorry` filled one by one. Every dead end goes into the
   project's ledger (`proof_record_attempt`, `ledger.jsonl`), which `proof_status` shows so no approach is
   tried twice.
4. **Settle**: only `proof_verify` can say *proved* (or *disproved*, for `NAME_false : ¬ (STATEMENT)`). It
   compiles the locked header, the proof in a section of its own, then `example : STATEMENT := NAME` — the
   locked statement checked by the kernel against the proved theorem — and `#print axioms NAME`. It refuses
   any `sorry`, axioms beyond propext, Quot.sound and Classical.choice (so `native_decide` doesn't pass), and
   proofs that declare axioms, notation, macros, syntax, `unsafe` or `implemented_by`. The accepted file is
   saved as `Proof.lean` or `Disproof.lean`.

**Hard problems on the swarm.** proof-finder runs Kanban rounds; here the `proof`
[recipe](plugins.md#teams-written-down) does it: `/swarm recipe proof STATEMENT` raises two provers on
deliberately different strategies (automation and library search; induction or a construction), a reviewer on
alias-large that gates both and runs `proof_verify`, and a writer that may not edit anything. The chat locks the
statement itself first, so every prover works on the same claim. Proved lemmas go on the board for the others;
dead ends go in the ledger. The team is checked before anything starts, so a reviewer that guards nobody is
refused rather than quietly guarding nothing. `/proof swarm` says the same thing, since the roster lives in the
recipe rather than in two places.

**A paper afterwards.** Once a project is settled, the model offers `/proof paper SLUG` (proof-finder's Phase C).
The chat's own model drafts it first, without waiting for a team — `paper/paper.tex` and a plain `README.md` with
`proof_paper_write`, typeset with `proof_paper_build` — so a draft is there in minutes. Then a swarm of two
referees on other models reads it line by line against `Challenge.lean` and
`Proof.lean` — the statement exactly the locked one, nothing unproved stated as a theorem, citations real — each
writing `referee.md`, until both accept (at most four rounds). The paper is yours: the author is the name the Blablador Token Generator has for your key (the one the apps greet
you with; `/proof author` shows it, `BLA_AUTHOR_NAME` changes it), with a note under it that the proof was written
and proved by Blablador and checked by Lean, and an Acknowledgements section with the wording Blablador asks for
([Acknowledging Blablador](https://sdlaml.pages.jsc.fz-juelich.de/ai/guides/blablador_acknowledgements)): JSC, the
JUWELS Booster, HZDR when a model ran there, and each model by its real name with the dates it worked. The referees
check that too. The PDF needs a TeX engine: `pdflatex` when one is
installed, else `/proof setup paper` installs tectonic (`brew install tectonic` or its installer; on Windows,
install tectonic or MiKTeX yourself), and `/proof paper SLUG tex` writes only the LaTeX.

What it still doesn't have from proof-finder: a warm language server and the second kernel (`lake comparator`).
Lean's own kernel is the judge.

**In the apps.** The Mac app and the Windows/Linux app run the same thing through the `bla` that comes with them:
`/proof …` in the message box (or + → Prove a theorem…, or the new-chat idea) opens a chat answered by bla, and
every later message in it goes to the same bla session, so confirming the statement or asking for the paper are
just replies.

The [in-app Python runtime](../../docs/architecture/integrations.md#documents-and-python) can explore a problem numerically. Lean verification runs through the `bla` proof plugin.

## Security audits

`bla audit` reviews a codebase for vulnerabilities with several Blablador models at once, and they check each
other: a finding only counts when two models of other families confirm it from the code (or a judge decides
when they split). It only reads; it never changes a file or runs the project.

```sh
bla audit                          # this folder
bla audit ~/src/service --out audit.md   # also write audit.md and audit.sarif here
bla audit --focus injection,files  # only some lenses (injection, access, secrets, files, memory, supply)
bla audit --all                    # every other chat model hunts too
bla audit --roster                 # the models, which are online, how each has done so far
bla audit --resume 20261201-140708-1a2b   # carry on after Ctrl-C
```

The report ends with **Fix it all**: one prompt to paste into bla (or the Mac app's agent mode) that fixes every finding, with a plan one of
the models wrote from the code (shared causes fixed once, in an order that breaks nothing); it is also saved as
`fix-prompt.md`. What each model answered is kept but hidden; `-t` prints it. Starting an audit while another is
running shows that one instead (`bla audit --attach` does just that), and `bla audit --stop` stops it, wherever it
was started.

semgrep, gitleaks and osv-scanner are used for leads when installed (`--no-scanners` skips them). Reports, state
and each model job's transcript are in `~/.bla/audits/<id>/`. In a chat, `/audit` starts one in the background:
its steps appear in the chat as they happen, each model's answer as a folded block (click to show), and `/audit`
while one runs follows it; `/audit stop` and `/audit resume` work from the chat too. Language models miss things and invent things, so
check each finding before acting on it.
