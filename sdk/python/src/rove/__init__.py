"""The Rove SDK for Python: drive your Rove on the web from your own code.

::

    from rove import Rove

    rove = Rove()                                   # key from $ROVE_API_KEY
    launch = rove.clients.launch(sandbox=True, wait=True)
    job = rove.execute('print("hi") return 6 * 7')
    print(job.clients[0].value)                     # 42

    with rove.events(kinds=["client", "job"]) as stream:
        for event in stream:
            print(event.type)

Async code uses :class:`AsyncRove` the same way, with ``await``. Zero
dependencies; Python 3.9+. Docs: https://docs.rove.wtf/rove-api
"""

from ._async_client import AsyncClientHandle, AsyncRove
from ._client import ClientHandle, Rove
from ._streams import AsyncEventStream, EventStream
from ._version import __version__
from .errors import (
    APIError,
    AuthenticationError,
    BadRequestError,
    ClientEndedError,
    ConflictError,
    EventStreamError,
    InputError,
    JobError,
    JobTimeoutError,
    MCPError,
    NotFoundError,
    NotLinkedError,
    PayloadTooLargeError,
    PermissionDeniedError,
    RateLimitError,
    RejectedError,
    RequestTimeoutError,
    RoveConnectionError,
    RoveError,
    RoveTimeoutError,
    ServerError,
    SessionEndedError,
    SessionError,
    WaitTimeoutError,
    WebhookVerificationError,
)
from .events import (
    BatchEvent,
    ClientEvent,
    ClientsEvent,
    ClosingEvent,
    ConnectedEvent,
    DisconnectedEvent,
    Event,
    GapEvent,
    HelloEvent,
    JobEvent,
    OutputEvent,
    PongEvent,
    SessionEvent,
    UnknownEvent,
    parse_event,
)
from .input import CharacterState, ClickResult, JumpResult, KeyResult, LookResult, MoveResult, Vector3, WalkResult
from .mcp import MCPTool, MCPToolResult
from .models import (
    Account,
    ApiIndex,
    Batch,
    Client,
    ClientAccount,
    ClientRun,
    Game,
    Job,
    Key,
    LastDelivery,
    LaunchOptions,
    LaunchResult,
    LogLine,
    LogPage,
    RejoinResult,
    ReturnValue,
    ServerInfo,
    SessionInfo,
    Status,
    User,
    Webhook,
    WebhookList,
    WebhookTestResult,
)
from .webhooks import WebhookDelivery, sign_webhook, verify_webhook

__all__ = [
    "__version__",
    "Rove",
    "AsyncRove",
    "ClientHandle",
    "AsyncClientHandle",
    "EventStream",
    "AsyncEventStream",
    # errors
    "RoveError",
    "APIError",
    "BadRequestError",
    "AuthenticationError",
    "PermissionDeniedError",
    "NotFoundError",
    "ConflictError",
    "SessionError",
    "NotLinkedError",
    "SessionEndedError",
    "PayloadTooLargeError",
    "RejectedError",
    "RateLimitError",
    "ServerError",
    "RoveConnectionError",
    "RoveTimeoutError",
    "RequestTimeoutError",
    "JobTimeoutError",
    "WaitTimeoutError",
    "JobError",
    "ClientEndedError",
    "EventStreamError",
    "WebhookVerificationError",
    "InputError",
    "MCPError",
    # models
    "Account",
    "ApiIndex",
    "Batch",
    "Client",
    "ClientAccount",
    "ClientRun",
    "Game",
    "Job",
    "Key",
    "LastDelivery",
    "LaunchOptions",
    "LaunchResult",
    "LogLine",
    "LogPage",
    "RejoinResult",
    "ReturnValue",
    "ServerInfo",
    "SessionInfo",
    "Status",
    "User",
    "Webhook",
    "WebhookList",
    "WebhookTestResult",
    # events
    "Event",
    "HelloEvent",
    "SessionEvent",
    "ClientsEvent",
    "ClientEvent",
    "OutputEvent",
    "JobEvent",
    "BatchEvent",
    "GapEvent",
    "PongEvent",
    "ClosingEvent",
    "UnknownEvent",
    "ConnectedEvent",
    "DisconnectedEvent",
    "parse_event",
    # input helpers
    "Vector3",
    "KeyResult",
    "MoveResult",
    "JumpResult",
    "WalkResult",
    "LookResult",
    "ClickResult",
    "CharacterState",
    # webhooks, MCP
    "WebhookDelivery",
    "verify_webhook",
    "sign_webhook",
    "MCPTool",
    "MCPToolResult",
]
