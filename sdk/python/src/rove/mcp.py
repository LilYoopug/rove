"""Rove's MCP endpoint (``POST /mcp``), with the same key.

The MCP server exposes Rove AI's tools (80 with every scope): joining
private servers, ``walk_to``, ``click_gui``, ``read_gui``, ``list_servers``
and more. It is JSON-RPC 2.0 over stateless HTTP: every POST carries the key
and gets one JSON answer, and it keeps the API's limits and scopes.

``rove.mcp.call_tool(name, arguments)`` calls one tool. The SDK also uses it
for the one launch the REST API can't do: ``clients.launch(private_link=...)``
(the REST launch never carries a private-server link).
"""

from __future__ import annotations

import itertools
import re
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any, Dict, List, Mapping, Optional

from ._base import Op
from .errors import MCPError

if TYPE_CHECKING:  # pragma: no cover
    from ._async_transport import AsyncTransport
    from ._transport import SyncTransport

__all__ = ["MCP", "AsyncMCP", "MCPTool", "MCPToolResult", "PROTOCOL_VERSION"]

#: The protocol version the SDK speaks (Rove accepts 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05).
PROTOCOL_VERSION = "2025-06-18"
#: A tool call holds at most ~45 s before answering with a task id.
TOOL_HOLD = 50.0
_ids = itertools.count(1)


@dataclass(frozen=True)
class MCPTool:
    """A tool from ``tools/list``."""

    name: str
    title: str = ""
    description: str = ""
    input_schema: Dict[str, Any] = field(default_factory=dict, repr=False)
    annotations: Dict[str, Any] = field(default_factory=dict, repr=False)

    @classmethod
    def from_dict(cls, d: Mapping[str, Any]) -> "MCPTool":
        return cls(
            name=str(d.get("name") or ""),
            title=str(d.get("title") or ""),
            description=str(d.get("description") or ""),
            input_schema=dict(d.get("inputSchema") or {}),
            annotations=dict(d.get("annotations") or {}),
        )


@dataclass(frozen=True)
class MCPToolResult:
    """A tool's answer: ``text`` for a model, ``data`` (``structuredContent``) for code."""

    text: str = ""
    data: Any = None
    is_error: bool = False
    raw: Dict[str, Any] = field(default_factory=dict, repr=False)

    @classmethod
    def from_dict(cls, d: Mapping[str, Any]) -> "MCPToolResult":
        content = d.get("content") or []
        texts = [c.get("text", "") for c in content if isinstance(c, dict) and c.get("type") == "text"]
        return cls(text="\n".join(t for t in texts if isinstance(t, str)), data=d.get("structuredContent"), is_error=bool(d.get("isError")), raw=dict(d))

    @property
    def task_id(self) -> Optional[str]:
        """Set when the call took over ~45 s and keeps running: poll with ``get_task``."""
        if isinstance(self.data, dict):
            value = self.data.get("task_id")
            if isinstance(value, str):
                return value
        return None


def _rpc_op(config: Any, method: str, params: Optional[Mapping[str, Any]], timeout: float) -> "Op[Any]":
    endpoint, path = config.mcp_endpoint()
    body: Dict[str, Any] = {"jsonrpc": "2.0", "id": next(_ids), "method": method}
    if params is not None:
        body["params"] = dict(params)
    return Op(
        "POST",
        path,
        json=body,
        absolute=True,
        endpoint=endpoint,
        idempotent=method in ("tools/list", "ping", "initialize", "prompts/list", "resources/list"),
        timeout=timeout,
        headers={"Accept": "application/json, text/event-stream", "MCP-Protocol-Version": PROTOCOL_VERSION},
    )


def _rpc_result(response: Any) -> Any:
    value = response.json()
    if not isinstance(value, dict):
        raise MCPError("the MCP endpoint answered something that isn't JSON-RPC")
    if isinstance(value.get("error"), dict):
        err = value["error"]
        raise MCPError(str(err.get("message") or "MCP error"), rpc_code=err.get("code"), data=err.get("data"))
    return value.get("result")


def _tool_result(result: Any, name: str, raise_on_error: bool) -> MCPToolResult:
    out = MCPToolResult.from_dict(result if isinstance(result, dict) else {})
    if out.is_error and raise_on_error:
        raise MCPError(f"{name}: {out.text or 'the tool failed'}", data=out.data)
    return out


_CLIENT_IDS = re.compile(r"Client ids? ([0-9][0-9, ]*)")


def launched_ids(text: str) -> List[int]:
    """Client ids from a launch tool's answer ("... Client ids 4, 5. Joining takes ...")."""
    match = _CLIENT_IDS.search(text or "")
    if not match:
        return []
    return [int(x) for x in re.findall(r"\d+", match.group(1))]


class MCP:
    """Blocking MCP client: ``rove.mcp``."""

    def __init__(self, transport: "SyncTransport") -> None:
        self._t = transport

    def request(self, method: str, params: Optional[Mapping[str, Any]] = None, *, timeout: float = TOOL_HOLD + 15) -> Any:
        """One JSON-RPC call; returns its ``result`` or raises :class:`~rove.errors.MCPError`."""
        return _rpc_result(self._t.send(_rpc_op(self._t.config, method, params, timeout)))

    def initialize(self, client_name: str = "rove-sdk-python") -> Dict[str, Any]:
        from ._version import __version__

        result = self.request("initialize", {"protocolVersion": PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": client_name, "version": __version__}})
        return dict(result) if isinstance(result, dict) else {}

    def list_tools(self) -> List[MCPTool]:
        result = self.request("tools/list") or {}
        return [MCPTool.from_dict(t) for t in result.get("tools") or [] if isinstance(t, dict)]

    def call_tool(self, name: str, arguments: Optional[Mapping[str, Any]] = None, *, raise_on_error: bool = True) -> MCPToolResult:
        """Call one tool. With ``raise_on_error`` a failed tool (``isError``) raises :class:`~rove.errors.MCPError`."""
        result = self.request("tools/call", {"name": name, "arguments": dict(arguments or {})})
        return _tool_result(result, name, raise_on_error)


class AsyncMCP:
    """asyncio MCP client: ``arove.mcp``."""

    def __init__(self, transport: "AsyncTransport") -> None:
        self._t = transport

    async def request(self, method: str, params: Optional[Mapping[str, Any]] = None, *, timeout: float = TOOL_HOLD + 15) -> Any:
        return _rpc_result(await self._t.send(_rpc_op(self._t.config, method, params, timeout)))

    async def initialize(self, client_name: str = "rove-sdk-python") -> Dict[str, Any]:
        from ._version import __version__

        result = await self.request("initialize", {"protocolVersion": PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": client_name, "version": __version__}})
        return dict(result) if isinstance(result, dict) else {}

    async def list_tools(self) -> List[MCPTool]:
        result = await self.request("tools/list") or {}
        return [MCPTool.from_dict(t) for t in result.get("tools") or [] if isinstance(t, dict)]

    async def call_tool(self, name: str, arguments: Optional[Mapping[str, Any]] = None, *, raise_on_error: bool = True) -> MCPToolResult:
        result = await self.request("tools/call", {"name": name, "arguments": dict(arguments or {})})
        return _tool_result(result, name, raise_on_error)
