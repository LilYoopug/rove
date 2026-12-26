"""A farm bot: launch clients, run a script in each as it becomes ready, and keep them going.

    export ROVE_API_KEY=rove_...
    python farm_bot.py --place 1818 --account Main --account Alt --script farm.luau
    python farm_bot.py --sandbox 2 --script farm.luau          # no Roblox account needed

It watches the event stream (with the SDK's automatic reconnects) and:
- runs the script in every client that becomes ready (again after a rejoin);
- relaunches an account whose client ended or failed, with a growing pause
  (and gives up on accounts that keep failing);
- prints what the script returned and what the clients print;
- waits when the Rove session is gone (open play.rove.wtf to link a new one);
- stops every client it started on Ctrl-C.
"""

from __future__ import annotations

import argparse
import sys
import threading
import time
from typing import Dict, Optional, Set

from rove import (
    ClientEvent,
    ClientsEvent,
    DisconnectedEvent,
    Event,
    JobEvent,
    OutputEvent,
    RateLimitError,
    RejectedError,
    Rove,
    RoveError,
    SessionError,
)

DEFAULT_SCRIPT = """
local Players = game:GetService("Players")
local me = Players.LocalPlayer
print("farming as", me and me.Name or "sandbox")
return #Players:GetPlayers()
"""


class FarmBot:
    def __init__(self, rove: Rove, args: argparse.Namespace, script: str) -> None:
        self.rove = rove
        self.args = args
        self.script = script
        self.mine: Dict[int, Optional[str]] = {}  # client id -> account (None for sandboxes)
        self.started: Set[int] = set()  # clients the script already runs in
        self.failures: Dict[Optional[str], int] = {}
        self.lock = threading.Lock()

    # ---------- launching ----------

    def launch(self, account: Optional[str]) -> None:
        for _ in range(5):
            try:
                if account is None:
                    result = self.rove.clients.launch(sandbox=True)
                else:
                    result = self.rove.clients.launch(self.args.place, account=account, auto_rejoin=True)
            except RateLimitError as err:  # the SDK already waited out short limits
                time.sleep(err.retry_after or 5)
                continue
            except RejectedError as err:  # a client cap, an expired account...
                print(f"[launch] {account or 'sandbox'} refused: {err.message}")
                return
            with self.lock:
                for client in result.clients:
                    self.mine[client.id] = account
            print(f"[launch] {account or 'sandbox'}: batch {result.batch}, clients {result.client_ids}")
            return
        print(f"[launch] {account or 'sandbox'}: still rate limited, skipping")

    def relaunch_later(self, account: Optional[str]) -> None:
        n = self.failures[account] = self.failures.get(account, 0) + 1
        if n > self.args.max_failures:
            print(f"[relaunch] {account or 'sandbox'} failed {n - 1} times; giving up on it")
            return
        delay = min(300, 10 * 2 ** (n - 1))
        print(f"[relaunch] {account or 'sandbox'} again in {delay} s")
        threading.Timer(delay, self.launch, args=(account,)).start()

    # ---------- reacting to events ----------

    def on_client(self, event: ClientEvent) -> None:
        client = event.client
        with self.lock:
            if client.id not in self.mine:
                return
            account = self.mine[client.id]
        if client.ready and not client.leaving and client.id not in self.started:
            self.started.add(client.id)
            self.failures.pop(account, None)
            job = self.rove.execute(self.script, [client.id], wait=False)  # the result comes as a job event
            print(f"[run] client {client.id} ({client.label}): job {job.id}")
        if event.change == "ended" and client.state in ("ended", "failed"):
            print(f"[ended] client {client.id}: {client.state} ({client.end_reason})")
            with self.lock:
                self.mine.pop(client.id, None)
            self.relaunch_later(account)
        elif client.state == "rejoining":
            self.started.discard(client.id)  # it comes back under the same id: run the script again then

    def on_event(self, event: Event) -> None:
        if isinstance(event, ClientsEvent):  # a snapshot: after every (re)connect
            for client in event.clients:
                self.on_client(ClientEvent(type="client", change="updated", client=client))
        elif isinstance(event, ClientEvent):
            self.on_client(event)
        elif isinstance(event, JobEvent):
            for run in event.job.clients:
                if run.client in self.mine:
                    print(f"[job] client {run.client}: {run.status} {run.python_values or run.error or ''}")
        elif isinstance(event, OutputEvent) and event.client in self.mine:
            for line in event.lines:
                print(f"[{event.client}] {line.level}: {line.text}")
        elif isinstance(event, DisconnectedEvent):
            print(f"[events] disconnected ({event.error or event.code}); reconnecting in {event.delay:.1f} s" if event.will_reconnect else "[events] closed")

    # ---------- main loop ----------

    def run(self) -> None:
        targets = [None] * self.args.sandbox if self.args.sandbox else list(self.args.account)
        for account in targets:
            self.launch(account)
        while True:
            try:
                with self.rove.events(kinds=["client", "job", "output"]) as stream:
                    stream.run(self.on_event, on_error=lambda exc, ev: print(f"[bot] {type(exc).__name__}: {exc}"))
            except SessionError as err:
                print(f"[session] {err.message} Waiting 60 s...")
                time.sleep(60)
            except RoveError as err:
                print(f"[events] {err}; retrying in 10 s")
                time.sleep(10)

    def stop(self) -> None:
        ids = list(self.mine)
        if ids:
            print(f"stopping {ids}")
            try:
                self.rove.clients.stop(ids)
            except RoveError as err:
                print(f"couldn't stop: {err}")


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--place", type=int, help="the game's place id")
    p.add_argument("--account", action="append", default=[], help="an account label or user id (repeat)")
    p.add_argument("--sandbox", type=int, default=0, help="sandbox clients instead of a game")
    p.add_argument("--script", help="Luau file to run in each client (default: a tiny demo)")
    p.add_argument("--max-failures", type=int, default=5)
    args = p.parse_args()
    if not args.sandbox and not (args.place and args.account):
        p.error("give --place and --account, or --sandbox N")
    script = DEFAULT_SCRIPT
    if args.script:
        with open(args.script, encoding="utf-8") as f:
            script = f.read()
    rove = Rove(user_agent="farm-bot-example/1.0")
    bot = FarmBot(rove, args, script)
    try:
        bot.run()
    except KeyboardInterrupt:
        pass
    finally:
        bot.stop()
        rove.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
