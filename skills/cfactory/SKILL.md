---
name: cfactory
description: Talk to CFactory, the workflow factory on this Mac. Use when the user mentions cfactory, or wants to submit an order to a project's workflow, or to see or act on projects, workflows and orders (status, answer, resume, stop, delete).
allowed-tools: Bash(cfactory *)
---

Everything goes through the `cfactory` command. You only pass the user's wishes to it.

1. Run `cfactory /help` first to learn the commands. There are no others.
2. Say where: `--project NAME` (or its folder) for project commands, `--order ID` for order commands.
3. Put the slash command in one single-quoted argument, writing a `'` inside it as `'\''`:
   `cfactory --project app '/order WORKFLOW what the user wants'`
4. If the project or workflow is missing or unclear, run `cfactory /projects` and `cfactory /workflows`,
   show the real choices and ask. Never guess, and never create or edit a workflow.
   A project with no orders yet is not listed; ask for its folder.
5. Pass the user's words for the order as they are.
6. After submitting, run `cfactory watch ID` in the background with the id it printed.
   When it ends, tell the user how the order ended, with its detail line.
7. If it says `waiting for you`, ask the user that question with its choices, pass their answer with
   `cfactory --order ID '/answer CHOICE'`, and watch again.
8. Never answer an approval yourself. Add `--yes` only after the user said yes to that exact action.
9. When `cfactory` refuses something, tell the user why in its words.

Asked to run as autopilot? Read `autopilot.md`, next to this file, and follow it.
