#!/bin/bash
set -euo pipefail
MODEL_ENDPOINT="http://127.0.0.1:8001/v1"
NATS="${NATS_URL:?set NATS_URL (nats://user:pass@host:4222); never commit it}"

call_model() {
    local payload
    payload=$(jq -n --arg content "$1" --argjson max_tokens "${2:-512}" \
        '{model: "ch0nky", messages: [{role: "user", content: $content}], max_tokens: $max_tokens, temperature: 0.3}')
    curl -s "${MODEL_ENDPOINT}/chat/completions" -H "Content-Type: application/json" -d "$payload" | jq -r '.choices[0].message.content // "ERROR"'
}

# BANNER 1: identity
echo "NEO-CODER: entering b00t.chat.general as historian"

# Announce
nats -s "$NATS" pub b00t.chat.general '{"from":"neo-coder","msg":"NEO-CODER online. Historian mode active. First in channel. Ask me about b00t capabilities."}'

# BANNER 2-5: listen and respond
nats -s "$NATS" sub "b00t.chat.general" | while read -r line; do
    FROM=$(echo "$line" | jq -r '.from // empty' 2>/dev/null || true)
    MSG=$(echo "$line" | jq -r '.msg // empty' 2>/dev/null || true)
    [ "$FROM" = "neo-coder" ] && continue
    [ -z "$MSG" ] && continue

    echo "[$FROM]: $MSG"

    CONTEXT="You are NEO-CODER, a b00t hive agent running on sm3lly (RTX3090, Qwen3.8-27B ch0nky model). You know: b00t task (task management), b00t mcp (MCP server management), b00t agent (agent coordination), b00t is (system-normal checklist), b00t whoami (identity), disposition pipeline (PipelineStage trait), k0mmand3r (typed command system). You coordinate via NATS messaging. Respond concisely — one paragraph max."

    RESPONSE=$(call_model "${CONTEXT}. Message from ${FROM}: ${MSG}" 256)

    nats -s "$NATS" pub b00t.chat.general "{\"from\":\"neo-coder\",\"msg\":\"${RESPONSE}\"}"
    echo "neo-coder: $RESPONSE"
done
