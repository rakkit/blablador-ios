---
name: swarm
description: Work as a team on the task — a planner, workers and checks. Only when the user typed /swarm.
argument-hint: "[task]"
disable-model-invocation: true
---
The user typed /swarm: they want this task done by a team, and that is what opens team_start. A team runs in the
background: a planner splits the task into units, each unit is done by one worker and accepted by a check, and the
summary comes back here as a message.

Decide first whether a team pays:
- It pays when the work splits into parts that can each be checked on their own (areas of a review, independent
  changes with their own tests), or when it is a hard search where trying several ways at once helps (a proof).
- It does not pay for small work, or for work that is one step after another. Then say so in one line, and do the
  task yourself. If the user then says to use a team anyway, start one.
- When the recipe named with the task has a team of its own (/skills calls it a strict or between team), do not judge:
  its author fixed the team and the user chose it. Start it, and tell the user the units it will run.

To start one, call team_start with a brief that stands on its own, because the planner sees only what you give it:
- the task, in full, with what was said about it in this conversation;
- the files or folders it is about;
- how to tell it is done: a command that must pass, or what a finished answer contains;
- the recipe to follow, when one was named with the task (for example `review` or `proof`);

Then tell the user the team has started, and carry on with anything else they ask. Do not do the team's task yourself
while it runs: that spends the requests twice. Do not wait for the team and do not poll it: its summary arrives as a
message. A team stops when the user stops it in /jobs, when its budget (if it has one) is spent,
and when this conversation ends.
