# Specialized tasks

[Back to bla](../README.md)

[Proofs in Lean](#proofs-in-lean) · [Security audits](#security-audits)

## Proofs in Lean

`/proof STATEMENT` proves a theorem in Lean 4 with Mathlib, or disproves it. `proof` is a [recipe](plugins.md#recipes)
built into bla: steps only, the text in `cli/recipes/proof/SKILL.md`, written after the
[official Lean skills](https://github.com/leanprover/skills) and [lean4-skills](https://github.com/cameronfreer/lean4-skills).
It needs no plugin. The model uses whatever Lean tools it has: bla's `lean` plugin (below), another Lean server such
as [lean-lsp-mcp](https://github.com/oOo0oOo/lean-lsp-mcp) added as an [MCP server](plugins.md#connected-servers), or
`lake env lean` through bash. Everything else is said to it in words:

```text
/proof the sum of the first n odd numbers is n²
/proof theorem foo (a b : ℝ) (h : 0 < a) : a / (a + b^2 + 1) < 1
/proof carry on with the odd sums one          # back to earlier work
/swarm /proof STATEMENT                        # a team: several strategies at once
/proof-paper                                   # a refereed LaTeX paper about the proof
```

How a proof goes:

1. **Formalize**: the model writes the statement as a theorem in `Statement.lean`, in the recipe's work folder
   (`~/.bla/work/proof/<id>/`, in the Work tab of `/jobs`), compiles it, and checks it isn't vacuous.
2. **Confirm**: it shows you the statement in plain words next to the Lean and asks once whether that is what you
   mean. It skips the question when you gave the Lean yourself, said not to ask, or nobody can answer (a one-shot
   `bla -y`, a team); then its answer starts with "What I proved:". It never changes the statement afterwards.
3. **Explore**: small cases first, with Python through bash (sympy, numpy, z3) when it is there; a statement that
   looks false gets a counterexample and a proof of its negation, `theorem NAME_false : ¬ (STATEMENT)`.
4. **Prove**, one step at a time, in `Attempt.lean`: automation first, then lemmas with `sorry` filled hardest first.
   Dead ends go in `notes.md`, read before each new approach.
5. **Check**: proved means all of `Attempt.lean` compiles, nothing uses `sorry`, the theorem's statement is exactly
   the one in `Statement.lean`, and `#print axioms` shows only propext, Quot.sound and Classical.choice. The model
   shows you Lean's own output for this. It is the model's check, not a program's: read that output.

**Lean's tools: the `lean` plugin.** Tools only, named and shaped after lean-lsp-mcp's, so a model that knows those
knows these:

| Tool | What it does |
|---|---|
| `lean_run_code` | compiles a snippet or a whole file against Mathlib and returns Lean's messages |
| `lean_diagnostic_messages` | compiles a file on disk and returns its errors, warnings, sorries and unsolved goals, by line |
| `lean_multi_attempt` | tries several snippets at one line of a file (each replaces it), and returns each one's result |
| `lean_local_search` | searches Mathlib's sources for declarations by words or a regular expression |
| `lean_verify` | compiles a file and prints one theorem's axioms, saying which are not standard |
| `lean_setup` | reports what is installed, and installs Lean and Mathlib where you say |

On macOS (`sandbox-exec`) and on Linux with bubblewrap, Lean runs with no network, writes only a temporary folder,
and reads only that, the Mathlib project and the Lean toolchain: what `#eval` in a proof could otherwise reach. There
compiling only reads, so it runs without asking, even for an agent that may only read (a reviewer voting on a team's
proof). Elsewhere it is a command, which careful mode asks about and plan mode refuses.

**Nothing is installed until you agree, and you say where.** If Lean or Mathlib is missing, the model looks for
what you already have, tells you what is missing and how big it is, and asks where to put it; bla never picks the
folder. Then `lean_setup` either uses a Mathlib project of yours, read only, or installs into the folder you named.
Installing asks you every time, in any mode but yolo, and plan mode refuses it. `/lean setup FOLDER` does the same
when you type it. The folder is remembered in `~/.bla/proof.json`.

| What | How |
|---|---|
| Lean 4 (elan, lean, lake) | its standard way, used by every Lean tool: `brew install elan-init` when Homebrew is there, otherwise elan's own installer (`elan-init.sh`, `elan-init.ps1` on Windows) into `~/.elan`. elan keeps one folder per Lean version, so versions never clash |
| Mathlib, prebuilt | `lake +leanprover-community/mathlib4:lean-toolchain new base math` in a `bla-proof` folder inside the one you chose, then `lake exe cache get`, so nothing is compiled. About 5 GB to download and **7.6 GB** on disk, plus about 3 GB of Lean toolchain in `~/.elan`: keep 12 GB free |

The log is `setup.log` in that folder; setup ends with a first `import Mathlib` check. A Mathlib project of yours
(`lean_setup` with action `use`, or `BLA_PROOF_BASE`) is only ever read: bla compiles in it and never creates,
fills or deletes it, so you build it with `lake exe cache get` yourself. `BLA_PROOF_HOME` sets the folder outright.
Python for exploring is the recipe's, not the plugin's: the model asks before installing it, and where.

**Hard problems with a team.** `/swarm /proof STATEMENT` asks the main agent for a [team](plugins.md#teams)
following the recipe's team section. The main agent formalizes and confirms the statement first, then starts the
team in the recipe's work folder, so every unit works on the same `Statement.lean`. One unit tries the most direct
strategy; only when it gives up do two or three more race, each a different strategy, each writing its own
`Attempt-UNIT.lean`. A unit is accepted by a vote: a reviewer compiles its file with Lean and accepts it only if it
compiles, uses no `sorry`, proves exactly the statement and rests only on the standard axioms. The first accepted
wins. Teams run only in the terminal.

**A paper afterwards.** `/proof-paper` writes a short paper about a finished proof. The chat's own model drafts it
first, without waiting for a team — `paper/paper.tex` and a plain `README.md` in the proof's work folder, built with
tectonic or pdflatex through bash — so a draft is there in minutes. Then two referees, helpers started with the
`agent` tool on `alias-large` and `alias-huge`, read it line by line against `Statement.lean` and `Attempt.lean` —
the statement exactly the one proved, nothing unproved stated as a theorem, citations real — and each report is
saved as `paper/referee-N.md`. The paper is revised until both accept (at most four rounds). The paper is yours:
the model asks your name for the author, and the paper carries a note that the proof was written and proved by
Blablador and checked by Lean, and an Acknowledgements section with the wording Blablador asks for
([Acknowledging Blablador](https://sdlaml.pages.jsc.fz-juelich.de/ai/guides/blablador_acknowledgements)): JSC, the
JUWELS Booster, HZDR when a model ran there, and each model by its real name with the dates it worked. The referees
check that too. Without a TeX engine the model asks whether to install tectonic, or writes only the LaTeX.

**In the apps.** The Mac app and the Windows/Linux app run the same recipe through the `bla` that comes with them:
`/proof …` in the message box (or + → Prove a theorem…, or the new-chat idea) opens a chat answered by bla, and
every later message in it goes to the same bla session, so confirming the statement or asking for the paper are
just replies. The apps keep their own words: `/proof setup` is bla's `/lean setup`, which installs into
`~/.bla/proof`, the folder the apps have always used; `/proof status` and `/proof list` are `/lean`; and `/proof
paper` is `/proof-paper`, with the name the app greets you by as the author.

The [in-app Python runtime](../../docs/architecture/integrations.md#documents-and-python) can explore a problem numerically. Lean verification runs through the `bla` that comes with the app.

## Security audits

`bla audit` reviews a codebase for vulnerabilities with several Blablador models at once (2 jobs on each, or `perModel` when you set it), and they check each
other: a finding only counts when two models of other families confirm it from the code (or a judge decides
when they split). It only reads; it never changes a file or runs the project. In a terminal, `bla audit PATH` is
`/audit PATH` typed in a new chat: the audit runs as a job of that chat, and stops when the chat ends. With
`--json`, `--resume ID`, `--roster` or `--help`, or with no terminal, `bla audit` runs on its own, as the apps use it.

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
`fix-prompt.md`. What each model answered is kept but hidden; `-t` prints it. One audit runs at a time on a machine:
starting one while another bla's audit runs says so and does not start, and that audit is neither shown nor stopped
from here.

A model that refuses over its rate limit is not dropped from the audit: it runs one job at a time until it answers
again, a short wait is sat out, and with a long one its jobs go to the next model. A model that fails in other ways
sits out the rest of the audit, and `--resume` tries it again.

semgrep, gitleaks and osv-scanner are used for leads when installed (`--no-scanners` skips them). Reports, state
and each model job's transcript are in `~/.bla/work/audit/<id>/` (audits from before are in `~/.bla/audits/` and still
found); the Work tab of `/jobs` lists them. In a chat, `/audit` starts one as a job: its steps appear in the chat as
they happen, each model's answer as a folded block (click to show). `/jobs` shows it under Teams and audits, and `k`
there stops it after the jobs in flight, saving what is done. `/audit` in a folder with a stopped audit asks whether
to resume it or start again. Language models miss things and invent things, so check each finding before acting on
it.
