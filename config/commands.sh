#!/bin/sh
# All of CFactory's shell: sh commands.sh NAME ARGUMENTS
# The names come from commands.json (screen commands), models.json (AI tools) and tools/*/tool.json.
factory=$(cd "$(dirname "$0")/.." && pwd)
name=CFactory # the autopilot session

# ---- Screen commands ----

# "id pid" of each running autopilot session.
sessions() {
  claude agents --json 2>/dev/null |
    jq -r --arg name "$name" '.[] | select(.kind == "background" and .name == $name) | "\(.id) \(.pid)"'
}

below() {
  for child in $(pgrep -P "$1"); do
    echo "$child"
    # In a subshell, so that the loop keeps its own child.
    (below "$child")
  done
}

# /canvas: CFACTORY. Opens the canvas built beside the cfactory program.
cmd_canvas() {
  app="$(dirname "$(realpath "$1")")/canvas"
  [ "$PWD" != "$HOME" ] || { echo "cfactory: start cfactory in your project's folder first"; exit 2; }
  [ -x "$app" ] || { echo "cfactory: the canvas is not built yet; see Setup in the README"; exit 2; }
  echo "Opening the canvas for $(basename "$PWD")"
  CFACTORY_PROJECT="$PWD" exec "$app"
}

# /delete: CFACTORY ORDER. Moves the order to the trash, then lets the queue go on.
cmd_delete() {
  mkdir -p .cfactory/trash && mv ".cfactory/orders/$2" .cfactory/trash/ && "$1" work
}

# checkpoint ORDER: the project as it was before the order, kept as refs/cfactory/ORDER. It leaves
# your index, branch and files alone. The engine calls it as an order starts.
cmd_checkpoint() {
  git rev-parse --git-dir >/dev/null 2>&1 || return 1
  index=$(mktemp -u) || return 1
  (
    export GIT_INDEX_FILE="$index"
    git read-tree HEAD 2>/dev/null # not there in a repository with no commit yet
    git add -A -- . && git rm -r -q --cached --ignore-unmatch -- .cfactory &&
      commit=$(git -c user.name=CFactory -c user.email=cfactory@localhost commit-tree "$(git write-tree)" -m "Before order $1") &&
      git update-ref "refs/cfactory/$1" "$commit"
  )
  code=$?
  rm -f "$index"
  return "$code"
}

# Claude Code itself asks you before autopilot acts in your name or widens what agents may run.
autopilot_settings='{"env":{"CFACTORY_BY":"autopilot"},"permissions":{"ask":[
  "Bash(*--by*)","Bash(*--yes*)","Bash(*CFACTORY_BY*)","Bash(*allow.json*)","Edit(//**/allow.json)"]}}'

# /autopilot [on|off]: one background Claude session that watches orders and can be reached from your phone.
cmd_autopilot() {
  command -v claude >/dev/null && command -v jq >/dev/null || { echo "cfactory: autopilot needs claude and jq"; exit 2; }
  running=$(sessions)

  case "${1:-}" in
    "")
      if [ -n "$running" ]; then echo "Autopilot is on"; else echo "Autopilot is off"; fi
      ;;
    on)
      [ -z "$running" ] || { echo "Autopilot is already on"; exit 0; }
      echo "Turning autopilot on. In the Claude app open Code, then $name. Check with /autopilot"
      # Started above the factory's folder, so the projects beside it are within reach.
      cd "$factory/.." || exit 2
      said=$(CFACTORY_BY=autopilot claude --bg "/cfactory run as autopilot" \
        --remote-control "$name" --name "$name" --model sonnet --permission-mode auto \
        --disallowedTools "Bash(git push *)" --settings "$autopilot_settings" 2>&1)
      running=$(sessions)
      [ -n "$running" ] || { echo "cfactory: autopilot did not start: $said"; exit 2; }
      # The Mac stays awake for as long as the session runs.
      nohup caffeinate -i -w "${running##* }" >/dev/null 2>&1 &
      ;;
    off)
      [ -n "$running" ] || { echo "Autopilot is already off"; exit 0; }
      # A session's watch would outlive it and take the news meant for the next one.
      left=$(echo "$running" | while read -r _ pid; do below "$pid"; done)
      echo "$running" | while read -r id _; do claude stop "$id" >/dev/null 2>&1; done
      [ -z "$(sessions)" ] || { echo "cfactory: autopilot did not stop; see: claude agents"; exit 2; }
      for pid in $left; do
        case "$(ps -o command= -p "$pid")" in "cfactory watch"*) kill "$pid" ;; esac
      done
      echo "Autopilot is off. Running and queued orders carry on"
      ;;
    *)
      echo "cfactory: use /autopilot on or /autopilot off"
      exit 2
      ;;
  esac
}

