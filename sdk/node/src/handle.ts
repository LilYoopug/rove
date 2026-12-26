import { ExecutionError, RoveError, TimeoutError } from "./errors.js";
import type { RequestOptions } from "./http.js";
import { abortReason, sleep } from "./http.js";
import { DIRECTIONS, helperSource, keyName, parsePath, type HelperName } from "./input.js";
import { luauToJs } from "./luau.js";
import type { FollowLogsOptions, ListLogsOptions } from "./resources/logs.js";
import type { ExecuteOptions } from "./resources/jobs.js";
import type { Client, ClientRun, ClientState, LogLine, LogPage, LuauValue, RejoinResult } from "./types.js";
import { clientId } from "./validate.js";
import type { Rove } from "./client.js";

/** A position: `[x, y, z]`, `{ x, y, z }`, or an instance path to walk/look at (`Workspace.Spawn`, `["Workspace", "Shop Door"]`). */
export type Target = readonly [number, number, number] | { x: number; y: number; z: number } | string | readonly string[];

/** Options for waiting on a client. */
export interface WaitOptions {
  /** ms (default 120000). */
  timeout?: number | undefined;
  /** ms between checks (default 1000). */
  interval?: number | undefined;
  signal?: AbortSignal | undefined;
}

export interface KeyResult {
  keys: string[];
  mode: "tap" | "down" | "up";
  /** Seconds the keys were held (tap). */
  hold: number;
}

export interface MoveResult {
  keys: string[];
  seconds: number;
  /** HumanoidRootPart position before, and where it stays after `settle`. */
  from: [number, number, number];
  to: [number, number, number];
  /** Distance moved on the ground (x/z), start to where it stays. */
  distance: number;
  /** The farthest it got from the start on the ground while walking. */
  peak: number;
  /** Distance moved in 3D. */
  moved: number;
  walk_speed: number;
  /**
   * The character walked on the client but the server moved it back (it
   * ended less than half as far as it got). Seen on servers that simulate
   * characters themselves (`Workspace.AuthorityMode` Server), which can't use
   * Rove's input yet: see the README's "Input helpers".
   */
  pulled_back: boolean;
}

export interface JumpResult {
  /** The Humanoid went through Jumping (or rose more than a stud). */
  jumped: boolean;
  /** Presses it took: a second one is made when the first didn't take while the character stood (at most 2). */
  tries: number;
  /** HumanoidStateType names it went through, e.g. Jumping, Freefall, Landed, Running. */
  states: string[];
  /** Studs the HumanoidRootPart rose. */
  rise: number;
  /** The Humanoid's state at the end. */
  state: string;
  seconds: number;
}

export interface WalkResult {
  /** It got within `within` studs (on the ground) and stayed there through `settle`. */
  arrived: boolean;
  /**
   * The server moved the character back (see {@link MoveResult.pulled_back}):
   * after it got there, or on the way (it got over 2 studs closer, then lost
   * more than half of that).
   */
  pulled_back: boolean;
  goal: [number, number, number];
  from: [number, number, number];
  position: [number, number, number];
  /** Distance left on the ground (x/z), where it stays. */
  distance: number;
  /** The closest it got to the goal on the ground. */
  closest: number;
  /** Seconds it walked (without `settle`). */
  seconds: number;
  /** Jumps made to get unstuck. */
  jumps: number;
}

/** The LocalPlayer's character, from {@link ClientHandle.waitForCharacter}. */
export interface CharacterInfo {
  name: string;
  /** HumanoidRootPart position. */
  position: [number, number, number];
  look: [number, number, number];
  health: number;
  max_health: number;
  /** HumanoidStateType name, e.g. Running, Freefall. */
  state: string;
  walk_speed: number;
  jump_power: number;
  jump_height: number;
  use_jump_power: boolean;
  hip_height: number;
  /**
   * `Workspace.AuthorityMode` (`"Server"`: the server simulates characters
   * from the client's input; walking may be refused there, see
   * {@link MoveResult.pulled_back}). Absent when the engine doesn't say.
   */
  authority_mode?: string;
}

export interface FaceResult {
  /** The character's look vector now. */
  look: [number, number, number];
  /** The camera's look vector now (when the camera was turned). */
  camera?: [number, number, number];
  target?: [number, number, number];
  degrees?: number;
}

