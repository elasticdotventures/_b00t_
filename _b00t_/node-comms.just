# 🗣️ b00t node comms — IRC-style chat, JSONL logs, CPU/mem leases for agents sharing one node
# Spec: docs/NODE-COMMS-CONVENTION.md · crate: b00t-node
# Usage: just node-comms::say '#node' hello | just node-comms::run 4096 2000 cargo build

bin := "cargo run -q -p b00t-node --"

# contract tests (names, subjects, JSONL concurrency, lease admission, enforcement argv)
test:
    cargo test -p b00t-node

# nick/node/home this shell resolves to
whoami:
    {{bin}} whoami

# PRIVMSG a #channel or nick; set NATS=1 to also `nats pub`
say target +text:
    {{bin}} say {{ if env_var_or_default("NATS", "") == "1" { "--nats" } else { "" } }} '{{target}}' {{text}}

# last N lines of a channel, IRC-rendered
tail target n="20":
    {{bin}} tail '{{target}}' -n {{n}} --irc

# live follow (broker-less): tail -F today's channel file
follow chan="node":
    tail -F "${B00T_NODE_HOME:-$HOME/.b00t/node}/irc/{{chan}}/$(date -u +%F).jsonl"

# lease ledger: budget, free, live leases
status:
    {{bin}} lease status

# acquire lease → run under OS limits → release (exit 75 = denied, retry later)
run mem_mb cpu_milli +cmd:
    {{bin}} run --mem-mb {{mem_mb}} --cpu-milli {{cpu_milli}} -- {{cmd}}

# drop channel logs older than N days
prune days="14":
    {{bin}} prune --keep-days {{days}}
