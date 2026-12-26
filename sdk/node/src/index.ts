// rove-sdk: the Node.js SDK for the Rove API (https://docs.rove.wtf/rove-api).
import { Rove } from "./client.js";
export { Rove, EventsResource, type RoveOptions } from "./client.js";
export default Rove;
export { VERSION, DEFAULT_BASE_URL } from "./version.js";
export type { RequestOptions, FetchLike, FetchInit, FetchResponse } from "./http.js";
export {
  RoveError,
  BadRequestError,
  ValidationError,
  AuthenticationError,
  ForbiddenError,
  NotFoundError,
  ConflictError,
  NotLinkedError,
  SessionEndedError,
  PayloadTooLargeError,
  RejectedError,
  RateLimitError,
  ServerError,
  TimeoutError,
  JobTimeoutError,
  ConnectionError,
  ExecutionError,
  ClientEndedError,
  WebhookVerificationError,
  errorFromResponse,
  type RoveErrorOptions,
} from "./errors.js";
export type * from "./types.js";
export {
  EventStream,
  type EventStreamOptions,
  type ReconnectOptions,
  type StreamCloseInfo,
  type StreamDisconnectInfo,
  type StreamEventMap,
  type StreamOpenInfo,
  type StreamReconnectInfo,
  type WebSocketOption,
} from "./events.js";
export type { WebSocketConstructor } from "./ws/types.js";
export {
  ClientHandle,
  type CharacterInfo,
  type ClickGuiOptions,
  type ClickOptions,
  type ClickResult,
  type FaceOptions,
  type FaceResult,
  type FiredSignal,
  type JumpOptions,
  type JumpResult,
  type KeyOptions,
  type KeyResult,
  type MoveOptions,
  type MoveResult,
  type Target,
  type WaitOptions,
  type WalkOptions,
  type WalkResult,
} from "./handle.js";
export { ClientsResource, matchAccount, type LaunchAndWaitOptions, type PrivateServerLaunch, type PrivateServerParams } from "./resources/clients.js";
export { JobsResource, type ExecuteOptions, type WaitJobOptions } from "./resources/jobs.js";
export { LogsResource, type FollowLogsOptions, type IterateLogsOptions, type ListLogsOptions, type SearchLogsOptions } from "./resources/logs.js";
export { AccountsResource } from "./resources/accounts.js";
export { WebhooksResource } from "./resources/webhooks.js";
export { McpResource, McpError, type CallToolOptions, type McpTool, type McpToolResult } from "./mcp.js";
export type { ClientSelector, LaunchClientOptions, LaunchParams, WebhookParams } from "./validate.js";
export {
  verifyWebhook,
  isValidWebhook,
  signWebhook,
  webhookSignature,
  WEBHOOK_HEADERS,
  type HeadersLike,
  type RawBody,
  type VerifyWebhookOptions,
} from "./webhook.js";
export { luauString, luauToJs } from "./luau.js";
export { keyName, parsePath, DIRECTIONS } from "./input.js";
