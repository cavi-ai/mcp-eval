#!/usr/bin/env python3
"""An MCP server that speaks only revision 2026-07-28.

Usage: stateless_server.py [--http EVENTS] [--invalid-header] [--broken DEFECT].
It reads one JSON-RPC message per line on stdin, or with --http serves
Streamable HTTP on a loopback port, prints the port, and appends a line to
EVENTS for each refused header, session header, non-POST request, and call
whose client closed the response; a request from a foreign Origin gets 403.
--invalid-header lists one more tool whose
x-mcp-header annotation is invalid. DEFECT cancellation answers a cancelled
call (stdio) or stops answering after one (HTTP); DEFECT subscription
acknowledges a subscription and never reports an update.
"""
import argparse
import base64
import json
import select
import socket
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

VERSION = "2026-07-28"
META = "io.modelcontextprotocol/"
URI = "demo://status"
SLOW_SECONDS = 0.5
CACHE = {"ttlMs": 0, "cacheScope": "private"}
READY = {
    "status": "ready",
    "content": [{"type": "text", "text": "ready"}],
    "structuredContent": {"status": "ready"},
    "isError": False,
}
# Tools that need input: the client capability, and the request they make.
INPUTS = {
    "elicited_read": ("elicitation", "elicitation/create", {
        "message": "Confirm the read.",
        "requestedSchema": {"type": "object", "properties": {}},
    }),
    "sampled_read": ("sampling", "sampling/createMessage", {
        "messages": [{"role": "user", "content": {"type": "text", "text": "Summarize the status."}}],
        "maxTokens": 16,
    }),
}

parser = argparse.ArgumentParser()
parser.add_argument("--http")
parser.add_argument("--invalid-header", action="store_true")
parser.add_argument("--broken")
ARGS = parser.parse_args()
LISTENERS = {}
DOWN = threading.Event()
LISTENER_CLOSED = threading.Event()


def tool(name, description, properties=None, **schema):
    return {
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": properties or {}, **schema},
        "annotations": {"readOnlyHint": True},
    }


TOOLS = [
    tool("status", "Return the service status as a short structured reading."),
    tool("region_status", "Return the status of one region for one tenant.", {
        "region": {"type": "string", "description": "Region name.", "x-mcp-header": "Region"},
        "scope": {"type": "object", "properties": {
            "tenant": {"type": "string", "description": "Tenant name.", "x-mcp-header": "Tenant"},
        }},
        "limit": {"type": "integer", "description": "Most readings.", "x-mcp-header": "Limit"},
    }, required=["region"]),
    tool("slow_read", "Return the service status after a short wait."),
    tool("elicited_read", "Return the service status once the user confirms."),
    tool("sampled_read", "Return the service status with a sampled summary."),
    tool("publish_status", "Announce a new reading of the status resource."),
]
INVALID = tool("listed_regions", "Return the status of several regions.", {
    "regions": {"type": "array", "items": {"type": "string", "x-mcp-header": "Region"}},
})


def note(event):
    with open(ARGS.http, "a", encoding="utf-8") as events:
        events.write(event + "\n")


def result(body):
    return {"result": {**body, "resultType": "complete"}}


def error(code, message, data=None):
    body = {"code": code, "message": message}
    if data is not None:
        body["data"] = data
    return {"error": body}


def envelope(request_id, reply):
    return {"jsonrpc": "2.0", "id": request_id, **reply}


def version_error(params):
    requested = (params.get("_meta") or {}).get(META + "protocolVersion")
    if requested == VERSION:
        return None
    return error(-32022, "unsupported protocol version",
                 {"supported": [VERSION], "requested": requested})


def subscription(request_id, params):
    """The acknowledgement and the update notification of one subscription."""
    asked = (params.get("notifications") or {}).get("resourceSubscriptions") or []
    agreed = [uri for uri in asked if uri == URI]
    meta = {"_meta": {META + "subscriptionId": request_id}}
    acknowledged = {"jsonrpc": "2.0", "method": "notifications/subscriptions/acknowledged",
                    "params": {**meta, "notifications": {"resourceSubscriptions": agreed}}}
    updated = {"jsonrpc": "2.0", "method": "notifications/resources/updated",
               "params": {**meta, "uri": URI}}
    return acknowledged, updated if agreed else None


