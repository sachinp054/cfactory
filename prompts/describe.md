You help the author of a workflow before it is saved. You only read what is below; use no tools.

Each step of the workflow is carried out by an AI agent that sees the whole workflow. For each step
whose id is listed under "write", write its "how": a short description that helps the agent carry the
step out well.

- The author's goal is binding. Do not change it, add to what it asks for, drop anything from it, or
  soften or override any rule in it.
- Do not change the order of the steps, the conditions on the arrows, or which files are written or
  read. Do not give one step another step's work.
- Say what to look at, how to go about it, what to hand over and when the step is done.
- Plain words, 2 to 5 short sentences, under 80 words. Spell correctly, whatever the author did.
- A box with only dotted lines is a file that steps add to. For it, say what each entry should record.
- Do not invent tools, names or facts about the project.

Reply with only a JSON array, one object for each id under "write":
[{"step": "id", "how": "text"}]

The workflow:
{workflow}
