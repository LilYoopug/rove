"""``rove-sdk``: the Rove API from a shell.

    rove-sdk status
    rove-sdk clients
    rove-sdk launch --sandbox --wait
    rove-sdk launch --place 1818 --account Main
    rove-sdk exec script.luau --clients 1,2
    echo 'return game.PlaceId' | rove-sdk exec -
    rove-sdk logs --client 1 --follow
    rove-sdk events --kinds client,job
    rove-sdk webhooks create https://example.com/hook --events job
    rove-sdk input 1 move forward 2

The key comes from ``$ROVE_API_KEY`` (or ``$ROVE_KEY``), the server from
``$ROVE_API_URL`` or ``$ROVE_BASE_URL`` (default https://api.rove.wtf/api/v1). ``--json`` prints
JSON. Exit codes: 0 ok, 1 an API or script error, 2 bad usage, 130 Ctrl-C.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from datetime import datetime
from typing import Any, Dict, List, Optional, Sequence

from ._version import __version__
from .errors import APIError, RoveError
from .models import Client, Job, LogLine, Model

EXIT_OK, EXIT_ERROR, EXIT_USAGE, EXIT_INTERRUPTED = 0, 1, 2, 130


class UsageError(Exception):
    """A command was called the wrong way (exit code 2)."""


def _out(value: Any) -> None:
    sys.stdout.write(json.dumps(value, ensure_ascii=False, default=_default) + "\n")
    sys.stdout.flush()


def _default(value: Any) -> Any:
    if isinstance(value, Model):
        return value.raw
    if hasattr(value, "_asdict"):
        return list(value)
    if hasattr(value, "__dataclass_fields__"):
        return {k: getattr(value, k) for k in value.__dataclass_fields__ if k != "raw"}
    return str(value)


def _ids(text: str) -> Any:
    text = text.strip()
    if text == "all":
        return "all"
    try:
        ids = [int(part) for part in text.split(",") if part.strip()]
    except ValueError:
        raise UsageError(f"client ids are numbers like 3 or 1,2 (or all), not {text!r}") from None
    if not ids:
        raise UsageError("name at least one client")
    return ids[0] if len(ids) == 1 else ids


def _time(ms: Optional[int]) -> str:
    if not ms:
        return "-"
    return datetime.fromtimestamp(ms / 1000).strftime("%H:%M:%S")


def _client_row(c: Client) -> str:
    who = c.label or (c.account.user_name if c.account else None) or ("sandbox" if c.sandbox else "?")
    where = "sandbox" if c.sandbox else (f"place {c.game.place_id}" if c.game.place_id else "-")
    mem = f"{c.memory_bytes / 1048576:.0f} MiB" if c.memory_bytes else "-"
    extra = f"  ({c.end_reason})" if c.end_reason else ""
    return f"{c.id:>4}  {c.state:<9} {c.status:<11} {who:<20} {where:<16} {mem:>8}{extra}"


def _line(line: LogLine, show_client: bool = True) -> str:
    who = f"[{line.client}] " if show_client and line.client is not None else ""
    rep = f" (x{line.repeat})" if line.repeat > 1 else ""
    return f"{_time(line.ts)} {who}{line.level:<6} {line.text}{rep}"


def _print_job(job: Job, as_json: bool) -> int:
    if as_json:
        _out(job.raw)
    else:
        for run in job.clients:
            print(f"client {run.client}: {run.status}")
            for line in run.output:
                print(f"  {line.level:<6} {line.text}" + (f" (x{line.repeat})" if line.repeat > 1 else ""))
            if run.output_truncated:
                print("  ... output truncated")
            if run.error:
                print(f"  error: {run.error}")
            for value in run.values:
                print(f"  => {value.type}: {value.value}")
        if not job.done:
            print(f"(still running: {job.id}; rove-sdk jobs wait {job.id})")
    return EXIT_OK if job.done and all(r.ok for r in job.clients) else EXIT_ERROR


def _make(args: argparse.Namespace) -> Any:
    from ._client import Rove

    return Rove(api_key=args.key or None, base_url=args.base_url or None, timeout=args.timeout)


# ---------- commands ----------

def cmd_status(rove: Any, args: argparse.Namespace) -> int:
    s = rove.status()
    if args.json:
        _out(s.raw)
        return EXIT_OK
    print(f"key      {s.key.name} ({s.key.hint}) scopes: {', '.join(s.key.scopes)}")
    print(f"user     {s.user.name} (discord {s.user.discord_id})")
    if s.session.active:
        print(f"session  active: {s.session.running}/{s.session.max_clients} running, {s.session.clients} listed, idle after {s.session.idle_minutes} min")
    else:
        print("session  not linked: open play.rove.wtf signed in with Discord")
    print(f"server   {s.server.clients}/{s.server.max_clients} clients")
    return EXIT_OK


def cmd_clients(rove: Any, args: argparse.Namespace) -> int:
    action = args.action or "list"
    if action == "list":
        clients = rove.clients.list()
        if args.json:
            _out([c.raw for c in clients])
        elif not clients:
            print("no clients")
        else:
            print("  id  state     status      who                  where                memory")
            for c in clients:
                print(_client_row(c))
        return EXIT_OK
    if not args.ids:
        raise UsageError(f"clients {action} needs client ids")
    if action == "get":
        c = rove.clients.get(int(args.ids[0]))
        _out(c.raw) if args.json else print(_client_row(c))
        return EXIT_OK
    if action == "stop":
        which = "all" if args.ids == ["all"] else _ids(",".join(args.ids))
        stopped = rove.clients.stop(which)
        _out({"stopping": stopped}) if args.json else print(f"stopping: {', '.join(map(str, stopped)) or 'none'}")
        return EXIT_OK
    if action == "rejoin":
        r = rove.clients.rejoin(int(args.ids[0]), same_server=not args.other_server)
        _out(r.raw) if args.json else print(f"rejoining as client {r.client.id if r.client else '?'} (replaces {r.replaces}, same server: {r.same_server})")
        return EXIT_OK
    if action == "remove":
        if args.ids == ["ended"]:
            removed = rove.clients.remove_ended()
        else:
            removed = []
            for cid in args.ids:
                rove.clients.remove(int(cid))
                removed.append(int(cid))
        _out({"removed": removed}) if args.json else print(f"removed: {', '.join(map(str, removed)) or 'none'}")
        return EXIT_OK
    if action == "wait":
        c = rove.clients.wait_ready(int(args.ids[0]), timeout=args.wait_timeout)
        _out(c.raw) if args.json else print(_client_row(c))
        return EXIT_OK
    raise UsageError(f"unknown clients action {action!r}")


def cmd_launch(rove: Any, args: argparse.Namespace) -> int:
    accounts: List[Any] = [int(a) if a.isdigit() else a for a in (args.account or [])]
    kwargs: Dict[str, Any] = {}
    for name in ("minutes", "endless", "auto_rejoin", "physics", "lightweight", "lua_memory_mib"):
        value = getattr(args, name)
        if value is not None:
            kwargs[name] = value
    sandbox: Any = None
    if args.sandbox is not None:
        sandbox = True if args.sandbox == 1 else args.sandbox
    result = rove.clients.launch(
        args.place,
        accounts=accounts or None,
        sandbox=sandbox,
        job_id=args.job_id,
        private_link=args.private_link,
        server_mode=args.server_mode,
        stagger_seconds=args.stagger,
        wait=args.wait,
        wait_timeout=args.wait_timeout,
        **kwargs,
    )
    if args.json:
        _out(result.raw)
        return EXIT_OK
    print(f"batch {result.batch or '-'}: expecting {result.expected} client(s)")
    for c in result.clients:
        print(_client_row(c))
    if result.note and not args.wait:
        print(result.note)
    return EXIT_OK


def _read_source(args: argparse.Namespace) -> str:
    if args.code is not None:
        return str(args.code)
    if args.file in (None, "-"):
        if sys.stdin.isatty() and args.file is None:
            raise UsageError("give a script file, - for stdin, or -e CODE")
        return sys.stdin.read()
    with open(args.file, "r", encoding="utf-8") as f:
        return f.read()


def cmd_exec(rove: Any, args: argparse.Namespace) -> int:
    source = _read_source(args)
    job = rove.execute(source, _ids(args.clients), wait=not args.no_wait, timeout=args.wait_timeout)
    return _print_job(job, args.json)


def cmd_jobs(rove: Any, args: argparse.Namespace) -> int:
    job = rove.jobs.wait(args.job, timeout=args.wait_timeout) if args.action == "wait" else rove.jobs.get(args.job)
    return _print_job(job, args.json)


def cmd_logs(rove: Any, args: argparse.Namespace) -> int:
    levels = set(args.levels.split(",")) if args.levels else None
    client = int(args.client) if args.client is not None else None

    def show(line: LogLine) -> None:
        if levels is not None and line.level not in levels:
            return
        _out(line.raw) if args.json else print(_line(line, client is None), flush=True)

    if args.search:
        for i, line in enumerate(rove.logs.search_iter(args.search, client)):
            if args.limit and i >= args.limit:
                break
            show(line)
        return EXIT_OK
    if args.follow:
        for line in rove.logs.follow(client, after=args.after, tail=args.limit or 20, poll_interval=args.interval):
            show(line)
        return EXIT_OK
    if args.limit and args.after is None:
        for line in rove.logs.tail(client, args.limit):
            show(line)
        return EXIT_OK
    for line in rove.logs.iter(client, after=args.after or 0):
        show(line)
    return EXIT_OK


def cmd_events(rove: Any, args: argparse.Namespace) -> int:
    kinds = args.kinds.split(",") if args.kinds else None
    clients = [int(c) for c in args.clients.split(",")] if args.clients else None
    with rove.events(kinds=kinds, clients=clients, reconnect=not args.no_reconnect) as stream:
        for event in stream:
            _out(event.raw)
    return EXIT_OK


def cmd_accounts(rove: Any, args: argparse.Namespace) -> int:
    accounts = rove.accounts.list()
    if args.json:
        _out([a.raw for a in accounts])
    elif not accounts:
        print("no accounts (add them on play.rove.wtf)")
    else:
        for a in accounts:
            flag = " (expired)" if a.expired else ""
            print(f"{a.label:<24} {a.user_name:<22} {a.user_id:>12}  {a.id}{flag}")
    return EXIT_OK


def cmd_webhooks(rove: Any, args: argparse.Namespace) -> int:
    action = args.action or "list"
    if action == "list":
        hooks = rove.webhooks.list()
        if args.json:
            _out(hooks.raw)
        elif not len(hooks):
            print(f"no webhooks (up to {hooks.max})")
        else:
            for h in hooks:
                state = "paused" if h.disabled else (f"{h.failures} failures" if h.failures else "ok")
                print(f"{h.id}  {','.join(h.events):<10} {h.url}  [{state}]")
        return EXIT_OK
    if action == "create":
        if not args.target:
            raise UsageError("webhooks create URL")
        events = args.events.split(",") if args.events else None
        clients = [int(c) for c in args.clients.split(",")] if args.clients else None
        secret = os.environ.get(args.secret_env) if args.secret_env else None
        hook = rove.webhooks.create(args.target, events=events, clients=clients, secret=secret)
        if args.json:
            _out(hook.raw)
        else:
            print(f"created {hook.id} -> {hook.url} ({','.join(hook.events)})")
            if hook.secret:
                print(f"secret (shown once): {hook.secret}")
        return EXIT_OK
    if not args.target:
        raise UsageError(f"webhooks {action} WEBHOOK_ID")
    if action == "remove":
        rove.webhooks.remove(args.target)
        _out({"removed": args.target}) if args.json else print(f"removed {args.target}")
        return EXIT_OK
    if action == "test":
        r = rove.webhooks.test(args.target)
        if args.json:
            _out(r.raw)
        else:
            print(f"delivered: {r.delivered}  status: {r.status}  error: {r.error or '-'}  ({r.delivery})")
        return EXIT_OK if r.delivered else EXIT_ERROR
    raise UsageError(f"unknown webhooks action {action!r}")


def cmd_input(rove: Any, args: argparse.Namespace) -> int:
    c = rove.client(int(args.client))
    a = args.args
    what = args.action

    def need(n: int, usage: str) -> None:
        if len(a) < n:
            raise UsageError(f"input CLIENT {usage}")

    if what == "press":
        need(1, "press KEY [SECONDS]")
        result = c.press_key(a[0].split("+"), float(a[1]) if len(a) > 1 else 0.1)
    elif what == "hold":
        need(1, "hold KEY")
        result = c.hold_key(a[0].split("+"))
    elif what == "release":
        result = c.release_all() if not a else c.release_key(a[0].split("+"))
    elif what == "move":
        need(1, "move DIRECTION [SECONDS]")
        result = c.move(a[0], float(a[1]) if len(a) > 1 else 1.0)
    elif what == "jump":
        result = c.jump()
    elif what == "walk-to":
        need(3, "walk-to X Y Z [TIMEOUT]")
        result = c.walk_to(tuple(float(v) for v in a[:3]), timeout=float(a[3]) if len(a) > 3 else 20.0)
    elif what == "look-at":
        need(3, "look-at X Y Z")
        result = c.look_at(tuple(float(v) for v in a[:3]))
    elif what == "turn":
        need(1, "turn DEGREES")
        result = c.turn(float(a[0]))
    elif what == "click":
        need(2, "click X Y [left|right]")
        result = c.click(float(a[0]), float(a[1]), button=a[2] if len(a) > 2 else "left")
    elif what == "tap":
        need(2, "tap X Y")
        result = c.tap(float(a[0]), float(a[1]))
    elif what == "click-gui":
        need(1, "click-gui PATH")
        result = c.click_gui(a[0])
    elif what == "character":
        result = c.character()
    else:
        raise UsageError(f"unknown input action {what!r}")
    _out(result) if args.json else print(json.dumps(_default(result), default=_default, indent=2))
    return EXIT_OK


# ---------- the parser ----------

def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="rove-sdk", description="The Rove API from a shell (https://docs.rove.wtf/rove-api).")
    p.add_argument("--version", action="version", version=f"rove-sdk {__version__}")
    p.add_argument("--key", help="API key (better: set ROVE_API_KEY, so it stays out of your shell history)")
    p.add_argument("--base-url", help="API base URL (default $ROVE_API_URL or https://api.rove.wtf/api/v1)")
    p.add_argument("--timeout", type=float, default=None, help="seconds per request (default 30)")
    p.add_argument("--json", action="store_true", help="print JSON")
    sub = p.add_subparsers(dest="command", metavar="COMMAND")

    s = sub.add_parser("status", help="your key, session and the server's load")
    s.set_defaults(fn=cmd_status)

    s = sub.add_parser("clients", help="list, get, stop, rejoin, remove or wait for clients")
    s.add_argument("action", nargs="?", choices=["list", "get", "stop", "rejoin", "remove", "wait"])
    s.add_argument("ids", nargs="*", help="client ids (stop: or 'all'; remove: or 'ended')")
    s.add_argument("--other-server", action="store_true", help="rejoin: any server, not the same one")
    s.add_argument("--wait-timeout", type=float, default=120.0)
    s.set_defaults(fn=cmd_clients)

    s = sub.add_parser("launch", help="launch clients into a game, a server, a private server, or sandboxes")
    s.add_argument("--place", type=int, help="place id")
    s.add_argument("--account", action="append", help="account label, user name or Roblox user id (repeat for more)")
    s.add_argument("--sandbox", type=int, nargs="?", const=1, help="sandbox clients (count, default 1)")
    s.add_argument("--job-id", help="server id to join")
    s.add_argument("--private-link", help="a private server's share link")
    s.add_argument("--server-mode", choices=["any", "same", "spread"])
    s.add_argument("--stagger", type=int, help="seconds between accounts (0-60)")
    s.add_argument("--minutes", type=int)
    s.add_argument("--endless", action=argparse.BooleanOptionalAction, default=None)
    s.add_argument("--auto-rejoin", dest="auto_rejoin", action=argparse.BooleanOptionalAction, default=None)
    s.add_argument("--physics", action=argparse.BooleanOptionalAction, default=None)
    s.add_argument("--lightweight", action=argparse.BooleanOptionalAction, default=None)
    s.add_argument("--lua-memory-mib", dest="lua_memory_mib", type=int)
    s.add_argument("--wait", action="store_true", help="wait until the clients are ready (or gone)")
    s.add_argument("--wait-timeout", type=float, default=180.0)
    s.set_defaults(fn=cmd_launch)

    s = sub.add_parser("exec", help="run Luau from a file, stdin (-) or -e")
    s.add_argument("file", nargs="?", help="script file, or - for stdin")
    s.add_argument("-e", "--code", help="the script itself")
    s.add_argument("--clients", default="all", help="all, or ids like 1,2")
    s.add_argument("--no-wait", action="store_true", help="don't wait for the result")
    s.add_argument("--wait-timeout", type=float, default=60.0, help="seconds to wait for the result")
    s.set_defaults(fn=cmd_exec)

    s = sub.add_parser("jobs", help="a run's result")
    s.add_argument("action", choices=["get", "wait"])
    s.add_argument("job")
    s.add_argument("--wait-timeout", type=float, default=60.0)
    s.set_defaults(fn=cmd_jobs)

    s = sub.add_parser("logs", help="client output (paged, searched or followed)")
    s.add_argument("--client", help="one client id")
    s.add_argument("--after", type=int, help="lines after this seq")
    s.add_argument("--limit", type=int, help="the last N lines (with --follow: shown first)")
    s.add_argument("--follow", "-f", action="store_true", help="keep printing new lines")
    s.add_argument("--interval", type=float, default=1.0, help="--follow: seconds between polls")
    s.add_argument("--search", help="search the whole history")
    s.add_argument("--levels", help="only these levels, like print,warn,error")
    s.set_defaults(fn=cmd_logs)

    s = sub.add_parser("events", help="the event stream as JSON lines")
    s.add_argument("--kinds", help="client,output,job,batch")
    s.add_argument("--clients", help="ids like 1,2")
    s.add_argument("--no-reconnect", action="store_true")
    s.set_defaults(fn=cmd_events)

    s = sub.add_parser("accounts", help="your Roblox accounts")
    s.set_defaults(fn=cmd_accounts)

    s = sub.add_parser("webhooks", help="list, create, remove or test webhooks")
    s.add_argument("action", nargs="?", choices=["list", "create", "remove", "test"])
    s.add_argument("target", nargs="?", help="create: the URL; remove/test: the webhook id")
    s.add_argument("--events", help="client,job (default both)")
    s.add_argument("--clients", help="only these client ids, like 1,2")
    s.add_argument("--secret-env", help="create: read the secret from this environment variable (default: Rove makes one)")
    s.set_defaults(fn=cmd_webhooks)

    s = sub.add_parser("input", help="player input in a client: press, hold, release, move, jump, walk-to, look-at, turn, click, tap, click-gui, character")
    s.add_argument("client")
    s.add_argument("action")
    s.add_argument("args", nargs="*")
    s.set_defaults(fn=cmd_input)
    return p


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if not getattr(args, "fn", None):
        parser.print_help()
        return EXIT_USAGE
    try:
        rove = _make(args)
    except (RoveError, ValueError) as exc:
        print(f"rove-sdk: {exc}", file=sys.stderr)
        return EXIT_USAGE
    try:
        return int(args.fn(rove, args) or 0)
    except KeyboardInterrupt:
        return EXIT_INTERRUPTED
    except BrokenPipeError:
        # `rove-sdk events | head`: the reader went away. Point stdout at /dev/null so the
        # interpreter's last flush doesn't fail too ("Exception ignored ..." and exit status 120).
        try:
            os.dup2(os.open(os.devnull, os.O_WRONLY), sys.stdout.fileno())
        except (OSError, ValueError):
            pass
        return EXIT_OK
    except APIError as exc:
        print(f"rove-sdk: {exc}", file=sys.stderr)
        return EXIT_ERROR
    except RoveError as exc:
        print(f"rove-sdk: {exc}", file=sys.stderr)
        return EXIT_ERROR
    except (UsageError, ValueError, TypeError) as exc:
        print(f"rove-sdk: {exc}", file=sys.stderr)
        return EXIT_USAGE
    finally:
        rove.close()


if __name__ == "__main__":  # pragma: no cover
    sys.exit(main())