# ---- AI tools: the prompt comes on stdin ----

# commit_asked FILE: the message on its first line, then the files.
commit_asked() {
  message=$(head -n 1 "$1")
  files=$(tail -n +2 "$1" | grep .)
  rm -f "$1"
  [ -n "$message" ] && [ -n "$files" ] &&
    echo "$files" | git -c core.hooksPath=/dev/null add -A --pathspec-from-file=- &&
    echo "$files" | git -c core.hooksPath=/dev/null commit -q -m "$message" --pathspec-from-file=-
}

# Inside the factory's fence (CFACTORY_FENCED) a tool commits for itself and needs no sandbox of its own, which could not
# start there. The rest is for when no fence can be put up.

# Codex without the fence: in its workspace-write sandbox, where a reviewer of its own decides what may run outside it
# (--approve-for-me sets both), and with only its reply passed on: what it logs on the way repeats the prompt, whose example
# reply must never be read as the real one. What it did goes beside the step's log, for you to read.
# It may not write in .git, where a hook it planted would run outside its sandbox. A step asks for
# its commit in a file instead, and the commit is made here, with hooks off.
ask=.cfactory/commit
how_to_commit() {
  printf '\nYou cannot write in .git. To commit, write the file %s: the message on the first line, then one changed file a line. It is committed when you finish.\n' "$ask"
}

# A sandbox blocks local ports and browsers, so tests that need them fail there whatever the work is like.
# The factory runs a task's own check itself, outside any sandbox, and that decides.
when_blocked() {
  printf '\nYour commands run in a sandbox. It blocks local ports and browsers, often with EPERM or "operation not permitted". %s\n' "$1"
  printf 'A command that stays blocked says nothing about the work, so it is no reason to answer "failed" or to call the work faulty. Finish and check everything else, then name it in your summary as "blocked by the sandbox: COMMAND". Never say that it passed.\n'
}

ai_codex() {
  [ -n "${CFACTORY_FENCED:-}" ] || { set -- --approve-for-me "$@"; rm -f "$ask"; }
  log=$(mktemp) && said=$(mktemp) || exit 1
  trap 'rm -f "$log" "$said"' EXIT
  did=${CFACTORY_LOG:+$CFACTORY_LOG.did}
  {
    cat
    [ -n "${CFACTORY_FENCED:-}" ] || how_to_commit
    [ -n "${CFACTORY_FENCED:-}" ] || when_blocked 'When that stops a test, build or check you need, run the same command again at once and ask for it to run outside the sandbox: such requests are reviewed and usually allowed. Ask for nothing else that way.'
  } | codex exec --json -o "$said" --web-search live --skip-git-repo-check "$@" - >"${did:-$log}" 2>"$log"
  code=$?
  if [ -z "${CFACTORY_FENCED:-}" ] && [ "$code" -eq 0 ] && [ -f "$ask" ] && ! commit_asked "$ask"; then
    echo "the commit asked for could not be made" >"$log"
    code=3
  fi
  if [ "$code" -eq 0 ]; then
    cat "$said"
  else
    # Only its errors, so that nothing it merely read can look like running out of credit.
    grep -E '"type":"(error|turn.failed)"' "${did:-$log}"
    tail -c 2000 "$log"
  fi
  exit "$code"
}

# Antigravity takes its prompt as part of a flag, not on stdin. One command that nobody can approve ends
# its whole turn, so it may run any, but like Codex only in its sandbox: no network, and no writing in .git
# or outside the project. What is denied is refused to it in words, and it carries on.
agy_settings='{"permissions":{"allow":["command(*)"],"deny":["unsandboxed(*)","command(git push)","command(git push *)"]}}'
ai_agy() {
  if [ -n "${CFACTORY_FENCED:-}" ]; then
    prompt=$(cat)
  else
    rm -f "$ask"
    prompt=$(cat; how_to_commit; when_blocked 'You cannot run anything outside it.')
    set -- "$@" --sandbox
  fi
  out=$(agy "$@" --settings "$agy_settings" --mode=accept-edits --print-timeout=0 -p="$prompt" 2>&1)
  code=$?
  case $out in *"agy: no output produced"*) code=3 ;; esac
  if [ -z "${CFACTORY_FENCED:-}" ] && [ "$code" -eq 0 ] && [ -f "$ask" ] && ! commit_asked "$ask"; then
    out="the commit asked for could not be made"
    code=3
  fi
  printf '%s\n' "$out"
  exit "$code"
}

