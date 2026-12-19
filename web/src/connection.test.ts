import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { encode, decode } from "@msgpack/msgpack";
import { Connection, type Handlers } from "./connection";

class MockWebSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSED = 3;
  static instances: MockWebSocket[] = [];

  readyState = 0;
  binaryType = "";
  sent: Uint8Array[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: ArrayBuffer }) => void) | null = null;
  onclose: (() => void) | null = null;
  closed = false;

  constructor(public readonly url: string) {
    MockWebSocket.instances.push(this);
  }

  send(data: Uint8Array) {
    this.sent.push(data);
  }

  close() {
    this.closed = true;
    this.readyState = MockWebSocket.CLOSED;
    this.onclose?.();
  }

  triggerOpen() {
    this.readyState = MockWebSocket.OPEN;
    this.onopen?.();
  }

  triggerServerMsg(payload: unknown) {
    const bytes = encode(payload);
    const ab = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
    this.onmessage?.({ data: ab });
  }
}

describe("Connection", () => {
  let prevWebSocket: unknown;
  let prevLocation: unknown;
  let prevWindow: unknown;
  let prevDocument: unknown;
  let intervalCallbacks: (() => void)[];
  let fakeNow: number;
  let realDateNow: () => number;

  beforeEach(() => {
    MockWebSocket.instances = [];
    intervalCallbacks = [];
    fakeNow = 1_000_000;
    realDateNow = Date.now;
    Date.now = () => fakeNow;

    prevWebSocket = (globalThis as any).WebSocket;
    prevLocation = (globalThis as any).location;
    prevWindow = (globalThis as any).window;
    prevDocument = (globalThis as any).document;

    (globalThis as any).WebSocket = MockWebSocket;
    (globalThis as any).location = { protocol: "http:", host: "127.0.0.1:3030" };
    (globalThis as any).window = {
      setTimeout: globalThis.setTimeout.bind(globalThis),
      clearTimeout: globalThis.clearTimeout.bind(globalThis),
      setInterval: (fn: () => void) => {
        intervalCallbacks.push(fn);
        return intervalCallbacks.length;
      },
      clearInterval: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
    };
    (globalThis as any).document = {
      visibilityState: "visible",
      addEventListener: () => {},
      removeEventListener: () => {},
    };
  });

  afterEach(() => {
    Date.now = realDateNow;
    (globalThis as any).WebSocket = prevWebSocket;
    (globalThis as any).location = prevLocation;
    (globalThis as any).window = prevWindow;
    (globalThis as any).document = prevDocument;
  });

  function makeConn(extra: Partial<Handlers> = {}) {
    const calls: string[] = [];
    const handlers: Handlers = {
      output: (b, done) => {
        calls.push(`output:${new TextDecoder().decode(b)}`);
        done();
      },
      reset: () => calls.push("reset"),
      state: (s) => calls.push(`state:${typeof s === "string" ? s : Object.keys(s)[0]}`),
      link: (l) => calls.push(`link:${l}`),
      title: (t) => calls.push(`title:${t}`),
      prompt: (k) => calls.push(`prompt:${k}`),
      created: (id) => calls.push(`created:${id}`),
      error: (m) => calls.push(`error:${m}`),
      presence: (w, v) => calls.push(`presence:${w}:${v}`),
      attached: (id) => calls.push(`attached:${id}`),
      unauthorized: () => calls.push("unauthorized"),
      exit: (c) => calls.push(`exit:${c}`),
      ...extra,
    };
    const conn = new Connection("tok-123", handlers, () => ({ rows: 24, cols: 80 }));
    return { conn, calls };
  }

  test("sends Hello, Create/Attach, tracks cumulative offsets, handles Presence and TakeoverWriter", () => {
    const { conn, calls } = makeConn();
    conn.open({ spec: { LocalPty: { shell: null, cwd: null } } });

    const ws = MockWebSocket.instances[0]!;
    ws.triggerOpen();
    expect(decode(ws.sent[0]!)).toEqual({
      Hello: { protocol_version: 1, token: "tok-123" },
    });

    ws.triggerServerMsg({ Welcome: { server_version: "0.1.0" } });
    const createMsg = decode(ws.sent[1]!) as { CreateWithId?: { request_id: string; backend: unknown; size: unknown } };
    expect(createMsg.CreateWithId).toBeDefined();
    expect(typeof createMsg.CreateWithId!.request_id).toBe("string");
    expect(createMsg.CreateWithId!.request_id.length).toBeGreaterThan(0);
    expect(createMsg.CreateWithId!.backend).toEqual({ LocalPty: { shell: null, cwd: null } });
    expect(createMsg.CreateWithId!.size).toEqual({ rows: 24, cols: 80 });

    const rawId = Uint8Array.from({ length: 16 }, (_, i) => i + 1);
    ws.triggerServerMsg({ Created: { session: rawId } });
    expect(conn.id).toBe("01020304-0506-0708-090a-0b0c0d0e0f10");

    ws.triggerServerMsg({
      Attached: { session: rawId, mode: "Writer", start: { Snapshot: { at: 0 } }, client_id: "42" },
    });
    expect(calls).toContain("reset");
    expect(calls).toContain("attached:42");

    ws.triggerServerMsg({
      Output: { offset: 0, bytes: new TextEncoder().encode("hello") },
    });
    expect(conn.offset).toBe(5);

    ws.triggerServerMsg({
      Presence: { session: rawId, writer_id: null, viewers_count: 1 },
    });
    expect(calls).toContain("presence:null:1");

    conn.takeoverWriter();
    expect(decode(ws.sent.at(-1)!)).toBe("TakeoverWriter");
    conn.detach();
  });

  test("older servers omit client_id: attached() receives null", () => {
    const { conn, calls } = makeConn();
    conn.open({ id: "01020304-0506-0708-090a-0b0c0d0e0f10" });
    const ws = MockWebSocket.instances.at(-1)!;
    ws.triggerOpen();
    ws.triggerServerMsg({ Welcome: { server_version: "0.1.0" } });
    const rawId = Uint8Array.from({ length: 16 }, (_, i) => i + 1);
    ws.triggerServerMsg({ Attached: { session: rawId, mode: "Writer", start: { Replay: { from: 0 } } } });
    expect(calls).toContain("attached:null");
    conn.detach();
  });

  test("does not prematurely close healthy socket when background tab throttles ping interval", () => {
    const { conn } = makeConn();
    conn.open({ id: "01020304-0506-0708-090a-0b0c0d0e0f10" });
    const ws = MockWebSocket.instances[0]!;
    ws.triggerOpen();
    ws.triggerServerMsg({ Welcome: { server_version: "0.1.0" } });

    // Background throttling jumps 60 seconds cleanly -> first wake ping probes instead of closing
    fakeNow += 60_000;
    intervalCallbacks[0]!();
    expect(ws.closed).toBe(false);
    expect(decode(ws.sent.at(-1)!)).toHaveProperty("Ping");

    // If next interval fires 25s later with STILL no Pong, now close
    fakeNow += 25_000;
    intervalCallbacks[0]!();
    expect(ws.closed).toBe(true);
    conn.detach();
  });

  test("stops reconnecting on Unauthorized server error", () => {
    const { conn, calls } = makeConn();
    conn.open({ id: "01020304-0506-0708-090a-0b0c0d0e0f10" });
    const ws = MockWebSocket.instances[0]!;
    ws.triggerOpen();
    ws.triggerServerMsg({ Error: { code: "Unauthorized", message: "bad token" } });
    expect(calls).toContain("unauthorized");
    expect(ws.closed).toBe(true);
  });

  test("forceReconnect ignores CONNECTING sockets, preserves backoff before Welcome, and never resends Create", () => {
    const { conn } = makeConn();
    conn.open({ spec: { LocalPty: { shell: null, cwd: null } } });
    const ws1 = MockWebSocket.instances[0]!;
    // Socket is still CONNECTING (readyState === 0): forceReconnect must not close or replace it.
    conn.reconnectNow();
    expect(ws1.closed).toBe(false);
    expect(MockWebSocket.instances.length).toBe(1);

    // Open ws1, receive Welcome, send Create, then lose connection before Created arrives.
    ws1.triggerOpen();
    ws1.triggerServerMsg({ Welcome: { server_version: "0.1.0" } });
    const firstCreate = decode(ws1.sent[1]!) as { CreateWithId?: { request_id: string } };
    expect(firstCreate.CreateWithId).toBeDefined();

    // Simulate a failed reconnect attempt incrementing backoff, then forceReconnect.
    ws1.close();
    expect((conn as any).attempt).toBe(1);
    conn.reconnectNow();
    expect((conn as any).attempt).toBe(1); // preserved until Welcome
    const ws2 = MockWebSocket.instances.at(-1)!;
    expect(ws2).not.toBe(ws1);

    ws2.triggerOpen();
    ws2.triggerServerMsg({ Welcome: { server_version: "0.1.0" } });
    expect((conn as any).attempt).toBe(0); // reset on Welcome
    // Hello and pending CreateWithId (with identical request_id) are sent on ws2 when reconnecting before Created arrives.
    expect(ws2.sent.length).toBe(2);
    expect(decode(ws2.sent[0]!)).toHaveProperty("Hello");
    const retryCreate = decode(ws2.sent[1]!) as { CreateWithId?: { request_id: string } };
    expect(retryCreate.CreateWithId?.request_id).toBe(firstCreate.CreateWithId?.request_id);
    conn.detach();
  });

  test("resumes cleanly with setToken + reconnectNow after Unauthorized", () => {
    const { conn, calls } = makeConn();
    conn.open({ id: "11111111-1111-1111-1111-111111111111" });
    const ws1 = MockWebSocket.instances[0]!;
    ws1.triggerOpen();
    ws1.triggerServerMsg({ Error: { code: "Unauthorized", message: "Revoked" } });
    expect(calls).toContain("unauthorized");

    // Re-authenticating with a fresh token must open a new WebSocket instead of silently no-oping
    conn.setToken("od1.fresh.token");
    conn.reconnectNow();
    expect(MockWebSocket.instances.length).toBe(2);
    const ws2 = MockWebSocket.instances[1]!;
    ws2.triggerOpen();
    const hello = decode(ws2.sent[0]!) as { Hello: { token: string } };
    expect(hello.Hello.token).toBe("od1.fresh.token");
  });

  test("replaces stale CONNECTING socket when token changes before reconnectNow", () => {
    const { conn } = makeConn();
    conn.open({ id: "22222222-2222-2222-2222-222222222222" });
    const ws1 = MockWebSocket.instances[0]!;
    expect(ws1.readyState).toBe(0);

    conn.setToken("od1.updated.token");
    conn.reconnectNow();
    expect(ws1.closed).toBe(true);
    expect(MockWebSocket.instances.length).toBe(2);
    const ws2 = MockWebSocket.instances[1]!;
    ws2.triggerOpen();
    const hello = decode(ws2.sent[0]!) as { Hello: { token: string } };
    expect(hello.Hello.token).toBe("od1.updated.token");
    conn.detach();
  });
});
