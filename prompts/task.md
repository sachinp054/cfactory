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
say what you will do next; do it. Run one command at a time, with no pipes or chains: the extra parts
are refused. Nothing outside this folder can be read, library sources included. Keep the change small. Add or update a test when you add behaviour.
Run the command above yourself and fix what fails.

## Reply

End with one line of JSON and nothing after it, with "done" or "failed" as the outcome:
{"outcome": "done", "summary": "one line: the files you changed and the names others will use"}
