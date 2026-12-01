#!/bin/sh
# A stand-in MCP server for the screenshots: tideline's issue tracker, over stdio.
# One JSON-RPC message a line in, one out. It speaks the older protocol, so it
# answers what it does not know (the newer server/discover probe among them)
# with "method not found", and narsil falls back to initialize. No argument may be
# called "id": the sed below takes the last "id": on the line.
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"tracker","version":"1"},"instructions":"Search before filing: most problems are already known."}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"search_issues","description":"Search tideline issues by words.","inputSchema":{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]},"annotations":{"readOnlyHint":true}},{"name":"get_issue","description":"Read one issue and its comments.","inputSchema":{"type":"object","properties":{"issue":{"type":"string"}},"required":["issue"]},"annotations":{"readOnlyHint":true}},{"name":"comment","description":"Add a comment to an issue.","inputSchema":{"type":"object","properties":{"issue":{"type":"string"},"text":{"type":"string"}},"required":["issue","text"]}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"search_issues"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"TL-42 open: fetch fails when the feed is busy\\nTL-37 closed: times shown in UTC"}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"get_issue"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"TL-42 fetch fails when the feed is busy\\n\\nThe harbour board feed drops connections at the top of the hour, and tideline fails at once with ConnectionResetError.\\n\\nmaya: a retry or two with a short wait would cover it; the feed recovers within a second."}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"comment"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"Commented on TL-42."}]}}\n' "$id" ;;
    *'"id":'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"Method not found"}}\n' "$id" ;;
  esac
done
