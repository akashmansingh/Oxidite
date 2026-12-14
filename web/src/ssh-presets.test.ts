import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { loadSshPresets, removeSshPreset, saveSshPreset } from "./ssh-presets";

const store = new Map<string, string>();
let origLocalStorage: Storage | undefined;

beforeAll(() => {
  origLocalStorage = (globalThis as unknown as { localStorage?: Storage }).localStorage;
  (globalThis as unknown as { localStorage: Storage }).localStorage = {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => { store.set(k, v); },
    removeItem: (k: string) => { store.delete(k); },
    clear: () => { store.clear(); },
    key: () => null,
    length: 0,
  };
});

afterAll(() => {
  if (origLocalStorage === undefined) {
    delete (globalThis as unknown as { localStorage?: Storage }).localStorage;
  } else {
    (globalThis as unknown as { localStorage: Storage }).localStorage = origLocalStorage;
  }
});

describe("ssh-presets", () => {
  test("saves and deduplicates non-secret SSH presets", () => {
    store.clear();
    saveSshPreset({ host: "prod.example.com", port: 22, user: "ubuntu", auth_kind: "publickey", key_path: "~/.ssh/id_ed25519", tmux: true });
    saveSshPreset({ host: "prod.example.com", port: 22, user: "ubuntu", auth_kind: "password", tmux: false });
    const list = loadSshPresets();
    expect(list).toHaveLength(1);
    expect(list[0]?.auth_kind).toBe("password");
    expect(list[0]?.key_path).toBeUndefined();
    removeSshPreset("ubuntu@prod.example.com:22");
    expect(loadSshPresets()).toHaveLength(0);
  });
});
