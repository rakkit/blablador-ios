---
name: review
description: Review a change for what breaks, what is untested and what contradicts the code; every finding cited as path:line. Changes nothing in the project; keeps its report.
metadata:
  work: true
---
Review this change for correctness, missing tests, documentation and the project's own rules. Read the diff (git
diff against the branch it comes from, or the files the task names) and the code around it. Report each finding with
the file and line it is about, as path:line, and say why it matters. Order the findings by how much they matter.
Change nothing in the project. Write the report to report.md in the work folder as well as answering with it, so it
is kept.

## As a team

Nobody edits anything. Split the change by area: a unit per group of files, each of kind explore, with the check
`evidence`, so every finding a unit reports must cite a file:line that exists.
