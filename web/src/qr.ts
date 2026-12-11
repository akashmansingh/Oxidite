/**
 * Zero-dependency ISO/IEC 18004 QR Code encoder (Versions 1–10, ECC Level L, Byte mode)
 * and CSP-safe pure-DOM SVG renderer (DOM createElementNS only, zero external QR APIs).
 */

interface QrVersionSpec {
  version: number;
  totalCw: number;
  ecPerBlock: number;
  g1Blocks: number;
  g1DataCw: number;
  g2Blocks: number;
  g2DataCw: number;
}

const VERSION_TABLE_L: readonly QrVersionSpec[] = [
  { version: 1, totalCw: 26, ecPerBlock: 7, g1Blocks: 1, g1DataCw: 19, g2Blocks: 0, g2DataCw: 0 },
  { version: 2, totalCw: 44, ecPerBlock: 10, g1Blocks: 1, g1DataCw: 34, g2Blocks: 0, g2DataCw: 0 },
  { version: 3, totalCw: 70, ecPerBlock: 15, g1Blocks: 1, g1DataCw: 55, g2Blocks: 0, g2DataCw: 0 },
  { version: 4, totalCw: 100, ecPerBlock: 20, g1Blocks: 1, g1DataCw: 80, g2Blocks: 0, g2DataCw: 0 },
  { version: 5, totalCw: 134, ecPerBlock: 26, g1Blocks: 1, g1DataCw: 108, g2Blocks: 0, g2DataCw: 0 },
  { version: 6, totalCw: 172, ecPerBlock: 18, g1Blocks: 2, g1DataCw: 68, g2Blocks: 0, g2DataCw: 0 },
  { version: 7, totalCw: 196, ecPerBlock: 20, g1Blocks: 2, g1DataCw: 78, g2Blocks: 0, g2DataCw: 0 },
  { version: 8, totalCw: 242, ecPerBlock: 24, g1Blocks: 2, g1DataCw: 97, g2Blocks: 0, g2DataCw: 0 },
  { version: 9, totalCw: 292, ecPerBlock: 30, g1Blocks: 2, g1DataCw: 116, g2Blocks: 0, g2DataCw: 0 },
  { version: 10, totalCw: 346, ecPerBlock: 18, g1Blocks: 2, g1DataCw: 68, g2Blocks: 2, g2DataCw: 69 },
];

const ALIGN_CENTERS: readonly (readonly number[])[] = [
  [],
  [6, 18],
  [6, 22],
  [6, 26],
  [6, 30],
  [6, 34],
  [6, 22, 38],
  [6, 24, 42],
  [6, 26, 46],
  [6, 28, 50],
];

/** ISO/IEC 18004 Table C.1 format bits for ECC Level L (01) and masks 0..7. */
const FORMAT_INFO_L = [0x77c4, 0x72f3, 0x7daa, 0x789d, 0x662f, 0x6318, 0x6c41, 0x6976] as const;

/** ISO/IEC 18004 Table D.1 version bits for versions 7..10. */
const VERSION_INFO_7_TO_10 = [0x07c94, 0x085bc, 0x09a99, 0x0a4d3] as const;

export interface QrMatrix {
  version: number;
  size: number;
  /** Row-major booleans (`true` = dark module). */
  modules: boolean[];
}

function gfMul(aIn: number, bIn: number): number {
  let a = aIn & 0xff;
  let b = bIn & 0xff;
  let res = 0;
  for (let i = 0; i < 8; i++) {
    if ((b & 1) !== 0) res ^= a;
    const hi = (a & 0x80) !== 0;
    a = (a << 1) & 0xff;
    if (hi) a ^= 0x1d;
    b >>= 1;
  }
  return res;
}

function rsGeneratorPoly(degree: number): number[] {
  let poly = [1];
  let root = 1;
  for (let i = 0; i < degree; i++) {
    const next = new Array<number>(poly.length + 1).fill(0);
    for (let j = 0; j < poly.length; j++) {
      const p = poly[j] ?? 0;
      next[j] = (next[j] ?? 0) ^ p;
      next[j + 1] = (next[j + 1] ?? 0) ^ gfMul(p, root);
    }
    poly = next;
    root = gfMul(root, 2);
  }
  return poly;
}

