import { ConnectionError, RateLimitError, ServerError, TimeoutError, ValidationError } from "../errors.js";
import type { HttpClient, RequestOptions } from "../http.js";
import { sleep } from "../http.js";
import type { LogLevel, LogLine, LogPage, LogSearchPage } from "../types.js";
import { isClientId, utf8Length } from "../validate.js";

export interface ListLogsOptions extends RequestOptions {
  /** One client (default: every client of the session). An unknown id gives no lines, not a 404. */
  client?: number | undefined;
  /** Lines after this seq (default 0). */
  after?: number | undefined;
  /** 1-1000 (default 200). */
  limit?: number | undefined;
}

export interface SearchLogsOptions extends RequestOptions {
  client?: number | undefined;
  /** Only hits older than this seq (to page back: the lowest seq of the last page). */
  before?: number | undefined;
  /** The server returns at most 200 hits whatever this says. */
  limit?: number | undefined;
}

export interface IterateLogsOptions extends RequestOptions {
  client?: number | undefined;
  after?: number | undefined;
  /** Lines per request, 1-1000 (default 1000). */
  pageSize?: number | undefined;
  /** Only these levels (filtered here). */
  levels?: readonly LogLevel[] | undefined;
}

export interface FollowLogsOptions extends IterateLogsOptions {
  /**
   * Where to start: lines after this seq. Leave it out to start at the end
   * of what is there now (after giving the last `tail` lines).
   */
  after?: number | undefined;
  /** With no `after`: how many of the latest lines to give first (default 0). */
  tail?: number | undefined;
  /** ms between polls once caught up (default 1000). */
  interval?: number | undefined;
}

function checkQuery(o: { client?: number | undefined; after?: number | undefined; limit?: number | undefined; before?: number | undefined }) {
  if (o.client !== undefined && !isClientId(o.client)) throw new ValidationError("A client id is a number, like 3", "client");
  if (o.after !== undefined && (!Number.isSafeInteger(o.after) || o.after < 0)) throw new ValidationError("after is a line's seq number", "after");
  if (o.before !== undefined && (!Number.isSafeInteger(o.before) || o.before < 0)) throw new ValidationError("before is a line's seq number", "before");
  if (o.limit !== undefined && (!Number.isInteger(o.limit) || o.limit < 1 || o.limit > 1000)) throw new ValidationError("limit is 1 to 1000", "limit");
}

function transient(e: unknown): boolean {
  return e instanceof ConnectionError || e instanceof TimeoutError || e instanceof ServerError || e instanceof RateLimitError;
}

/**
 * `GET /logs`: what clients printed. Seq numbers are session-wide and have
 * gaps. Paging reads the newest 5000 lines of the session (2000 per client);
 * search reads the whole history on disk.
 */
export class LogsResource {
  /** @internal */
  constructor(private readonly http: HttpClient) {}

  /** One page, oldest first. Page with `after: page.next` until `more` is false (a page can be short, even empty, while `more` is true). */
  async list(options: ListLogsOptions = {}): Promise<LogPage> {
    checkQuery(options);
    const { client, after, limit, ...req } = options;
    const r = await this.http.request<LogPage>({ ...req, method: "GET", path: "/logs", query: { client, after, limit } });
    return r.data;
  }

  /**
   * Searches the full history (plain text, any case, up to 500 bytes of UTF-8),
   * newest first, at most 200 hits. For older hits, search again with
   * `before` = the lowest seq returned; stop on an empty page.
   */
  async search(query: string, options: SearchLogsOptions = {}): Promise<LogSearchPage> {
    if (typeof query !== "string" || query === "") throw new ValidationError("Say what to search for", "query");
    // The server counts bytes of UTF-8: "é" is two.
    if (utf8Length(query) > 500) throw new ValidationError("Searches are limited to 500 characters (UTF-8 bytes)", "query");
    checkQuery(options);
    const { client, before, limit, ...req } = options;
    const r = await this.http.request<LogSearchPage>({ ...req, method: "GET", path: "/logs", query: { q: query, client, before, limit } });
    return r.data;
  }