# Claude Code on a model in LM Studio, left loaded for ten idle minutes: loading it takes longer than many replies.
local_model=${CFACTORY_LOCAL_MODEL:-qwen/qwen4-35b-a3b}
# It is loaded before the fence goes up (models.json, before), as the fence keeps LM Studio's own files out of reach.
ai_load() {
  # A video or picture being made needs the memory this model would take.
  pgrep -f 'ltx-2-mlx generate|mflux-generate' >/dev/null && { echo "the memory is taken by a render"; exit 3; }
  lms server start --port 1234 >/dev/null 2>&1
  # A model you had loaded yourself is used as it is.
  [ -n "$(local_loaded '.contextLength')" ] ||
    lms load "$local_model" --context-length 131072 --ttl 600 -y >/dev/null 2>&1 || { echo "LM Studio could not load $local_model"; exit 3; }
}
ai_local() {
  room=$(curl -s -m 20 http://localhost:1234/api/v0/models | jq -r --arg model "$local_model" \
    'first(.data[] | select(.id == $model) | .loaded_context_length) // empty')
  [ -n "$room" ] || { echo "$local_model is not loaded"; exit 3; }
  said=$(mktemp) || exit 1
  trap 'rm -f "$said"' EXIT
  trap 'exit 130' INT TERM HUP
  # Claude Code takes an unknown model to have room for a million tokens: told the truth, it sums up in time
  # instead of sending what does not fit, again and again. Few tools, as each one is read before every task.
  # Passed on line by line, so that a step cut short still shows how far it got; $said holds the exit code.
  # Claude Code puts a price on any model; this one is free, and /quality should say so.
  {
    ANTHROPIC_BASE_URL=http://localhost:1234 ANTHROPIC_AUTH_TOKEN=lmstudio CLAUDE_CODE_ATTRIBUTION_HEADER=0 \
      ANTHROPIC_DEFAULT_HAIKU_MODEL="$local_model" ANTHROPIC_DEFAULT_SONNET_MODEL="$local_model" ANTHROPIC_DEFAULT_OPUS_MODEL="$local_model" \
      CLAUDE_CODE_MAX_CONTEXT_TOKENS="$room" CLAUDE_CODE_AUTO_COMPACT_WINDOW="$room" CLAUDE_CODE_MAX_OUTPUT_TOKENS=16000 CLAUDE_CODE_MAX_RETRIES=2 \
      claude -p --permission-mode acceptEdits --output-format stream-json --verbose --model "$local_model" \
      --tools Bash,Read,Edit,Write,Glob,Grep --strict-mcp-config --disable-slash-commands "$@" 2>&1
    echo $? >"$said"
  } | sed -l 's/"total_cost_usd":[0-9.eE+-]*/"total_cost_usd":0/'
  exit "$(cat "$said")"
}

# local_loaded FILTER: what LM Studio says about the local model, or nothing when it is not loaded.
local_loaded() {
  lms ps --json 2>/dev/null | jq -r --arg model "$local_model" "first(.[] | select(.modelKey == \$model) | $1) // empty" 2>/dev/null
}

# A render needs the memory of a model ai_local left loaded. One you loaded yourself has no time limit, and stays.
make_room() {
  idle=$(local_loaded 'select(.status == "idle" and .ttlMs != null) | .identifier')
  [ -z "$idle" ] || lms unload "$idle" >/dev/null 2>&1
}

# The same without thinking it over first, for small tasks: most of their time went on that.
ai_local_quick() {
  export MAX_THINKING_TOKENS=0
  # LM Studio does not act on that, and goes by the effort Claude Code sends: this is the switch it obeys.
  export CLAUDE_CODE_EXTRA_BODY='{"reasoning_effort":"off"}'
  ai_local "$@"
}

# ---- Factory tools: what to make comes in variables ----