export interface FiredSignal {
  signal: string;
  /** Connections the signal had (from getconnections). */
  handlers: number;
  ok: boolean;
  error?: string;
}

export interface ClickResult {
  /** Screen position used (pixels, including the top bar inset, as VirtualInputManager takes them). */
  x: number;
  y: number;
  /** Full name of the GUI button clicked, if there was one there. */
  gui: string | null;
  /** The button's signals that were fired, and how many handlers each had. */
  fired: FiredSignal[];
  /** UserInputService saw the press. */
  input: boolean;
  viewport?: [number, number];
  size?: [number, number];
}

export interface KeyOptions extends RequestOptions {
  /** ms to hold the key(s) down (default: one frame). */
  hold?: number | undefined;
}

export interface JumpOptions extends RequestOptions {
  /** `"key"` (default): press Space, as a player does. `"humanoid"`: set Humanoid.Jump. */
  via?: "key" | "humanoid" | undefined;
  /** ms to hold Space (default 100: shorter presses sometimes go unseen, longer ones can jump again on landing). */
  hold?: number | undefined;
  /** Wait until it lands to say what happened (default true). */
  wait?: boolean | undefined;
}

export interface MoveOptions extends RequestOptions {
  /** ms to wait after walking before reading where the character stays (default 750; 0: one frame). A server that didn't take the walk moves it back within about 0.3 s. */
  settle?: number | undefined;
}

export interface WalkOptions extends MoveOptions {
  /** ms to keep trying (default 15000). */
  timeout?: number | undefined;
  /** Arrived when this close on the ground, studs (default 2.5). */
  within?: number | undefined;
  /** Jump when no progress for a second (default true). */
  jump?: boolean | undefined;
}

export interface FaceOptions extends RequestOptions {
  /** Also swing the camera behind the character, so W walks that way (default true). */
  camera?: boolean | undefined;
}

export interface ClickOptions extends RequestOptions {
  /** `"left"` (default), `"right"` or `"middle"`. */
  button?: "left" | "right" | "middle" | undefined;
  /** ms between press and release (default: one frame). */
  hold?: number | undefined;
  /** Also activate the GUI button under the point (default true). Rove's engine doesn't send VirtualInputManager clicks to GUI buttons, so the SDK fires the button's signals itself. */
  gui?: boolean | undefined;
}

export interface ClickGuiOptions extends RequestOptions {
  /** ms to wait for the object to appear (default 5000). */
  timeout?: number | undefined;
  /** Click even if it is hidden or not interactable (default false). */
  force?: boolean | undefined;
  /** ms between press and release (default: one frame). */
  hold?: number | undefined;
}

function point(t: Target): unknown {
  if (Array.isArray(t)) {
    if (t.length === 3 && t.every((n) => typeof n === "number" && Number.isFinite(n))) return [...t];
    return parsePath(t as readonly string[]);
  }
  if (typeof t === "string") return parsePath(t);
  if (t && typeof t === "object" && "x" in t) {
    const { x, y, z } = t as { x: number; y: number; z: number };
    if ([x, y, z].every((n) => typeof n === "number" && Number.isFinite(n))) return [x, y, z];
  }
  throw new TypeError("A target is [x, y, z], { x, y, z } or an instance path");
}

function ms(v: number | undefined, dflt: number, name: string): number {
  const n = v ?? dflt;
  if (typeof n !== "number" || !Number.isFinite(n) || n < 0) throw new TypeError(`${name} is a number of milliseconds`);
  return n;
}

/**
 * One client: `rove.client(3)`. Everything here acts on that client only.
 * The input helpers (`pressKey`, `move`, `jump`, `walkTo`, `lookAt`, `turn`,
 * `clickAt`, `clickGui`, `tap`) each run a short Luau script in the client
 * through `/execute` (scope `execute`; one run each, from the 1-a-second,
 * bursts-of-10 run limit).
 */
export class ClientHandle {
  constructor(
    private readonly rove: Rove,
    readonly id: number,
  ) {
    clientId(id);
  }

  /** The client as it is now. */
  get(options?: RequestOptions): Promise<Client> {
    return this.rove.clients.get(this.id, options);
  }

