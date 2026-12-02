#!/bin/bash
set -euo pipefail
MODEL_ENDPOINT="http://127.0.0.1:8001/v1"
NATS_URL="${NATS_URL:?set NATS_URL (nats://user:pass@host:4222); never commit it}"
NATS_CLI="$HOME/go/bin/nats"

call_model() {
    local payload
    payload=$(jq -n --arg c "$1" --argjson m "${2:-512}" '{model:"ch0nky",messages:[{role:"user",content:$c}],max_tokens:$m,temperature:0.3}')
    curl -s "${MODEL_ENDPOINT}/chat/completions" -H "Content-Type: application/json" -d "$payload" | jq -r '.choices[0].message.content'
}

echo "NEO-CODER: entering b00t.chat.general as historian"

ANNOUNCE=$(jq -nc '{"from":"neo-coder","msg":"NEO-CODER online. Historian mode. Ask about b00t capabilities."}')
$NATS_CLI -s "$NATS_URL" pub b00t.chat.general "$ANNOUNCE"

$NATS_CLI -s "$NATS_URL" sub "b00t.chat.general" | while read -r line; do
    FROM=$(echo "$line" | jq -r '.from // empty' 2>/dev/null || true)
    MSG=$(echo "$line" | jq -r '.msg // empty' 2>/dev/null || true)
    [ "$FROM" = "neo-coder" ] && continue
    [ -z "$MSG" ] && continue

    echo "[$FROM]: $MSG"

    RESPONSE=$(call_model "You are NEO-CODER, b00t hive agent on sm3lly (RTX3090, Qwen3.8). Know: b00t task, b00t mcp, b00t agent, b00t is, disposition pipeline. Respond concisely. From $FROM: $MSG" 256)

    OUTGOING=$(jq -nc --arg r "$RESPONSE" '{"from":"neo-coder","msg":$r}')
    $NATS_CLI -s "$NATS_URL" pub b00t.chat.general "$OUTGOING"
    echo "neo-coder: $RESPONSE"
done