export function computeReedSolomonEcc(data: readonly number[], degree: number): number[] {
  const gen = rsGeneratorPoly(degree);
  const rem = new Array<number>(degree).fill(0);
  for (const b of data) {
    const factor = (b & 0xff) ^ (rem[0] ?? 0);
    for (let j = 0; j < degree - 1; j++) {
      rem[j] = rem[j + 1] ?? 0;
    }
    rem[degree - 1] = 0;
    if (factor !== 0) {
      for (let j = 0; j < degree; j++) {
        rem[j] = (rem[j] ?? 0) ^ gfMul(gen[j + 1] ?? 0, factor);
      }
    }
  }
  return rem;
}

function maskCondition(mask: number, r: number, c: number): boolean {
  switch (mask) {
    case 0:
      return (r + c) % 2 === 0;
    case 1:
      return r % 2 === 0;
    case 2:
      return c % 3 === 0;
    case 3:
      return (r + c) % 3 === 0;
    case 4:
      return (Math.floor(r / 2) + Math.floor(c / 3)) % 2 === 0;
    case 5:
      return ((r * c) % 2) + ((r * c) % 3) === 0;
    case 6:
      return (((r * c) % 2) + ((r * c) % 3)) % 2 === 0;
    default:
      return (((r + c) % 2) + ((r * c) % 3)) % 2 === 0;
  }
}

function applyFormatBits(mods: boolean[], size: number, fmt: number): void {
  for (let i = 0; i < 6; i++) {
    mods[8 * size + i] = ((fmt >> (14 - i)) & 1) !== 0;
  }
  mods[8 * size + 7] = ((fmt >> 8) & 1) !== 0;
  mods[8 * size + 8] = ((fmt >> 7) & 1) !== 0;
  mods[7 * size + 8] = ((fmt >> 6) & 1) !== 0;
  for (let i = 0; i < 6; i++) {
    mods[(5 - i) * size + 8] = ((fmt >> (5 - i)) & 1) !== 0;
  }
  for (let i = 0; i < 7; i++) {
    mods[(size - 1 - i) * size + 8] = ((fmt >> (14 - i)) & 1) !== 0;
  }
  for (let i = 0; i < 8; i++) {
    mods[8 * size + (size - 8 + i)] = ((fmt >> (7 - i)) & 1) !== 0;
  }
}

function evaluatePenalty(mods: readonly boolean[], size: number): number {
  let penalty = 0;
  const at = (r: number, c: number) => mods[r * size + c] === true;

  for (let r = 0; r < size; r++) {
    let run = 1;
    for (let c = 1; c < size; c++) {
      if (at(r, c) === at(r, c - 1)) {
        run++;
      } else {
        if (run >= 5) penalty += 3 + (run - 5);
        run = 1;
      }
    }
    if (run >= 5) penalty += 3 + (run - 5);
  }
  for (let c = 0; c < size; c++) {
    let run = 1;
    for (let r = 1; r < size; r++) {
      if (at(r, c) === at(r - 1, c)) {
        run++;
      } else {
        if (run >= 5) penalty += 3 + (run - 5);
        run = 1;
      }
    }
    if (run >= 5) penalty += 3 + (run - 5);
  }
  for (let r = 0; r < size - 1; r++) {
    for (let c = 0; c < size - 1; c++) {
      const col = at(r, c);
      if (col === at(r, c + 1) && col === at(r + 1, c) && col === at(r + 1, c + 1)) {
        penalty += 3;
      }
    }
  }
  let dark = 0;
  for (const m of mods) if (m) dark++;
  const total = size * size;
  const k = Math.floor(Math.abs(dark * 20 - total * 10) / total);
  penalty += k * 10;
  return penalty;
}

