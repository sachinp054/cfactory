# CFactory

**Draw the work. CFactory staffs it, runs it and asks you when it matters.**

```mermaid
flowchart LR
    Plan --> Build --> Review -->|pass| Deliver
    Review -->|changes needed| Build
```

Each box is a step an AI does, each arrow says when to move on. If one AI tool runs out of credit or
fails, the next takes over, down to a model on your own Mac.

## Start

macOS only. You need Rust (1.89 or later, 1.97 for the canvas), Node, Git and Claude Code (and `jq` for the
autopilot).

```sh
cargo build --release -p cfactory
ln -s "$PWD/target/release/cfactory" ~/.local/bin/cfactory
ln -s "$PWD/skills/cfactory" ~/.claude/skills/cfactory
(cd ui/canvas && npm install && npm run tauri build -- --no-bundle)
```

Then, in your project's folder, run `cfactory`. To start from a ready-made workflow (plan, build, review, ship):

```sh
mkdir -p workflows && cp -R examples/review-loop workflows/
```

and order it with `/order review-loop what you want`.

## Use

1. `/canvas` to draw a workflow and save it.
2. `/order NAME what you want` to put it to work.
3. Open the order to watch each step, in plain words.

| Command               | Does                              |
| --------------------- | --------------------------------- |
| `/home` `/help`       | what needs you, and every command |
| `/projects` `/orders` | what is running and delivered     |
| `/workflows` `/tools` | what the factory can do           |
| `/quality`            | whether it is getting better      |
| `/resume` `/stop`     | carry on or halt an order         |
| `/keep` `/switch`     | a slow model goes on, or makes way |
| `/answer` `/delete`   | approve a step, remove an order   |
| `/autopilot on`       | a Claude session minds the orders |

From a script or another folder: `cfactory --project app "/order NAME what you want"`.

## On the canvas

- Double-click to add a step. Click one step, then another, to join them. Cmd+S saves.
- **Show prompt** shows exactly what the agents are told.
- A **dotted** arrow (select one, press D) writes to or reads from a file:
  - a `Lessons` box remembers what went wrong, for every later order;
  - a `Tasks` box splits a plan into small tasks, done one at a time.

## Settings

| File                   | Holds                               |
| ---------------------- | ----------------------------------- |
| `config/models.json`   | AI tools, models and fallback order |
| `config/commands.json` | screen commands                     |
| `config/commands.sh`   | all shell                           |
| `prompts/`             | what agents are told                |
| `workflows/`           | your workflows, never committed     |

## Safety

> [!WARNING]
> Agents run code on your Mac, as you. The list of allowed commands (`config/allow.json`, and per project
> `~/.cfactory/allow.json`) prevents accidents; it is **not a security boundary**. An agent that can edit files and
> run `npm test` or `cargo test` can run anything it writes. Only give CFactory projects and orders you trust.

- Codex and agy run commands inside their own sandboxes and cannot write in `.git`; their commits are made for
  them, with git hooks off. A test that needs a local port or a browser is blocked there. Codex then asks to run
  it outside, which its own automatic reviewer decides; agy cannot. What stays blocked is reported as blocked,
  not as failed, and the factory runs each task's check itself.
- The autopilot's Claude Code asks you before it acts in your name. That stops mistakes, not a determined agent.
- Before an order touches a git project, its files (ignored ones apart) are saved as `refs/cfactory/ORDER`.
  See what changed with `git diff refs/cfactory/ORDER`, and bring a file back with
  `git restore --source=refs/cfactory/ORDER -- FILE`.

## Phone

```sh
(cd ui/mobile && npm install && npm run build)
cargo build --release -p cfactory -p cfactory-mobile
./target/release/cfactory-mobile
```

With Tailscale on both devices, run
`/Applications/Tailscale.app/Contents/MacOS/Tailscale serve --bg 8787` on the Mac, open the address on your
phone and type the code shown. Never expose it to the public internet.

## Tools

Image, video, voice and transcription run on your Mac. They are optional.

<details>
<summary>Set them up</summary>

Programs and models go in each tool's folder; only its `tool.json` is committed.

```sh
# image and video
ln -s ~/ltx-video/ltx-2-mlx tools/video/ltx-2-mlx
ln -s ~/ltx-video/model tools/video/model
ln -s ~/ltx-video/image-model tools/image/model
hf download black-forest-labs/FLUX.2-klein-4B --exclude flux-2-klein-4b.safetensors --local-dir tools/image/model-klein

# transcribe
hf download mlx-community/whisper-large-v3-turbo --local-dir tools/transcribe/model
hf download openai/whisper-large-v3-turbo --exclude "*.safetensors" "*.bin" "*.msgpack" "*.h5" "config.json" "README.md" --local-dir tools/transcribe/model

# voice
uv venv tools/voice/.venv
uv pip install --python tools/voice/.venv/bin/python --prerelease=allow mlx-audio
hf download mlx-community/Qwen3-TTS-12Hz-1.7B-Base-bf16 --local-dir tools/voice/model-bf16
```

For your own voice, record yourself as `tools/voice/sample.m4a` and put the exact words in
`tools/voice/sample.txt`.

</details>

## Develop

```sh
cargo test
(cd ui/canvas && npm test)
cargo fmt --all && npx prettier@3 --write .
```

Rules for changes are in [AGENTS.md](AGENTS.md). [MIT](LICENSE).
