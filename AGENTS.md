# Rules for changing CFactory

- **Zero code (hard rule):** use definitions, prompts, contracts and settings. Write code only when nothing else can do the job.
- Before changing code, remove what is unused or being replaced.
- Never push unless the owner explicitly says to. Changes reach `main` only through a pull request.
- No backup is needed for work already on GitHub. Copy unpushed work to `~/work/archives/` before very large changes.
- Run targeted tests. Run long tests only when truly necessary.
- Test business logic and high-value behaviour. No filler tests.
- TSX and Rust only. No Python.
- All shell goes in `config/commands.sh`, one function each. No other `.sh` files and no shell written inside JSON:
  `commands.json`, `models.json` and `tool.json` name the function to call.
- A commit that adds code says why a definition, prompt, query or setting could not do the job.
- Keep checking the commands on this machine for redundant or duplicate ones, and propose removing them. Never remove one without the owner's yes.
- **The factory never stops:** any step, at any time, moves to the next AI tool when one cannot work, and the model on
  this Mac is last in every list. Waiting is for approvals the owner asked for, not for credit.
