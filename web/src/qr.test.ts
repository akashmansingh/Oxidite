import { describe, expect, test } from "bun:test";
import { computeReedSolomonEcc, encodeQrMatrix } from "./qr";

describe("qr", () => {
  test("matches ISO/IEC 18004 Annex I official Reed-Solomon test vector", () => {
    const data = [
      0x10, 0x20, 0x0c, 0x56, 0x61, 0x80, 0xec, 0x11,
      0xec, 0x11, 0xec, 0x11, 0xec, 0x11, 0xec, 0x11,
    ];
    const expected = [0xa5, 0x24, 0xd4, 0xc1, 0xed, 0x36, 0xc7, 0x87, 0x2c, 0x55];
    expect(computeReedSolomonEcc(data, 10)).toEqual(expected);
  });

  test("encodes Tailscale pairing URL into a valid finder-patterned matrix", () => {
    const url =
      "https://victus.tail999.ts.net/#pair=eg_11111111-1111-1111-1111-111111111111_22222222-2222-2222-2222-222222222222";
    const qr = encodeQrMatrix(url);
    expect(qr.version).toBeGreaterThanOrEqual(5);
    expect(qr.version).toBeLessThanOrEqual(8);
    expect(qr.size).toBe(qr.version * 4 + 17);
    expect(qr.modules.length).toBe(qr.size * qr.size);
    // Top-left finder pattern + dark module invariant
    expect(qr.modules[0]).toBe(true);
    expect(qr.modules[1 * qr.size + 1]).toBe(false);
    expect(qr.modules[3 * qr.size + 3]).toBe(true);
    expect(qr.modules[(qr.size - 8) * qr.size + 8]).toBe(true);
  });

  test("rejects payloads above 271 bytes cleanly", () => {
    expect(() => encodeQrMatrix("x".repeat(300))).toThrow(/too large/i);
  });
});
