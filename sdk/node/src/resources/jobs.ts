import { ExecutionError, JobTimeoutError, NotFoundError, ValidationError } from "../errors.js";
import type { HttpClient, RequestOptions } from "../http.js";
import { abortReason, sleep } from "../http.js";
import type { Job } from "../types.js";
import { clientSelector, scriptSource, type ClientSelector } from "../validate.js";

export interface ExecuteOptions extends RequestOptions {
  /** `"all"` (default: every client still running, ready or not yet), one id, or a list of ids. */
  clients?: ClientSelector | undefined;
  /**
   * Wait for the run to finish (default true): the server holds the request
   * up to 60 s, then this SDK polls `GET /jobs/:id` until `timeout`. With
   * `false` the job comes back at once, usually `running`.
   */
  wait?: boolean | undefined;
  /** ms to wait in all (default 30000). A job still running then throws {@link JobTimeoutError} (its `job` holds the state so far). */
  timeout?: number | undefined;
  /** Throw {@link ExecutionError} when any client's run isn't `ok` (default false: read each `status`). */
  throwOnError?: boolean | undefined;
  /** ms between polls after the server's own wait (default: 250, growing to 2000). */
  pollInterval?: number | undefined;
}

export interface WaitJobOptions {
  /** ms (default 60000). */
  timeout?: number | undefined;
  /** ms between polls (default: 250, growing to 2000). */
  pollInterval?: number | undefined;
  signal?: AbortSignal | undefined;
}

/** @internal */
export function failedRuns(job: Job) {
  return job.clients.filter((c) => c.status !== "ok");
}

/** `GET /jobs/:id`: the results of runs (kept 15 minutes after they finish, on the server process that ran them). */
export class JobsResource {
  /** @internal */
  constructor(private readonly http: HttpClient) {}

  /** The job as it is now (`state` `running` or `done`). */
  async get(id: string, options: RequestOptions = {}): Promise<Job> {
    if (typeof id !== "string" || !id) throw new ValidationError("A job id looks like job_0123456789abcdef", "id");
    const r = await this.http.request<Job>({ ...options, method: "GET", path: `/jobs/${encodeURIComponent(id)}` });
    return r.data;
  }

  /**
   * Polls until the job is `done`, or throws {@link JobTimeoutError} after
   * `timeout` ms. A {@link NotFoundError} (`job_not_found`) means it is gone:
   * older than 15 minutes, or run by another server process (a deploy).
   */
  async wait(id: string | Job, options: WaitJobOptions = {}): Promise<Job> {
    const jobId = typeof id === "string" ? id : id.job;
    const timeout = options.timeout ?? 60_000;
    const end = Date.now() + timeout;
    let interval = options.pollInterval ?? 250;
    let last: Job | undefined = typeof id === "string" ? undefined : id;
    for (;;) {
      if (options.signal?.aborted) throw abortReason(options.signal);
      if (!last || last.state !== "done") {
        last = await this.get(jobId, options.signal ? { signal: options.signal } : {});
      }
      if (last.state === "done") return last;
      const left = end - Date.now();
      if (left <= 0) throw new JobTimeoutError(`Job ${jobId} was still running after ${timeout} ms`, last);
      await sleep(Math.min(interval, left), options.signal);
      if (options.pollInterval === undefined) interval = Math.min(2000, Math.round(interval * 1.5));
      last = undefined;
    }
  }
}

/** @internal `POST /execute`, then waiting as {@link ExecuteOptions} says. */
export async function execute(http: HttpClient, jobs: JobsResource, source: string, options: ExecuteOptions = {}): Promise<Job> {
  const src = scriptSource(source);
  const clients = clientSelector(options.clients ?? "all");
  const wait = options.wait ?? true;
  const total = options.timeout ?? 30_000;
  if (typeof total !== "number" || !Number.isFinite(total) || total < 0) throw new ValidationError("timeout is a number of milliseconds", "timeout");
  const started = Date.now();
  const serverWait = wait ? Math.min(60, Math.max(0, total / 1000)) : 0;
  const body = { source: src, clients, wait, timeout: Math.round(serverWait * 1000) / 1000 };
  const r = await http.request<Job>({
    method: "POST",
    path: "/execute",
    body,
    ...(options.signal ? { signal: options.signal } : {}),
    ...(options.maxRetries !== undefined ? { maxRetries: options.maxRetries } : {}),
    // The server holds the request while it waits; give the answer room.
    timeout: Math.max(http.config.timeout, (serverWait + 15) * 1000),
  });
  let job = r.data;
  if (wait && job.state !== "done") {
    const left = total - (Date.now() - started);
    if (left <= 0) throw new JobTimeoutError(`Job ${job.job} was still running after ${total} ms`, job);
    try {
      job = await jobs.wait(job, { timeout: left, ...(options.pollInterval !== undefined ? { pollInterval: options.pollInterval } : {}), ...(options.signal ? { signal: options.signal } : {}) });
    } catch (e) {
      if (e instanceof NotFoundError) {
        throw new NotFoundError(`Job ${job.job} disappeared while it ran (another server process, or a restart): ${e.message}`, { status: 404, code: e.code, body: e.body });
      }
      throw e;
    }
  }
  if (options.throwOnError && job.state === "done") {
    const failures = failedRuns(job);
    if (failures.length) throw new ExecutionError(job, failures);
  }
  return job;
}
