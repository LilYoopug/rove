"""A webhook receiver: verify Rove's signature, skip retried duplicates, answer fast.

    export ROVE_WEBHOOK_SECRET=whsec_...      # what POST /webhooks gave you
    python webhook_receiver.py --port 8080

    # register it (Rove only delivers to public https addresses):
    export ROVE_API_KEY=rove_...
    python webhook_receiver.py --port 8080 --register https://hooks.example.com/rove

Put it behind your HTTPS reverse proxy (Caddy, nginx...). Rove waits up to
10 s for a 2xx, retries after 5 s, 30 s, 2 min and 10 min (same delivery id,
new timestamp and signature), and pauses a webhook after 50 failed attempts.
"""

from __future__ import annotations

import argparse
import collections
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Callable, Type

from rove import Rove, WebhookDelivery, WebhookVerificationError, verify_webhook

SEEN: "collections.OrderedDict[str, None]" = collections.OrderedDict()  # delivery ids already handled
SEEN_LOCK = threading.Lock()  # the server below answers each request in its own thread


def handle(delivery: WebhookDelivery) -> None:
    """Your logic. Keep it quick, or hand it to a queue: Rove waits at most 10 s."""
    if delivery.type == "ping":
        print(f"ping for {delivery.webhook}")
    elif delivery.client is not None:  # type "client"
        c = delivery.client
        print(f"client {c.id} {delivery.change}: {c.state}/{c.status} {c.end_reason or ''}")
    elif delivery.job is not None:  # type "job"
        for run in delivery.job.clients:
            print(f"job {delivery.job.id} client {run.client}: {run.status} {run.python_values or run.error or ''}")


def make_handler(secret: Callable[[], str]) -> Type[BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            raw = self.rfile.read(int(self.headers.get("Content-Length") or 0))  # the raw bytes: sign-checked as is
            try:
                delivery = verify_webhook(raw, self.headers, secret())
            except WebhookVerificationError as err:
                self.answer(400, str(err))
                return
            with SEEN_LOCK:
                duplicate = delivery.id in SEEN  # a retry of something we already handled
                SEEN[delivery.id] = None
                while len(SEEN) > 10000:
                    SEEN.popitem(last=False)
            if duplicate:
                self.answer(200, "duplicate")
                return
            try:
                handle(delivery)
            finally:
                self.answer(200, "ok")

        def answer(self, status: int, text: str) -> None:
            data = text.encode()
            self.send_response(status)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, fmt: str, *args: Any) -> None:
            pass

    return Handler


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--host", default="127.0.0.1")
    p.add_argument("--port", type=int, default=8080)
    p.add_argument("--register", metavar="PUBLIC_URL", help="create the webhook for this public https address first")
    p.add_argument("--events", default="client,job")
    args = p.parse_args()
    secrets = {"current": os.environ.get("ROVE_WEBHOOK_SECRET") or ""}
    if not secrets["current"] and not args.register:
        print("set ROVE_WEBHOOK_SECRET (or use --register)", file=sys.stderr)
        return 2
    # Listen first, so the test ping below finds us.
    server = ThreadingHTTPServer((args.host, args.port), make_handler(lambda: secrets["current"]))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    print(f"listening on http://{args.host}:{args.port}")
    if args.register:
        with Rove() as rove:
            hook = rove.webhooks.create(args.register, events=args.events.split(","), secret=secrets["current"] or None)
            print(f"registered {hook.id} -> {hook.url}")
            if hook.secret:
                secrets["current"] = hook.secret
                print(f"secret (shown once, keep it): {hook.secret}")
            test = rove.webhooks.test(hook.id)
            print(f"test ping: delivered={test.delivered} status={test.status} error={test.error}")
    try:
        threading.Event().wait()
    except KeyboardInterrupt:
        pass
    server.shutdown()
    return 0


if __name__ == "__main__":
    sys.exit(main())
