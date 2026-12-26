import type { HttpClient, RequestOptions } from "../http.js";
import type { Account } from "../types.js";

/** `GET /accounts` (scope `accounts`): your Roblox accounts, by name only (never their sign-ins). Accounts are added in the web app. */
export class AccountsResource {
  /** @internal */
  constructor(private readonly http: HttpClient) {}

  /** In your order in Rove, then when they were added. */
  async list(options: RequestOptions = {}): Promise<Account[]> {
    const r = await this.http.request<{ accounts: Account[] }>({ ...options, method: "GET", path: "/accounts" });
    return r.data.accounts;
  }
}