# tools/image: PROMPT, OUT, and if you like WIDTH, HEIGHT, SEED. $TOOL is its folder.
# REF, a list of pictures without spaces in their paths, draws the same people as in them.
tool_image() {
  make_room
  # Drawn elsewhere and moved into place: the program never overwrites, it saves beside under another name.
  t=$(mktemp -d) || return 1
  if [ -n "${REF:-}" ]; then
    # shellcheck disable=SC2086 # one word per picture
    HF_HUB_OFFLINE=1 caffeinate -i "$HOME/.local/bin/mflux-generate-flux2-edit" --model "$TOOL/model-klein" --base-model flux2-klein-4b \
      --image-paths $REF --prompt="$PROMPT" --width "${WIDTH:-1024}" --height "${HEIGHT:-1024}" --steps 4 --seed "${SEED:-1}" \
      --output "$t/picture.${OUT##*.}"
  else
    HF_HUB_OFFLINE=1 caffeinate -i "$HOME/.local/bin/mflux-generate-z-image-turbo" --model "$TOOL/model" --base-model z-image-turbo \
      --prompt="$PROMPT" --width "${WIDTH:-1024}" --height "${HEIGHT:-1024}" --steps 9 --seed "${SEED:-1}" --output "$t/picture.${OUT##*.}"
  fi && mv "$t/picture.${OUT##*.}" "$OUT"
  code=$?
  rm -rf "$t"
  return "$code"
}

# tools/video: PROMPT, OUT, and if you like WIDTH, HEIGHT, FRAMES, SEED.
# IMAGE is the picture to start from; AUDIO is speech the picture is made to fit.
tool_video() {
  make_room
  mode=generate
  [ -z "${AUDIO:-}" ] || mode=a2v
  HF_HUB_OFFLINE=1 caffeinate -i "$TOOL/ltx-2-mlx/.venv/bin/ltx-2-mlx" "$mode" --distilled --model "$TOOL/model" --prompt="$PROMPT" \
    -W "${WIDTH:-704}" -H "${HEIGHT:-1280}" -f "${FRAMES:-121}" --frame-rate 24 --seed "${SEED:-1}" \
    ${IMAGE:+--image "$IMAGE"} ${AUDIO:+--audio "$AUDIO"} -o "$OUT"
}

# tools/voice: TEXT (a file) and OUT. The recording is cleaned going in, and the speech levelled coming out.
# VOICE_MODEL names another model folder, to compare two by ear.
tool_voice() {
  t=$(mktemp -d) || return 1
  trim="silenceremove=start_periods=1:start_threshold=-45dB,areverse"
  ffmpeg -v error -y -i "$TOOL/sample.m4a" \
    -af "adeclip,highpass=f=70,afftdn=nf=-60:nr=8,$trim,$trim,loudnorm=I=-20:TP=-3" -ar 24000 -ac 1 "$t/ref.wav" &&
    HF_HUB_OFFLINE=1 "$TOOL/.venv/bin/mlx_audio.tts.generate" --model "$TOOL/${VOICE_MODEL:-model-bf16}" --ref_audio "$t/ref.wav" \
      --ref_text "$(cat "$TOOL/sample.txt")" --lang_code English --text "$(cat "$TEXT")" \
      --join_audio --audio_format wav --output_path "$t" --file_prefix out &&
    ffmpeg -v error -y -i "$t"/out*.wav \
      -af "highpass=f=60,equalizer=f=170:t=q:w=1:g=1.5,equalizer=f=6500:t=q:w=2:g=-1.5,loudnorm=I=-16:TP=-1.5" -ar 48000 "$OUT"
  code=$?
  rm -rf "$t"
  return "$code"
}

# tools/transcribe: AUDIO, and OUT for the words heard in it.
tool_transcribe() {
  t=$(mktemp -d) || return 1
  HF_HUB_OFFLINE=1 "$factory/tools/voice/.venv/bin/mlx_audio.stt.generate" --model "$TOOL/model" --audio "$AUDIO" \
    --output-path "$t/heard" --format txt --language en >/dev/null && cat "$t"/heard* >"$OUT"
  code=$?
  rm -rf "$t"
  return "$code"
}

what=$1
shift
case "$what" in
  canvas | checkpoint | delete | autopilot) "cmd_$what" "$@" ;;
  codex | agy | load | local | local_quick) "ai_$what" "$@" ;;
  image | video | voice | transcribe) "tool_$what" ;;
  *) echo "cfactory: commands.sh has no $what"; exit 2 ;;
esac