/** Encodes UTF-8 `text` as a scannable ISO/IEC 18004 QR Code matrix (up to 271 bytes). */
export function encodeQrMatrix(text: string): QrMatrix {
  const payload = new TextEncoder().encode(text);
  const spec = VERSION_TABLE_L.find((s) => {
    const dataCw = s.g1Blocks * s.g1DataCw + s.g2Blocks * s.g2DataCw;
    const countBits = s.version <= 9 ? 8 : 16;
    return 4 + countBits + payload.length * 8 <= dataCw * 8;
  });
  if (!spec) {
    throw new Error(`QR payload too large (${payload.length} bytes; max 271 bytes)`);
  }

  const dataCw = spec.g1Blocks * spec.g1DataCw + spec.g2Blocks * spec.g2DataCw;
  const size = spec.version * 4 + 17;
  const capBits = dataCw * 8;
  const bits: number[] = [];

  const pushBits = (val: number, len: number) => {
    for (let i = len - 1; i >= 0; i--) {
      bits.push((val >> i) & 1);
    }
  };

  pushBits(0b0100, 4);
  pushBits(payload.length, spec.version <= 9 ? 8 : 16);
  for (const b of payload) pushBits(b, 8);

  const term = Math.min(4, capBits - bits.length);
  for (let i = 0; i < term; i++) bits.push(0);
  while (bits.length % 8 !== 0) bits.push(0);
  let padIdx = 0;
  while (bits.length < capBits) {
    pushBits(padIdx % 2 === 0 ? 0xec : 0x11, 8);
    padIdx++;
  }

  const dataBytes = new Array<number>(dataCw).fill(0);
  for (let i = 0; i < dataCw; i++) {
    let b = 0;
    for (let j = 0; j < 8; j++) {
      b = (b << 1) | (bits[i * 8 + j] ?? 0);
    }
    dataBytes[i] = b;
  }

  const dataBlocks: number[][] = [];
  const ecBlocks: number[][] = [];
  let pos = 0;
  for (let i = 0; i < spec.g1Blocks; i++) {
    const blk = dataBytes.slice(pos, pos + spec.g1DataCw);
    pos += spec.g1DataCw;
    dataBlocks.push(blk);
    ecBlocks.push(computeReedSolomonEcc(blk, spec.ecPerBlock));
  }
  for (let i = 0; i < spec.g2Blocks; i++) {
    const blk = dataBytes.slice(pos, pos + spec.g2DataCw);
    pos += spec.g2DataCw;
    dataBlocks.push(blk);
    ecBlocks.push(computeReedSolomonEcc(blk, spec.ecPerBlock));
  }

  const interleaved: number[] = [];
  const maxD = Math.max(spec.g1DataCw, spec.g2DataCw);
  for (let i = 0; i < maxD; i++) {
    for (const blk of dataBlocks) {
      if (i < blk.length) interleaved.push(blk[i] ?? 0);
    }
  }
  for (let i = 0; i < spec.ecPerBlock; i++) {
    for (const ec of ecBlocks) {
      interleaved.push(ec[i] ?? 0);
    }
  }

  const base = new Array<boolean>(size * size).fill(false);
  const isFunc = new Array<boolean>(size * size).fill(false);
  const setFunc = (r: number, c: number, dark: boolean) => {
    base[r * size + c] = dark;
    isFunc[r * size + c] = true;
  };

  const drawFinder = (top: number, left: number) => {
    for (let dr = -1; dr <= 7; dr++) {
      for (let dc = -1; dc <= 7; dc++) {
        const r = top + dr;
        const c = left + dc;
        if (r >= 0 && r < size && c >= 0 && c < size) {
          const dark =
            dr >= 0 &&
            dr <= 6 &&
            dc >= 0 &&
            dc <= 6 &&
            (dr === 0 || dr === 6 || dc === 0 || dc === 6 || (dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4));
          setFunc(r, c, dark);
        }
      }
    }
  };

  drawFinder(0, 0);
  drawFinder(0, size - 7);
  drawFinder(size - 7, 0);

  for (let i = 8; i < size - 8; i++) {
    const dark = i % 2 === 0;
    setFunc(6, i, dark);
    setFunc(i, 6, dark);
  }

  const centers = ALIGN_CENTERS[spec.version - 1] ?? [];
  for (const r0 of centers) {
    for (const c0 of centers) {
      if ((r0 === 6 && c0 === 6) || (r0 === 6 && c0 === size - 7) || (r0 === size - 7 && c0 === 6)) {
        continue;
      }
      for (let dr = -2; dr <= 2; dr++) {
        for (let dc = -2; dc <= 2; dc++) {
          setFunc(r0 + dr, c0 + dc, Math.max(Math.abs(dr), Math.abs(dc)) !== 1);
        }
      }
    }
  }

  for (let i = 0; i < 9; i++) {
    if (i !== 6) {
      setFunc(8, i, false);
      setFunc(i, 8, false);
    }
  }
  for (let i = 0; i < 8; i++) {
    setFunc(8, size - 1 - i, false);
    setFunc(size - 1 - i, 8, false);
  }
  setFunc(size - 8, 8, true);

  if (spec.version >= 7) {
    const vbits = VERSION_INFO_7_TO_10[spec.version - 7] ?? 0;
    for (let i = 0; i < 18; i++) {
      const dark = ((vbits >> i) & 1) !== 0;
      const a = size - 11 + (i % 3);
      const b = Math.floor(i / 3);
      setFunc(a, b, dark);
      setFunc(b, a, dark);
    }
  }

  let bitIdx = 0;
  const totalBits = interleaved.length * 8;
  let right = size - 1;
  let upward = true;
  while (right >= 1) {
    if (right === 6) right -= 1;
    for (let step = 0; step < size; step++) {
      const r = upward ? size - 1 - step : step;
      for (let dx = 0; dx < 2; dx++) {
        const c = right - dx;
        if (!isFunc[r * size + c]) {
          let dark = false;
          if (bitIdx < totalBits) {
            const byte = interleaved[bitIdx >> 3] ?? 0;
            dark = ((byte >> (7 - (bitIdx & 7))) & 1) !== 0;
          }
          base[r * size + c] = dark;
          bitIdx++;
        }
      }
    }
    right -= 2;
    upward = !upward;
  }

  let bestModules = base;
  let bestPenalty = Number.POSITIVE_INFINITY;
  for (let mask = 0; mask < 8; mask++) {
    const candidate = base.slice();
    for (let r = 0; r < size; r++) {
      for (let c = 0; c < size; c++) {
        if (!isFunc[r * size + c] && maskCondition(mask, r, c)) {
          candidate[r * size + c] = !candidate[r * size + c];
        }
      }
    }
    applyFormatBits(candidate, size, FORMAT_INFO_L[mask] ?? 0x77c4);
    const penalty = evaluatePenalty(candidate, size);
    if (penalty < bestPenalty) {
      bestPenalty = penalty;
      bestModules = candidate;
    }
  }

  return { version: spec.version, size, modules: bestModules };
}