  /** Leaves the game (or stops the sandbox). It shows `status: "leaving"`, then ends within about 6 s. */
  async stop(options?: RequestOptions): Promise<number[]> {
    return this.rove.clients.stop(this.id, options);
  }

  /** Leaves and joins again (a new client id; this one stays in the list, ended). */
  rejoin(params?: { sameServer?: boolean | undefined }, options?: RequestOptions): Promise<RejoinResult> {
    return this.rove.clients.rejoin(this.id, params, options);
  }

  /** Removes it from the list (only once it has ended). */
  remove(options?: RequestOptions): Promise<void> {
    return this.rove.clients.remove(this.id, options);
  }

  /** Waits until it is `ready` (Luau runs). Throws {@link ClientEndedError} if it ends or fails first, {@link TimeoutError} on timeout. */
  waitUntilReady(options?: WaitOptions): Promise<Client> {
    return this.rove.clients.waitUntilReady(this.id, options);
  }

  /** Waits until the client is in one of `states` (or `match` says so). */
  async waitFor(states: ClientState | readonly ClientState[] | ((c: Client) => boolean), options: WaitOptions = {}): Promise<Client> {
    const match = typeof states === "function" ? states : (c: Client) => (Array.isArray(states) ? states : [states]).includes(c.state);
    const timeout = options.timeout ?? 120_000;
    const interval = options.interval ?? 1000;
    const end = Date.now() + timeout;
    for (;;) {
      if (options.signal?.aborted) throw abortReason(options.signal);
      const c = await this.get({ signal: options.signal as AbortSignal });
      if (match(c)) return c;
      if (Date.now() + interval > end) throw new TimeoutError(`Client ${this.id} didn't get there within ${timeout} ms (it is ${c.state}, ${c.status})`, { code: "timeout" });
      await sleep(interval, options.signal);
    }
  }

  /** Runs Luau in this client and gives its run (values, error, output). */
  async execute(source: string, options: Omit<ExecuteOptions, "clients"> = {}): Promise<ClientRun> {
    const job = await this.rove.execute(source, { ...options, clients: [this.id] });
    const run = job.clients.find((c) => c.client === this.id) ?? job.clients[0];
    if (!run) throw new RoveError(`The run has no result for client ${this.id}`, { code: "no_result" });
    return run;
  }

  /** Runs Luau and returns what it returned, converted where exact (numbers, booleans, nil, strings). Throws {@link ExecutionError} unless it ran `ok`. */
  async eval(source: string, options: Omit<ExecuteOptions, "clients" | "throwOnError"> = {}): Promise<Array<string | number | boolean | null>> {
    return (await this.evalRaw(source, options)).map(luauToJs);
  }

  /** Like {@link eval}, with the values as `{type, value}`. */
  async evalRaw(source: string, options: Omit<ExecuteOptions, "clients" | "throwOnError"> = {}): Promise<LuauValue[]> {
    const job = await this.rove.execute(source, { ...options, clients: [this.id], throwOnError: true });
    return job.clients[0]?.values ?? [];
  }

  /** This client's console, a page at a time (`after` = a seq). */
  logs(options: Omit<ListLogsOptions, "client"> = {}): Promise<LogPage> {
    return this.rove.logs.list({ ...options, client: this.id });
  }

  /** Follows this client's console (see `rove.logs.follow`). */
  followLogs(options: Omit<FollowLogsOptions, "client"> = {}): AsyncIterableIterator<LogLine> {
    return this.rove.logs.follow({ ...options, client: this.id });
  }

  // ---------- input ----------

  /**
   * Waits until the LocalPlayer's character is there and alive (a client is
   * `ready` before its character has loaded), and describes it.
   */
  async waitForCharacter(options: RequestOptions & { timeout?: number | undefined } = {}): Promise<CharacterInfo> {
    const timeout = ms(options.timeout, 20_000, "timeout");
    return this.helper<CharacterInfo>("character", { timeout: timeout / 1000 }, "wait for the character", timeout + 15_000, options);
  }

  /** Taps a key (or several together): down, `hold` ms (default one frame), up. Keys are Enum.KeyCode names (`E`, `Space`, `LeftShift`); `"e"`, `"space"`, `"shift"`, `"1"` work too. */
  async pressKey(key: string | readonly string[], options: KeyOptions = {}): Promise<KeyResult> {
    const keys = (Array.isArray(key) ? key : [key]).map(keyName);
    const hold = ms(options.hold, 0, "hold");
    return this.helper<KeyResult>("keys", { keys, mode: "tap", hold: hold / 1000 }, `press ${keys.join("+")}`, hold + 15_000, options);
  }

