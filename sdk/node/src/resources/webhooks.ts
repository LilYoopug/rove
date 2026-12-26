import { NotFoundError } from "../errors.js";
import type { HttpClient, RequestOptions } from "../http.js";
import type { Webhook, WebhookList, WebhookTestResult } from "../types.js";
import { webhookBody, webhookId, type WebhookParams } from "../validate.js";

/**
 * Webhooks (scope `read`): Rove POSTs `client` changes and finished `job`s
 * to your HTTPS address, signed with the webhook's secret (check them with
 * `verifyWebhook`). Five per person; kept per Discord account, not per key.
 */
export class WebhooksResource {
  /** @internal */
  constructor(private readonly http: HttpClient) {}

  /** Your webhooks, oldest first (never their secrets), and how many you may have (`max`, 5). */
  async list(options: RequestOptions = {}): Promise<WebhookList> {
    const r = await this.http.request<WebhookList>({ ...options, method: "GET", path: "/webhooks" });
    return r.data;
  }

  /**
   * Registers a webhook. Leave `secret` out and Rove makes one: it is in the
   * answer (`webhook.secret`) this once only. A 6th throws
   * {@link ConflictError} `limit_reached`. Bursts of 20, one every 10 s.
   */
  async create(params: WebhookParams, options: RequestOptions = {}): Promise<Webhook> {
    const body = webhookBody(params);
    const r = await this.http.request<{ webhook: Webhook }>({ ...options, method: "POST", path: "/webhooks", body });
    return r.data.webhook;
  }

  /** Deletes a webhook (its pending retries stop). */
  async remove(id: string, options: RequestOptions = {}): Promise<void> {
    await this.http.request<void>({
      ...options,
      method: "DELETE",
      path: `/webhooks/${encodeURIComponent(webhookId(id))}`,
      onRetryError: (e) => (e instanceof NotFoundError && e.code === "webhook_not_found" ? { status: 204, data: undefined } : undefined),
    });
  }

  /** Sends it a `ping` now (no retries) and says what your server answered. Updates `failures` and `last_delivery`. Bursts of 3, one every 5 s. */
  async test(id: string, options: RequestOptions = {}): Promise<WebhookTestResult> {
    const r = await this.http.request<WebhookTestResult>({
      ...options,
      method: "POST",
      path: `/webhooks/${encodeURIComponent(webhookId(id))}/test`,
      // The server waits up to 10 s for your endpoint (5 s to connect).
      timeout: options.timeout ?? Math.max(this.http.config.timeout, 20_000),
    });
    return r.data;
  }
}