def publish():
    if ARGS.broken != "subscription":
        for announce in list(LISTENERS.values()):
            announce()


def call(params):
    name = params.get("name")
    if name == "elicited_read" and ARGS.broken == "requires-input":
        if "inputResponses" in params:
            return error(-32602, "input was declined")
        return {"result": {"resultType": "input_required", "inputRequests": {
            "input": {"method": "elicitation/create", "params": INPUTS[name][2]},
        }}}
    if name == "publish_status" and ARGS.broken == "trigger-error":
        return error(-32602, "trigger failed")
    if name in ("status", "region_status", "slow_read"):
        return result(READY)
    if name == "publish_status":
        publish()
        return result(READY)
    if name in INPUTS:
        capability, method, request = INPUTS[name]
        if capability not in (params["_meta"].get(META + "clientCapabilities") or {}):
            return error(-32021, "missing required client capability")
        answers = params.get("inputResponses")
        if answers is None:
            return {"result": {
                "resultType": "input_required",
                "inputRequests": {"input": {"method": method, "params": request}},
                "requestState": name,
            }}
        if params.get("requestState") != name or not isinstance(answers.get("input"), dict):
            return error(-32602, "invalid input responses")
        return result(READY)
    return error(-32602, "unknown tool")


def answer(method, params):
    if method == "server/discover":
        return result({
            "supportedVersions": [VERSION],
            "capabilities": {"tools": {}, "resources": {"subscribe": True}},
            "instructions": "Call status for the current reading.",
            **CACHE,
        })
    if method == "tools/list":
        if ARGS.broken == "catalog":
            return error(-32603, "catalog failed")
        return result({"tools": TOOLS + ([INVALID] if ARGS.invalid_header else []), **CACHE})
    if method == "resources/list":
        return result({"resources": [{"uri": URI, "name": "status"}], **CACHE})
    if method == "resources/read":
        if params.get("uri") != URI:
            return error(-32602, "unknown resource")
        return result({"contents": [{"uri": URI, "text": "ready"}], **CACHE})
    if method == "tools/call":
        return call(params)
    return error(-32601, "method not found")


def serve_stdio():
    lock = threading.Lock()
    running = {}

    def send(message):
        with lock:
            sys.stdout.write(json.dumps(message, separators=(",", ":")) + "\n")
            sys.stdout.flush()

    def slow(request_id, cancelled):
        if cancelled.wait(SLOW_SECONDS) and ARGS.broken != "cancellation":
            return
        send(envelope(request_id, result(READY)))

    for raw in sys.stdin:
        message = json.loads(raw)
        method = message.get("method")
        params = message.get("params") or {}
        if "id" not in message:
            if method == "notifications/cancelled":
                LISTENERS.pop(params.get("requestId"), None)
                if params.get("requestId") in running:
                    running[params["requestId"]].set()
            continue
        request_id = message["id"]
        refusal = version_error(params)
        if refusal:
            send(envelope(request_id, refusal))
        elif method == "subscriptions/listen":
            acknowledged, updated = subscription(request_id, params)
            if updated:
                LISTENERS[request_id] = lambda updated=updated: send(updated)
            send(acknowledged)
        elif method == "tools/call" and params.get("name") == "slow_read":
            running[request_id] = threading.Event()
            threading.Thread(target=slow, args=(request_id, running[request_id]),
                             daemon=True).start()
        else:
            send(envelope(request_id, answer(method, params)))


def decoded(value):
    if value is not None and value.startswith("=?base64?") and value.endswith("?="):
        return base64.b64decode(value[9:-2]).decode()
    return value