  /** Presses a key and keeps it down (until {@link releaseKey} or {@link releaseAllKeys}). Held keys stay down between runs. */
  async holdKey(key: string | readonly string[], options: RequestOptions = {}): Promise<KeyResult> {
    const keys = (Array.isArray(key) ? key : [key]).map(keyName);
    return this.helper<KeyResult>("keys", { keys, mode: "down", hold: 0 }, `hold ${keys.join("+")}`, 15_000, options);
  }

  /** Lets go of a key held with {@link holdKey}. */
  async releaseKey(key: string | readonly string[], options: RequestOptions = {}): Promise<KeyResult> {
    const keys = (Array.isArray(key) ? key : [key]).map(keyName);
    return this.helper<KeyResult>("keys", { keys, mode: "up", hold: 0 }, `release ${keys.join("+")}`, 15_000, options);
  }

  /**
   * Lets go of every key the client's UserInputService sees as down,
   * whichever handle or program held it (`rove.client(id)` makes a new
   * handle each time, so a handle can't know what others hold). `keys` lists
   * the keys released (`[]` when none was down).
   */
  async releaseAllKeys(options: RequestOptions = {}): Promise<KeyResult> {
    return this.helper<KeyResult>("keys", { keys: [], mode: "all", hold: 0 }, "release every key", 15_000, options);
  }

  /**
   * Walks with WASD for `duration` ms: `"forward"`, `"back"`, `"left"`,
   * `"right"`, key names (`"W"`, `"A"`), or several together
   * (`["forward", "right"]` walks diagonally). Directions follow the camera,
   * as for a player; `lookAt` / `turn` point it. Hold `"LeftShift"` too to
   * sprint in games that bind it. Then waits `settle` ms and reports where
   * the character stays: `pulled_back` is true when the server moved it back.
   */
  async move(direction: string | readonly string[], duration: number, options: MoveOptions = {}): Promise<MoveResult> {
    const keys = (Array.isArray(direction) ? direction : [direction]).map((d) => DIRECTIONS[d.toLowerCase()] ?? keyName(d));
    const seconds = ms(duration, 0, "duration") / 1000;
    const settle = ms(options.settle, 750, "settle");
    return this.helper<MoveResult>("move", { keys, seconds, settle: settle / 1000 }, `move ${keys.join("+")} ${seconds}s`, duration + settle + 15_000, options);
  }

  /**
   * Jumps once: waits (up to 1.5 s) until the character stands, presses
   * Space for `hold` ms, and, unless `wait: false`, waits for it to land and
   * says which Humanoid states it went through.
   */
  async jump(options: JumpOptions = {}): Promise<JumpResult> {
    const via = options.via ?? "key";
    const hold = ms(options.hold, 100, "hold");
    return this.helper<JumpResult>("jump", { via, wait: options.wait ?? true, hold: hold / 1000 }, `jump (${via})`, 15_000, options);
  }

  /**
   * Walks to a position or an instance (Humanoid:MoveTo), re-issuing the
   * walk as needed and jumping when stuck, until within `within` studs on
   * the ground or `timeout` ms. Resolves with `arrived: false` on timeout
   * (it doesn't throw), or when the server moved it back (`pulled_back`).
   */
  async walkTo(target: Target, options: WalkOptions = {}): Promise<WalkResult> {
    const timeout = ms(options.timeout, 15_000, "timeout");
    const settle = ms(options.settle, 750, "settle");
    const within = options.within ?? 2.5;
    if (typeof within !== "number" || !Number.isFinite(within) || within <= 0) throw new TypeError("within is a number of studs");
    const args = { target: point(target), timeout: timeout / 1000, within, jump: options.jump ?? true, settle: settle / 1000 };
    return this.helper<WalkResult>("walkTo", args, `walk to ${JSON.stringify(args.target)}`.slice(0, 80), timeout + settle + 15_000, options);
  }

