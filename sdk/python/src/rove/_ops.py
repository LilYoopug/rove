"""Every API route as an :class:`~rove._base.Op`: path, body, retry safety and the parser.

The sync and async clients both build their requests here, so validation and
parsing exist once. Validation mirrors the server's own rules for the routes
whose rate-limit bucket is spent *before* the body is checked (``POST
/clients`` and ``POST /webhooks``), so a mistake costs no token.
"""

from __future__ import annotations

import math
import re
import unicodedata
from typing import Any, Dict, List, Mapping, Optional, Sequence, Union
from urllib.parse import quote

from ._base import Op, Response
from .models import (
    Account,
    ApiIndex,
    Client,
    Job,
    LaunchOptions,
    LaunchResult,
    LogPage,
    RejoinResult,
    Status,
    Webhook,
    WebhookList,
    WebhookTestResult,
    client_id_of,
)

ClientRef = Any  # int | Client | ClientHandle
Targets = Union[str, int, Sequence[Any], Any]

MAX_SCRIPT_BYTES = 1024 * 1024
JOB_ID = re.compile(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")
WEBHOOK_ID = re.compile(r"^wh_[0-9a-f]{11}$")
OPTION_KEYS = ("minutes", "endless", "auto_rejoin", "physics", "lightweight", "lua_memory_mib")
SERVER_MODES = ("any", "same", "spread")
WEBHOOK_EVENTS = ("client", "job")
#: How long the server holds POST /execute at most (seconds).
EXECUTE_MAX_WAIT = 60.0
#: Extra read time on top of what the server may hold a request.
HOLD_MARGIN = 15.0


def _json(response: Response) -> Dict[str, Any]:
    value = response.json()
    return value if isinstance(value, dict) else {}


def _is_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _segment(value: str) -> str:
    """An id as one path segment, percent-encoded: an odd id gets the API's 404, not a broken request."""
    return quote(value, safe="")


def _utf8_len(text: str) -> int:
    """Length as the server counts it (Rust ``str::len``: UTF-8 bytes)."""
    return len(text.encode("utf-8", "surrogatepass"))


# ---------- index, status ----------

def index() -> Op[ApiIndex]:
    return Op("GET", "", auth=False, parse=lambda r: ApiIndex.from_dict(_json(r)))


def status() -> Op[Status]:
    return Op("GET", "/status", parse=lambda r: Status.from_dict(_json(r)))


# ---------- clients ----------

def clients_list() -> Op[List[Client]]:
    return Op("GET", "/clients", parse=lambda r: [Client.from_dict(c) for c in _json(r).get("clients") or [] if isinstance(c, dict)])


def client_get(client: ClientRef) -> Op[Client]:
    cid = client_id_of(client)
    return Op("GET", f"/clients/{cid}", parse=lambda r: Client.from_dict(_json(r).get("client") or {}))


def targets_value(clients: Targets) -> Any:
    """``"all"``, one id, or a list of ids (1-50), as the API takes them."""
    if isinstance(clients, str):
        if clients != "all":
            raise ValueError('clients is "all", a client id, or a list of client ids')
        return "all"
    if _is_int(clients) or hasattr(clients, "id"):
        return client_id_of(clients)
    if isinstance(clients, (list, tuple, set, frozenset)) or hasattr(clients, "__iter__"):
        ids = [client_id_of(c) for c in clients]
        if not ids:
            raise ValueError("name at least one client")
        if len(ids) > 50:
            raise ValueError("at most 50 clients in one request")
        return ids
    raise TypeError('clients is "all", a client id, or a list of client ids')


def launch(
    place_id: Optional[int] = None,
    *,
    account: Optional[Union[str, int]] = None,
    accounts: Optional[Sequence[Union[str, int]]] = None,
    sandbox: Union[bool, int, None] = None,
    job_id: Optional[str] = None,
    server_mode: Optional[str] = None,
    stagger_seconds: Optional[int] = None,
    options: Union[LaunchOptions, Mapping[str, Any], None] = None,
    **option_kwargs: Any,
) -> Op[LaunchResult]:
    body: Dict[str, Any] = {}
    count = 0
    if sandbox is not None and sandbox is not False:
        if sandbox is True:
            count = 1
            body["sandbox"] = True
        elif _is_int(sandbox) and 1 <= sandbox <= 8:
            count = sandbox
            body["sandbox"] = sandbox
        else:
            raise ValueError("sandbox is True or a count from 1 to 8")
    if account is not None and accounts is not None:
        raise ValueError('name the account with "account" (one) or "accounts" (a list), not both')
    names: List[Union[str, int]] = []
    if account is not None:
        if not isinstance(account, (str, int)) or isinstance(account, bool):
            raise TypeError("account is a label (str) or a Roblox user id (int)")
        names = [account]
    elif accounts is not None:
        if isinstance(accounts, (str, bytes)):
            raise TypeError("accounts is a list; for one account use account=")
        names = list(accounts)
        for name in names:
            if not isinstance(name, (str, int)) or isinstance(name, bool):
                raise TypeError("each account is a label (str) or a Roblox user id (int)")
    names = [n for n in names if str(n).strip()]
    if len(names) > 20:
        raise ValueError("at most 20 accounts in one launch")
    if count:
        if place_id is not None or names:
            raise ValueError("a sandbox runs no game and no account; leave out place_id and account")
        if job_id is not None:
            raise ValueError("a sandbox joins no server; leave out job_id")
    else:
        if place_id is None:
            raise ValueError("say which game: place_id (or sandbox=True)")
        if not _is_int(place_id) or place_id <= 0:
            raise ValueError("place_id is a positive integer")
        body["place_id"] = place_id
        if not names:
            raise ValueError('say which account: account="<label or user id>"')
        if account is not None:
            body["account"] = account
        else:
            body["accounts"] = names
    if job_id is not None:
        if not isinstance(job_id, str) or not JOB_ID.match(job_id):
            raise ValueError("job_id is a server id: 8-4-4-4-12 hexadecimal digits")
        body["job_id"] = job_id
    if server_mode is not None:
        if server_mode not in SERVER_MODES:
            raise ValueError("server_mode is any, same or spread")
        body["server_mode"] = server_mode
    if stagger_seconds is not None:
        if not _is_int(stagger_seconds) or stagger_seconds < 0:
            raise ValueError("stagger_seconds is a whole number of seconds, 0-60")
        body["stagger_seconds"] = min(stagger_seconds, 60)
    opts = launch_options(options, option_kwargs)
    if opts:
        body["options"] = opts
    return Op("POST", "/clients", json=body, idempotent=False, timeout=HOLD_MARGIN, parse=lambda r: LaunchResult.from_dict(_json(r)))


def launch_options(options: Union[LaunchOptions, Mapping[str, Any], None], extra: Mapping[str, Any]) -> Dict[str, Any]:
    unknown = set(extra) - set(OPTION_KEYS)
    if unknown:
        raise TypeError(f"unknown launch option(s): {', '.join(sorted(unknown))}")
    merged: Dict[str, Any] = {}
    if isinstance(options, LaunchOptions):
        merged.update(options.to_dict())
    elif isinstance(options, Mapping):
        bad = set(options) - set(OPTION_KEYS)
        if bad:
            raise TypeError(f"unknown launch option(s): {', '.join(sorted(bad))}")
        merged.update({k: v for k, v in options.items() if v is not None})
    elif options is not None:
        raise TypeError("options is a LaunchOptions or a dict")
    merged.update({k: v for k, v in extra.items() if v is not None})
    for key in ("endless", "auto_rejoin", "physics", "lightweight"):
        if key in merged and not isinstance(merged[key], bool):
            raise TypeError(f"options.{key} is True or False")
    if "minutes" in merged and (not _is_int(merged["minutes"]) or not 1 <= merged["minutes"] <= 60):
        raise ValueError("options.minutes is 1 to 60 (or set endless=True)")
    if "lua_memory_mib" in merged and (not _is_int(merged["lua_memory_mib"]) or not 8 <= merged["lua_memory_mib"] <= 512):
        raise ValueError("options.lua_memory_mib is 8 to 512")
    return merged


def client_stop(client: ClientRef) -> Op[List[int]]:
    cid = client_id_of(client)
    # Stopping is a no-op on a stopped client, so repeating it is safe.
    return Op("POST", f"/clients/{cid}/stop", json={}, idempotent=True, parse=lambda r: [int(i) for i in _json(r).get("stopping") or []])


def clients_stop(clients: Targets) -> Op[List[int]]:
    value = targets_value(clients)
    return Op(
        "POST",
        "/clients/stop",
        json={"clients": value},
        # Repeating "all" after a stop that went through would answer 409 no_clients.
        idempotent=value != "all",
        parse=lambda r: [int(i) for i in _json(r).get("stopping") or []],
    )


def client_rejoin(client: ClientRef, same_server: bool = True) -> Op[RejoinResult]:
    cid = client_id_of(client)
    if not isinstance(same_server, bool):
        raise TypeError("same_server is True or False")
    # The server may wait up to 10 s for the old client to end, then ~4 s for the new one.
    return Op(
        "POST",
        f"/clients/{cid}/rejoin",
        json={"same_server": same_server},
        idempotent=False,
        timeout=HOLD_MARGIN + 15,
        parse=lambda r: RejoinResult.from_dict(_json(r)),
    )


def client_remove(client: ClientRef) -> Op[None]:
    cid = client_id_of(client)
    return Op("DELETE", f"/clients/{cid}", parse=lambda r: None)


# ---------- execute, jobs ----------

def execute(source: str, clients: Targets = "all", *, wait: bool = True, timeout: Optional[float] = None) -> Op[Job]:
    if not isinstance(source, str):
        raise TypeError("source is the Luau to run, as a str")
    if not source.strip():
        raise ValueError("the script is empty")
    if len(source.encode("utf-8")) > MAX_SCRIPT_BYTES:
        raise ValueError("scripts are limited to 1 MiB")
    body: Dict[str, Any] = {"source": source, "clients": targets_value(clients), "wait": bool(wait)}
    hold = 0.0
    if timeout is not None:
        if isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or not math.isfinite(timeout) or not 0 <= timeout <= EXECUTE_MAX_WAIT:
            raise ValueError("timeout is 0 to 60 seconds")
        body["timeout"] = timeout
        hold = float(timeout) if wait else 0.0
    elif wait:
        hold = 15.0
    return Op("POST", "/execute", json=body, idempotent=False, timeout=hold + HOLD_MARGIN, parse=lambda r: Job.from_dict(_json(r)))


def job_get(job_id: str) -> Op[Job]:
    if not isinstance(job_id, str) or not job_id.strip() or job_id in (".", ".."):
        raise ValueError("a job id looks like job_0123456789abcdef")
    return Op("GET", f"/jobs/{_segment(job_id)}", parse=lambda r: Job.from_dict(_json(r)))


# ---------- logs ----------

def logs(client: Optional[ClientRef] = None, *, after: Optional[int] = None, limit: Optional[int] = None) -> Op[LogPage]:
    query: Dict[str, Any] = {}
    if client is not None:
        query["client"] = client_id_of(client)
    if after is not None:
        if not _is_int(after) or after < 0:
            raise ValueError("after is a line's seq number (0 or more)")
        query["after"] = after
    if limit is not None:
        if not _is_int(limit) or not 1 <= limit <= 1000:
            raise ValueError("limit is 1 to 1000")
        query["limit"] = limit
    return Op("GET", "/logs", query=query, parse=lambda r: LogPage.from_dict(_json(r)))


def logs_search(q: str, client: Optional[ClientRef] = None, *, before: Optional[int] = None, limit: Optional[int] = None) -> Op[LogPage]:
    if not isinstance(q, str) or not q:
        raise ValueError("say what to search for")
    if _utf8_len(q) > 500:
        raise ValueError("searches are limited to 500 bytes (UTF-8)")
    query: Dict[str, Any] = {"q": q}
    if client is not None:
        query["client"] = client_id_of(client)
    if before is not None:
        if not _is_int(before) or before < 0:
            raise ValueError("before is a line's seq number")
        query["before"] = before
    if limit is not None:
        if not _is_int(limit) or not 1 <= limit <= 1000:
            raise ValueError("limit is 1 to 1000")
        query["limit"] = limit
    return Op("GET", "/logs", query=query, parse=lambda r: LogPage.from_dict(_json(r)))


# ---------- accounts ----------

def accounts_list() -> Op[List[Account]]:
    return Op("GET", "/accounts", parse=lambda r: [Account.from_dict(a) for a in _json(r).get("accounts") or [] if isinstance(a, dict)])


# ---------- webhooks ----------

def webhooks_list() -> Op[WebhookList]:
    return Op("GET", "/webhooks", parse=lambda r: WebhookList.from_dict(_json(r)))


def webhook_create(
    url: str,
    *,
    events: Optional[Sequence[str]] = None,
    clients: Optional[Sequence[ClientRef]] = None,
    secret: Optional[str] = None,
) -> Op[Webhook]:
    if not isinstance(url, str) or not url.strip():
        raise ValueError('send the address as url, like "https://example.com/rove-hook"')
    url = url.strip()  # the server trims it too
    if _utf8_len(url) > 2000:
        raise ValueError("a webhook address is at most 2000 bytes")
    if not re.match(r"^https?://", url, re.I):
        raise ValueError("webhook addresses must start with https://")
    body: Dict[str, Any] = {"url": url}
    if events is not None:
        if isinstance(events, str):
            raise TypeError('events is a list, like ["client", "job"]')
        evs = list(events)
        if not evs:
            raise ValueError("pick at least one event")
        for e in evs:
            if e not in WEBHOOK_EVENTS:
                raise ValueError(f"there is no webhook event {e!r}; events are client, job (output is on the event stream only)")
        body["events"] = evs
    if clients is not None:
        body["clients"] = [client_id_of(c) for c in clients]
    if secret is not None:
        if not isinstance(secret, str):
            raise TypeError("secret is a str")
        # As the server checks it: 16-256 bytes of UTF-8, no control character (C0, DEL or C1).
        if not 16 <= _utf8_len(secret) <= 256:
            raise ValueError("secret is 16 to 256 bytes (UTF-8)")
        if any(unicodedata.category(ch) == "Cc" for ch in secret):
            raise ValueError("secret holds a control character")
        body["secret"] = secret
    return Op("POST", "/webhooks", json=body, idempotent=False, timeout=HOLD_MARGIN, parse=lambda r: Webhook.from_dict(_json(r).get("webhook") or {}))


def _webhook_id(webhook: Any) -> str:
    ident = webhook if isinstance(webhook, str) else getattr(webhook, "id", None)
    if not isinstance(ident, str) or not ident:
        raise TypeError("expected a webhook id (wh_...) or a Webhook")
    if not ident.strip() or ident in (".", ".."):
        raise ValueError(f"not a webhook id: {ident!r}")
    return _segment(ident)


def webhook_remove(webhook: Any) -> Op[None]:
    return Op("DELETE", f"/webhooks/{_webhook_id(webhook)}", parse=lambda r: None)


def webhook_test(webhook: Any) -> Op[WebhookTestResult]:
    # A test sends a real ping; never repeat it on our own. The server may take 5 s to look the
    # address up and 10 s more for your server to answer.
    return Op("POST", f"/webhooks/{_webhook_id(webhook)}/test", json={}, idempotent=False, timeout=HOLD_MARGIN + 15, parse=lambda r: WebhookTestResult.from_dict(_json(r)))


# ---------- account names, as the server matches them ----------

def pick_accounts(accounts: Sequence[Account], wanted: Sequence[Union[str, int]]) -> List[Account]:
    """The accounts a launch naming ``wanted`` means, by the server's rules
    (exactly one match each, duplicates collapsed)."""
    from .errors import BadRequestError, NotFoundError, RejectedError

    picked: List[Account] = []
    for name in wanted:
        hits = [a for a in accounts if a.matches(name)]
        if not hits:
            raise NotFoundError(f'You have no account called "{name}"', status=404, code="account_not_found")
        if len(hits) > 1:
            raise BadRequestError(f'More than one account matches "{name}"; use its user id', status=400, code="bad_request")
        if hits[0].expired:
            raise RejectedError(f'The account "{name}" needs signing in again (on play.rove.wtf)', status=422, code="rejected")
        if hits[0] not in picked:
            picked.append(hits[0])
    return picked


ACCOUNT_ID = re.compile(r"^[0-9a-f]{32}$")