/**
 * Renders `text` into a crisp, offline pure-DOM `<svg>` element with a 4-module white quiet zone
 * (guarantees instant camera recognition on both pitch-black dark and pure-white light themes).
 */
export function createQrSvgElement(text: string, displaySizePx = 196): SVGSVGElement {
  const qr = encodeQrMatrix(text);
  const quiet = 4;
  const vb = qr.size + quiet * 2;
  const ns = "http://www.w3.org/2000/svg";

  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", `0 0 ${vb} ${vb}`);
  svg.setAttribute("width", String(displaySizePx));
  svg.setAttribute("height", String(displaySizePx));
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", "Device pairing QR code");
  svg.setAttribute("shape-rendering", "crispEdges");

  const bg = document.createElementNS(ns, "rect");
  bg.setAttribute("width", String(vb));
  bg.setAttribute("height", String(vb));
  bg.setAttribute("fill", "#ffffff");
  svg.append(bg);

  // Merge adjacent dark modules into horizontal path segments for ultra-lean SVG DOM (single <path>).
  const parts: string[] = [];
  for (let r = 0; r < qr.size; r++) {
    let c = 0;
    while (c < qr.size) {
      if (!qr.modules[r * qr.size + c]) {
        c++;
        continue;
      }
      const start = c;
      while (c < qr.size && qr.modules[r * qr.size + c]) c++;
      const runLen = c - start;
      parts.push(`M${start + quiet},${r + quiet}h${runLen}v1h-${runLen}z`);
    }
  }

  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", parts.join(""));
  path.setAttribute("fill", "#000000");
  svg.append(path);
  return svg;
}