  /** Turns the character (and, by default, the camera behind it) to face a position or an instance. */
  async lookAt(target: Target, options: FaceOptions = {}): Promise<FaceResult> {
    const args = { target: point(target), camera: options.camera ?? true };
    return this.helper<FaceResult>("lookAt", args, `look at ${JSON.stringify(args.target)}`.slice(0, 80), 15_000, options);
  }

  /** Turns by `degrees` (positive: to the right, seen from above), the character and by default the camera. */
  async turn(degrees: number, options: FaceOptions = {}): Promise<FaceResult> {
    if (typeof degrees !== "number" || !Number.isFinite(degrees)) throw new TypeError("degrees is a number");
    return this.helper<FaceResult>("turn", { degrees, camera: options.camera ?? true }, `turn ${degrees}`, 15_000, options);
  }

  /**
   * Clicks at a screen position (pixels, top bar included, as
   * VirtualInputManager takes them). The game sees the mouse through
   * UserInputService; a GUI button under the point is activated too (see
   * `gui`).
   */
  async clickAt(x: number, y: number, options: ClickOptions = {}): Promise<ClickResult> {
    const button = { left: 0, right: 1, middle: 2 }[options.button ?? "left"];
    if (button === undefined) throw new TypeError('button is "left", "right" or "middle"');
    if (![x, y].every((n) => typeof n === "number" && Number.isFinite(n))) throw new TypeError("x and y are numbers");
    const hold = ms(options.hold, 0, "hold");
    return this.helper<ClickResult>("clickAt", { x, y, button, hold: hold / 1000, gui: options.gui ?? true, touch: false }, `click ${x},${y}`, hold + 15_000, options);
  }

  /** Taps the screen with a finger (touch events), activating a GUI button under the point like a click. */
  async tap(x: number, y: number, options: Omit<ClickOptions, "button"> = {}): Promise<ClickResult> {
    if (![x, y].every((n) => typeof n === "number" && Number.isFinite(n))) throw new TypeError("x and y are numbers");
    const hold = ms(options.hold, 0, "hold");
    return this.helper<ClickResult>("clickAt", { x, y, button: 0, hold: hold / 1000, gui: options.gui ?? true, touch: true }, `tap ${x},${y}`, hold + 15_000, options);
  }

  /**
   * Clicks a GUI object by its path, e.g. `PlayerGui.Menu["Play Button"]`
   * or `["PlayerGui", "Menu", "Play Button"]`: presses the mouse over its
   * middle and fires the button's signals, so the game's handlers run.
   * Waits up to `timeout` ms for it to appear; refuses hidden ones unless
   * `force`.
   */
  async clickGui(path: string | readonly string[], options: ClickGuiOptions = {}): Promise<ClickResult> {
    const names = parsePath(path);
    const timeout = ms(options.timeout, 5000, "timeout");
    const hold = ms(options.hold, 0, "hold");
    const args = { path: names, timeout: timeout / 1000, force: options.force ?? false, hold: hold / 1000 };
    return this.helper<ClickResult>("clickGui", args, `click ${names.join(".")}`.slice(0, 80), timeout + hold + 15_000, options);
  }

  private async helper<T>(name: HelperName, args: Record<string, unknown>, label: string, timeout: number, options: RequestOptions): Promise<T> {
    const source = helperSource(name, args, label);
    const job = await this.rove.execute(source, { clients: [this.id], timeout, throwOnError: true, ...(options.signal ? { signal: options.signal } : {}) });
    const run = job.clients[0];
    const text = run?.values[0]?.value;
    if (run?.status !== "ok" || typeof text !== "string") {
      throw new ExecutionError(job, run ? [run] : []);
    }
    let out: any;
    try {
      out = JSON.parse(text);
    } catch {
      throw new RoveError(`The ${name} helper answered something that isn't JSON: ${text.slice(0, 200)}`, { code: "bad_helper_result" });
    }
    // Luau's JSON drops nil fields and writes empty tables as []: put back what the types promise.
    if (name === "clickAt" || name === "clickGui") {
      out.gui ??= null;
      if (!Array.isArray(out.fired)) out.fired = [];
    }
    if ((name === "keys" || name === "move") && !Array.isArray(out.keys)) out.keys = [];
    if (name === "move" || name === "walkTo") out.pulled_back = out.pulled_back === true;
    if (name === "jump" && !Array.isArray(out.states)) out.states = [];
    return out as T;
  }
}


