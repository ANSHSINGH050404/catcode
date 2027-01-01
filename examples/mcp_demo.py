"""Small, local stdio MCP tool for trying examples/cat.json with Python 3."""

import json
import sys


def handle(method, params):
    if method == "initialize":
        return {
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "cat-demo", "version": "1.0"},
        }
    if method == "ping":
        return {}
    if method == "tools/list":
        return {
            "tools": [{
                "name": "text_stats",
                "description": "Count words and characters in the supplied text.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                    "additionalProperties": False,
                },
            }]
        }
    if method == "tools/call" and params.get("name") == "text_stats":
        text = params.get("arguments", {}).get("text")
        if not isinstance(text, str):
            return {"isError": True, "content": [{"type": "text", "text": "Expected text"}]}
        summary = f"{len(text.split())} words, {len(text)} characters"
        return {"content": [{"type": "text", "text": summary}]}
    return None


for line in sys.stdin.buffer:
    request = json.loads(line)
    if "id" not in request:
        continue
    reply = {"jsonrpc": "2.0", "id": request["id"]}
    result = handle(request["method"], request.get("params", {}))
    if result is None:
        reply["error"] = {"code": -32601, "message": "Method not found"}
    else:
        reply["result"] = result
    print(json.dumps(reply), flush=True)