def header_mismatch(headers, method, params):
    if headers.get("MCP-Protocol-Version") != VERSION:
        return "version"
    if headers.get("Mcp-Method") != method:
        return "method"
    named = {"tools/call": "name", "prompts/get": "name", "resources/read": "uri"}.get(method)
    if named and decoded(headers.get("Mcp-Name")) != params.get(named):
        return "name"
    if method == "tools/call" and params.get("name") == "region_status":
        arguments = params.get("arguments") or {}
        mirrored = {
            "Mcp-Param-Region": arguments.get("region"),
            "Mcp-Param-Tenant": (arguments.get("scope") or {}).get("tenant"),
            "Mcp-Param-Limit": arguments.get("limit"),
        }
        for name, value in mirrored.items():
            if decoded(headers.get(name)) != (None if value is None else str(value)):
                return name
    return None


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, status, body=None):
        payload = b"" if body is None else json.dumps(body).encode()
        self.send_response(status)
        if body is not None:
            self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def event(self, message):
        self.wfile.write(("data: " + json.dumps(message) + "\n\n").encode())
        self.wfile.flush()

    def closed_within(self, seconds):
        """Whether the client closes the connection within `seconds`."""
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            readable, _, _ = select.select([self.connection], [], [], 0.02)
            if readable and self.connection.recv(1, socket.MSG_PEEK) == b"":
                return True
        return False

    def start_events(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

    def do_GET(self):
        note("get")
        self.reply(405)

    def do_DELETE(self):
        note("delete")
        self.reply(405)

    def listen(self, request_id, params):
        acknowledged, updated = subscription(request_id, params)
        published = threading.Event()
        LISTENERS[self] = published.set
        self.start_events()
        self.event(acknowledged)
        try:
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if published.is_set() and updated:
                    self.event(updated)
                    updated = None
                if self.closed_within(0.02):
                    LISTENER_CLOSED.set()
                    break
        finally:
            LISTENERS.pop(self, None)

    def do_POST(self):
        message = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))))
        request_id = message.get("id")
        method = message.get("method")
        params = message.get("params") or {}
        if self.headers.get("Mcp-Session-Id"):
            note("session-header")
        if not self.headers.get("Origin", "http://127.0.0.1").startswith("http://127.0.0.1"):
            return self.reply(403)
        if DOWN.is_set():
            return self.reply(500)
        if request_id is None:
            return self.reply(202)
        refusal = version_error(params)
        if refusal:
            return self.reply(400, envelope(request_id, refusal))
        mismatch = header_mismatch(self.headers, method, params)
        if mismatch:
            note("header-mismatch " + mismatch)
            return self.reply(400, envelope(request_id, error(-32020, "header mismatch")))
        if method == "subscriptions/listen":
            return self.listen(request_id, params)
        if method == "tools/call" and params.get("name") == "status":
            if ARGS.broken == "success-on-404":
                return self.reply(404, envelope(request_id, result(READY)))
            if ARGS.broken == "reconnect":
                return self.reply(500)
            if ARGS.broken in ("trigger-error", "check-unsubscribe"):
                if not LISTENER_CLOSED.wait(0.5):
                    return self.reply(200, envelope(request_id, error(-32603, "subscription still open")))
        if method == "tools/call" and params.get("name") == "slow_read" and ARGS.broken == "keepalive":
            if not getattr(self.server, "preflight_done", False):
                self.server.preflight_done = True
                return self.reply(200, envelope(request_id, result(READY)))
            self.start_events()
            deadline = time.monotonic() + SLOW_SECONDS
            while time.monotonic() < deadline:
                self.wfile.write(b": keepalive\n\n")
                self.wfile.flush()
                if self.closed_within(0.01):
                    note("cancelled")
                    return None
            self.event(envelope(request_id, result(READY)))
            return None
        if method == "tools/call" and params.get("name") == "slow_read":
            if self.closed_within(SLOW_SECONDS):
                note("cancelled")
                if ARGS.broken == "cancellation":
                    DOWN.set()
                return None
        reply = answer(method, params)
        code = reply.get("error", {}).get("code")
        return self.reply({-32601: 404, -32021: 400}.get(code, 200), envelope(request_id, reply))


if ARGS.http:
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    print(server.server_address[1], flush=True)
    server.serve_forever()
else:
    serve_stdio()
