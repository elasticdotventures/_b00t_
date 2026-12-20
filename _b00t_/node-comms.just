# 🗣️ b00t node comms — IRC-style chat, JSONL logs, CPU/mem leases for agents sharing one node
# Spec: docs/NODE-COMMS-CONVENTION.md · crate: b00t-node
# Usage: just node-comms::say '#node' hello | just node-comms::run 4096 2000 cargo build

# 🚩 args reach the shell ONLY as "$1"/"$@" (never {{interpolated}}): agent-supplied
#    text like `hi; rm -rf ~` stays one quoted argv element.
set positional-arguments

bin := "cargo run -q -p b00t-node --"

# contract tests (names, subjects, JSONL concurrency, cross-process admission, enforcement argv)
test:
    cargo test -p b00t-node

# nick/node/home this shell resolves to
whoami:
    {{bin}} whoami

# PRIVMSG a #channel or nick; set NATS=1 to also `nats pub`
say target +text:
    {{bin}} say ${NATS:+--nats} "$@"

# last N lines of a #channel or nick, IRC-rendered
tail target n="20":
    {{bin}} tail "$1" -n "$2" --irc

# live follow (broker-less): tail -F today's file for #channel
follow target="#node":
    tail -F "${B00T_NODE_HOME:-$HOME/.b00t/node}/irc/${1#\#}/$(date -u +%F).jsonl"

# lease ledger: budget, free, live leases
status:
    {{bin}} lease status

# acquire lease → run under OS limits (renewed) → release (exit 75 = denied, retry later)
run mem_mb cpu_milli +cmd:
    m="$1"; c="$2"; shift 2; {{bin}} run --mem-mb "$m" --cpu-milli "$c" -- "$@"

# drop channel logs older than N days
prune days="14":
    {{bin}} prune --keep-days "$1"