  /** Every search hit, newest first, paging back with `before` until none are left. */
  async *searchAll(query: string, options: Omit<SearchLogsOptions, "before"> & { max?: number | undefined } = {}): AsyncIterableIterator<LogLine> {
    let before: number | undefined;
    let n = 0;
    const max = options.max ?? Infinity;
    for (;;) {
      const { max: _max, ...rest } = options;
      const page = await this.search(query, { ...rest, ...(before !== undefined ? { before } : {}) });
      if (page.lines.length === 0) return;
      let lowest = Infinity;
      for (const l of page.lines) {
        lowest = Math.min(lowest, l.seq);
        yield l;
        if (++n >= max) return;
      }
      if (before !== undefined && lowest >= before) return;
      before = lowest;
    }
  }

  /** Every line after `after`, oldest first, across pages, until the end of what is there now. */
  async *iterate(options: IterateLogsOptions = {}): AsyncIterableIterator<LogLine> {
    const { pageSize = 1000, levels, after: start = 0, client, ...req } = options;
    let after = start;
    for (;;) {
      const page = await this.list({ ...req, ...(client !== undefined ? { client } : {}), after, limit: pageSize });
      for (const l of page.lines) if (!levels || levels.includes(l.level)) yield l;
      if (!page.more || page.next <= after) return;
      after = page.next;
    }
  }

  /** The seq to follow from: the last line there now (0 when there are none). */
  async latestSeq(options: { client?: number | undefined } & RequestOptions = {}): Promise<number> {
    let after = 0;
    for (;;) {
      const page = await this.list({ ...options, after, limit: 1000 });
      if (!page.more || page.next <= after) return Math.max(after, page.next);
      after = page.next;
    }
  }

  /**
   * Follows the console like `tail -f`: yields lines as they come, polling
   * every `interval` ms once caught up, until `signal` aborts (or you break
   * out of the loop). Network trouble and 5xx/429 answers are waited out;
   * other errors (a revoked key, the session ending) end it with that error.
   * More than 5000 new lines between two polls can't all be read back.
   */
  async *follow(options: FollowLogsOptions = {}): AsyncIterableIterator<LogLine> {
    const { interval = 1000, tail = 0, levels, pageSize = 1000, client, signal, ...req } = options;
    const base = { ...req, ...(client !== undefined ? { client } : {}), ...(signal ? { signal } : {}) };
    const want = (l: LogLine) => !levels || levels.includes(l.level);
    let after = options.after;
    if (after === undefined) {
      const ring: LogLine[] = [];
      let a = 0;
      for (;;) {
        const page = await this.list({ ...base, after: a, limit: 1000 });
        if (tail > 0) {
          for (const l of page.lines) if (want(l)) ring.push(l);
          if (ring.length > tail) ring.splice(0, ring.length - tail);
        }
        if (!page.more || page.next <= a) {
          a = Math.max(a, page.next);
          break;
        }
        a = page.next;
      }
      for (const l of ring) yield l;
      after = a;
    }
    let wait = interval;
    for (;;) {
      if (signal?.aborted) return;
      let page: LogPage;
      try {
        page = await this.list({ ...base, after, limit: pageSize });
        wait = interval;
      } catch (e) {
        if (signal?.aborted) return;
        if (!transient(e)) throw e;
        wait = Math.min(30_000, Math.max(wait * 2, interval));
        try {
          await sleep(e instanceof RateLimitError && e.retryAfter ? Math.max(wait, e.retryAfter * 1000) : wait, signal);
        } catch {
          return;
        }
        continue;
      }
      for (const l of page.lines) if (want(l)) yield l;
      if (page.next > after) after = page.next;
      if (!page.more) {
        try {
          await sleep(interval, signal);
        } catch (e) {
          if (signal?.aborted) return;
          throw e;
        }
      }
    }
  }
}

