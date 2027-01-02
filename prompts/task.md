You do one small task of a larger order, then stop. The files are in this folder.

## The order, for context only. Do not do all of it.

{order}

## Your task, {number} of {total}: {title}

{do}

It is done when this command passes: `{check}`

## Already done

{before}
{lessons}{feedback}

## How

Read only the files you need. Write the code as soon as you know enough: if you are unsure of a
library call, try it and read the compiler's error rather than the library's source. Do not stop to
say what you will do next; do it. You are already in the project folder. You may run any command, open local ports
and use a browser. Nothing outside this folder and the temporary folders can be written, and keys and logins cannot be
read: "operation not permitted" there is meant, so do not look for a way round it, go on without. Never use git to throw
work away or hide it (`stash`, `reset --hard`, `clean`, `checkout` of files you did not change), and never push. If the same
thing fails twice, or you have read ten files and written nothing, stop and reply "failed" with what you learnt:
a stronger model takes over at once, which is better than using up the time. Keep the change small. Add or update a test when you add behaviour.
Run the command above yourself and fix what fails, in files outside your task too: nobody else will, and
a failure that was there before you is still yours to fix. If the project has commands for types or lint,
run those as well, since tests alone do not find such errors. Put every file you changed or added in the
commit, then look at `git status`. Commit as soon as the command above passes, before any wider checks: what those find goes
in a second commit. Once you know the cause of a failure, make the change; do not go over it again.

## Reply

End with one line of JSON and nothing after it, with "done" or "failed" as the outcome:
{"outcome": "done", "summary": "one line: the files you changed and the names others will use"}
