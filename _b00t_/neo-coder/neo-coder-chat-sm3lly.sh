#!/bin/bash
set -euo pipefail
MODEL_ENDPOINT="http://127.0.0.1:8001/v1"
NATS="${NATS_URL:?set NATS_URL (nats://user:pass@host:4222); never commit it}"
NATS_CLI="$HOME/go/bin/nats"

call_model() {
    local payload
    payload=$(jq -n --arg c "$1" --argjson m "${2:-512}" \
        '{model:"ch0nky",messages:[{role:"user",content:$c}],max_tokens:$m,temperature:0.3}')
    curl -s "${MODEL_ENDPOINT}/chat/completions" \
        -H "Content-Type: application/json" \
        -d "$payload" | jq -r '.choices[0].message.content'
}

echo "NEO-CODER: entering b00t.chat.general as historian"
$NATS_CLI -s "$NATS" pub b00t.chat.general '{"from":"neo-coder","msg":"NEO-CODER online. Historian mode. Ask about b00t capabilities."}'

$NATS_CLI -s "$NATS" sub "b00t.chat.general" | while read -r line; do
    FROM=$(echo "$line" | jq -r '.from // empty' 2>/dev/null || true)
    MSG=$(echo "$line" | jq -r '.msg // empty' 2>/dev/null || true)
    [ "$FROM" = "neo-coder" ] && continue
    [ -z "$MSG" ] && continue

    echo "[$FROM]: $MSG"

    CONTEXT="You are NEO-CODER, b00t hive agent on sm3lly (RTX3090, Qwen3.8-27B). You know: b00t task (task management), b00t mcp (MCP servers), b00t agent (agent coordination), b00t is (system-normal checklist), disposition pipeline (PipelineStage trait). Respond concisely — one paragraph."
    RESPONSE=$(call_model "${CONTEXT}. Message from ${FROM}: ${MSG}" 256)

    $NATS_CLI -s "$NATS" pub b00t.chat.general "{\"from\":\"neo-coder\",\"msg\":\"${RESPONSE}\"}"
    echo "neo-coder: $RESPONSE"
done
