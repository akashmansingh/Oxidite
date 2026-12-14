/**
 * Tracks whether an agent pane is working, waiting for the person, or idle.
 *
 * - `busy`: the agent is streaming output.
 * - `needs-input`: output went quiet (or the program rang the bell / sent a notification) while the
 *   pane was not focused. It stays flagged until the person focuses the pane.
 * - `idle`: nothing to report.
 */
export type ActivityState = "idle" | "busy" | "needs-input";

export interface ActivityOptions {
  /** Silence after the last burst before an agent counts as having stopped. */
  quietMs?: number;
  /** Output chunks at most this large right after typing are treated as local echo, not work. */
  echoBytes?: number;
  /** How long after a keystroke small chunks are considered echo. */
  echoWindowMs?: number;
  onChange: (state: ActivityState) => void;
  now?: () => number;
  setTimer?: (fn: () => void, ms: number) => unknown;
  clearTimer?: (handle: unknown) => void;
}

export class ActivityTracker {
  private state: ActivityState = "idle";
  private agent = false;
  private focused = false;
  private lastInputAt = Number.NEGATIVE_INFINITY;
  private timer: unknown = null;
  private readonly quietMs: number;
  private readonly echoBytes: number;
  private readonly echoWindowMs: number;
  private readonly now: () => number;
  private readonly setTimer: (fn: () => void, ms: number) => unknown;
  private readonly clearTimer: (handle: unknown) => void;
  private readonly onChange: (state: ActivityState) => void;

  constructor(opts: ActivityOptions) {
    this.quietMs = opts.quietMs ?? 2500;
    this.echoBytes = opts.echoBytes ?? 48;
    this.echoWindowMs = opts.echoWindowMs ?? 300;
    this.onChange = opts.onChange;
    this.now = opts.now ?? (() => Date.now());
    this.setTimer = opts.setTimer ?? ((fn, ms) => setTimeout(fn, ms));
    this.clearTimer = opts.clearTimer ?? ((h) => clearTimeout(h as ReturnType<typeof setTimeout>));
  }

  get current(): ActivityState {
    return this.state;
  }

  /** Whether an agentic CLI is running in this pane; only agent panes get activity states. */
  setAgent(active: boolean): void {
    if (this.agent === active) return;
    this.agent = active;
    if (!active) {
      this.cancelTimer();
      this.set("idle");
    }
  }

  /** The pane is the one the person is looking at. Focusing acknowledges `needs-input`. */
  setFocused(focused: boolean): void {
    this.focused = focused;
    if (focused && this.state === "needs-input") this.set("idle");
  }

  /** Call for every keystroke sent to the pane so echoed characters are not mistaken for work. */
  noteInput(): void {
    this.lastInputAt = this.now();
  }

  /** Call for every chunk of output received from the session. */
  output(bytes: number): void {
    if (!this.agent || bytes <= 0) return;
    if (bytes <= this.echoBytes && this.now() - this.lastInputAt <= this.echoWindowMs) return;
    if (this.state === "needs-input") return;
    this.set("busy");
    this.cancelTimer();
    this.timer = this.setTimer(() => {
      this.timer = null;
      this.settle();
    }, this.quietMs);
  }

  /** BEL, OSC 9 notification or OSC 777 notify: the program is asking for attention now. */
  signalAttention(): void {
    if (!this.agent) return;
    this.cancelTimer();
    this.settle();
  }

  dispose(): void {
    this.cancelTimer();
  }

  private settle(): void {
    this.set(this.focused ? "idle" : "needs-input");
  }

  private cancelTimer(): void {
    if (this.timer !== null) this.clearTimer(this.timer);
    this.timer = null;
  }

  private set(next: ActivityState): void {
    if (next === this.state) return;
    this.state = next;
    this.onChange(next);
  }
}
