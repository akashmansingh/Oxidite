import { describe, expect, test } from "bun:test";
import { ActivityTracker, type ActivityState } from "./agent-activity";

function harness() {
  let t = 0;
  const timers = new Map<number, { at: number; fn: () => void }>();
  let nextId = 1;
  const seen: ActivityState[] = [];
  const tracker = new ActivityTracker({
    quietMs: 1000,
    onChange: (s) => seen.push(s),
    now: () => t,
    setTimer: (fn, ms) => {
      const id = nextId++;
      timers.set(id, { at: t + ms, fn });
      return id;
    },
    clearTimer: (h) => {
      timers.delete(h as number);
    },
  });
  const advance = (ms: number) => {
    const end = t + ms;
    for (;;) {
      const due = [...timers.entries()].filter(([, v]) => v.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
      if (!due) break;
      timers.delete(due[0]);
      t = due[1].at;
      due[1].fn();
    }
    t = end;
  };
  return { tracker, seen, advance };
}

describe("ActivityTracker", () => {
  test("streaming then quiet while unfocused flags needs-input", () => {
    const { tracker, seen, advance } = harness();
    tracker.setAgent(true);
    tracker.output(500);
    expect(tracker.current).toBe("busy");
    advance(900);
    expect(tracker.current).toBe("busy");
    tracker.output(200);
    advance(900);
    expect(tracker.current).toBe("busy");
    advance(200);
    expect(tracker.current).toBe("needs-input");
    expect(seen).toEqual(["busy", "needs-input"]);
  });

  test("focusing clears needs-input; a focused pane just goes idle when quiet", () => {
    const { tracker, advance } = harness();
    tracker.setAgent(true);
    tracker.output(500);
    advance(1000);
    expect(tracker.current).toBe("needs-input");
    tracker.setFocused(true);
    expect(tracker.current).toBe("idle");
    tracker.output(500);
    advance(1000);
    expect(tracker.current).toBe("idle");
  });

  test("needs-input is sticky: more output does not hide it until focused", () => {
    const { tracker, advance } = harness();
    tracker.setAgent(true);
    tracker.output(500);
    advance(1000);
    tracker.output(500);
    expect(tracker.current).toBe("needs-input");
    advance(5000);
    expect(tracker.current).toBe("needs-input");
  });

  test("bell / notification flags immediately when unfocused, and ignores focused panes", () => {
    const a = harness();
    a.tracker.setAgent(true);
    a.tracker.output(500);
    a.tracker.signalAttention();
    expect(a.tracker.current).toBe("needs-input");
    const b = harness();
    b.tracker.setAgent(true);
    b.tracker.setFocused(true);
    b.tracker.signalAttention();
    expect(b.tracker.current).toBe("idle");
  });

  test("small output right after typing is echo, not agent work", () => {
    const { tracker, advance } = harness();
    tracker.setAgent(true);
    tracker.noteInput();
    tracker.output(3);
    expect(tracker.current).toBe("idle");
    advance(400);
    tracker.output(3);
    expect(tracker.current).toBe("busy");
  });

  test("panes without an agent never change state", () => {
    const { tracker, seen, advance } = harness();
    tracker.output(5000);
    tracker.signalAttention();
    advance(10_000);
    expect(tracker.current).toBe("idle");
    expect(seen).toEqual([]);
  });

  test("losing the agent resets to idle and stops the timer", () => {
    const { tracker, advance } = harness();
    tracker.setAgent(true);
    tracker.output(500);
    tracker.setAgent(false);
    expect(tracker.current).toBe("idle");
    advance(5000);
    expect(tracker.current).toBe("idle");
  });
});
