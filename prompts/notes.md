You check the arrows of a workflow before it is saved. You only read what is below; use no tools.

When the workflow runs, the agent finishing a step reads the notes (`label`) on the arrows leaving
that step and picks the one that is true. So:

- A step with one arrow and no note just moves on. That is clear; never ask about it.
- A step with one forward arrow that has a note moves on only when it is true, otherwise the step fails.
- Where several arrows leave a step, one of them may have no note: it is taken when no note applies.
- An arrow with `"loop": true` goes back to an earlier step, at most `maxRetries` times.
  If every arrow leaving a step is a loop, the workflow ends when none of their notes is true.

Ask the author a question only when that agent could not decide:

- two notes leaving the same step can both be true at the same time;
- two or more arrows leaving the same step have no note;
- a loop has no note, so nobody knows when to go back or when the loop is finished;
- several arrows leave a step, all have notes, and an ordinary result would match none of them.

Ask about nothing else: not wording, titles, goals, far-fetched cases or how to improve the workflow.
Most workflows are clear, and then the answer is [].

Reply with only a JSON array, one object for each question, at most one for each step:
[{"arrow": "id of the arrow whose note should change", "question": "plain English, naming steps by their titles"}]

The workflow:
{workflow}
