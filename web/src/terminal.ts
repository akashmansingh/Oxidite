import { Terminal, type ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import "@xterm/xterm/css/xterm.css";

export type ThemeName =
  | "onyx"
  | "verdigris"
  | "cuprite"
  | "patina"
  | "dracula"
  | "gruvbox-dark"
  | "nord"
  | "one-dark"
  | "solarized-dark"
  | "solarized-light"
  | "high-contrast-dark"
  | "high-contrast-light";

export interface ThemeDef {
  label: string;
  acc: string;
  acc2: string;
  term: ITheme;
}

export const THEMES: Record<ThemeName, ThemeDef> = {
  onyx: {
    label: "Onyx",
    acc: "#5b8cff",
    acc2: "#5ad7ff",
    term: {
      background: "#000000",
      foreground: "#e8ebf5",
      cursor: "#5b8cff",
      selectionBackground: "#5b8cff44",
      black: "#1b1e2b",
      red: "#ff5470",
      green: "#34c47c",
      yellow: "#ffcb6b",
      blue: "#5b8cff",
      magenta: "#b69cff",
      cyan: "#5ad7ff",
      white: "#e8ebf5",
      brightBlack: "#7c8296",
      brightRed: "#ff758c",
      brightGreen: "#5fe29f",
      brightYellow: "#ffe08f",
      brightBlue: "#8ab0ff",
      brightMagenta: "#d0bfff",
      brightCyan: "#8aecff",
      brightWhite: "#ffffff",
    },
  },
  verdigris: {
    label: "Verdigris",
    acc: "#2fe0c0",
    acc2: "#e8b04b",
    term: {
      background: "#030a09",
      foreground: "#d9efe8",
      cursor: "#2fe0c0",
      selectionBackground: "#2fe0c044",
      black: "#12302b",
      red: "#e8743b",
      green: "#2fe0a0",
      yellow: "#e8b04b",
      blue: "#2fe0c0",
      magenta: "#9ad0ff",
      cyan: "#7ee0c4",
      white: "#d9efe8",
      brightBlack: "#6c9088",
      brightRed: "#f0905e",
      brightGreen: "#5ff0be",
      brightYellow: "#f0c474",
      brightBlue: "#60f0d6",
      brightMagenta: "#bedfff",
      brightCyan: "#a6f0db",
      brightWhite: "#ffffff",
    },
  },
  cuprite: {
    label: "Cuprite",
    acc: "#ff5a3c",
    acc2: "#ffb347",
    term: {
      background: "#0b0605",
      foreground: "#f2e3da",
      cursor: "#ff5a3c",
      selectionBackground: "#ff5a3c44",
      black: "#2b1913",
      red: "#ff5a3c",
      green: "#6fcf5a",
      yellow: "#ffb347",
      blue: "#ff7a59",
      magenta: "#f2a6c0",
      cyan: "#ffd27a",
      white: "#f2e3da",
      brightBlack: "#98796d",
      brightRed: "#ff7d66",
      brightGreen: "#8de07b",
      brightYellow: "#ffc770",
      brightBlue: "#ff9c82",
      brightMagenta: "#f7c2d4",
      brightCyan: "#ffe0a0",
      brightWhite: "#ffffff",
    },
  },
  patina: {
    label: "Patina",
    acc: "#1651c9",
    acc2: "#0f7c78",
    term: {
      background: "#cbdacf",
      foreground: "#0b2a24",
      cursor: "#1651c9",
      selectionBackground: "#1651c933",
      black: "#0b2a24",
      red: "#b3261e",
      green: "#1b8a4b",
      yellow: "#9a6a00",
      blue: "#1651c9",
      magenta: "#7a3fb0",
      cyan: "#0f7c78",
      white: "#d8e3da",
      brightBlack: "#46665d",
      brightRed: "#d9382f",
      brightGreen: "#25ad5e",
      brightYellow: "#be8400",
      brightBlue: "#2a6be0",
      brightMagenta: "#9859d4",
      brightCyan: "#16a19c",
      brightWhite: "#ffffff",
    },
  },
  dracula: {
    label: "Dracula",
    acc: "#bd93f9",
    acc2: "#8be9fd",
    term: {
      background: "#282a36",
      foreground: "#f8f8f2",
      cursor: "#f8f8f2",
      selectionBackground: "#44475a",
      black: "#21222c",
      red: "#ff5555",
      green: "#50fa7b",
      yellow: "#f1fa8c",
      blue: "#bd93f9",
      magenta: "#ff79c6",
      cyan: "#8be9fd",
      white: "#f8f8f2",
      brightBlack: "#6272a4",
      brightRed: "#ff6e6e",
      brightGreen: "#69ff94",
      brightYellow: "#ffffa5",
      brightBlue: "#d6acff",
      brightMagenta: "#ff92df",
      brightCyan: "#a4ffff",
      brightWhite: "#ffffff",
    },
  },
  "gruvbox-dark": {
    label: "Gruvbox Dark",
    acc: "#fabd2f",
    acc2: "#83a598",
    term: {
      background: "#282828",
      foreground: "#ebdbb2",
      cursor: "#ebdbb2",
      selectionBackground: "#504945",
      black: "#282828",
      red: "#cc241d",
      green: "#98971a",
      yellow: "#d79921",
      blue: "#458588",
      magenta: "#b16286",
      cyan: "#689d6a",
      white: "#a89984",
      brightBlack: "#928374",
      brightRed: "#fb4934",
      brightGreen: "#b8bb26",
      brightYellow: "#fabd2f",
      brightBlue: "#83a598",
      brightMagenta: "#d3869b",
      brightCyan: "#8ec07c",
      brightWhite: "#ebdbb2",
    },
  },
  nord: {
    label: "Nord",
    acc: "#88c0d0",
    acc2: "#81a1c1",
    term: {
      background: "#2e3440",
      foreground: "#d8dee9",
      cursor: "#d8dee9",
      selectionBackground: "#434c5e",
      black: "#3b4252",
      red: "#bf616a",
      green: "#a3be8c",
      yellow: "#ebcb8b",
      blue: "#81a1c1",
      magenta: "#b48ead",
      cyan: "#88c0d0",
      white: "#e5e9f0",
      brightBlack: "#4c566a",
      brightRed: "#bf616a",
      brightGreen: "#a3be8c",
      brightYellow: "#ebcb8b",
      brightBlue: "#81a1c1",
      brightMagenta: "#b48ead",
      brightCyan: "#8fbcbb",
      brightWhite: "#eceff4",
    },
  },
  "one-dark": {
    label: "One Dark",
    acc: "#61afef",
    acc2: "#56b6c2",
    term: {
      background: "#282c34",
      foreground: "#abb2bf",
      cursor: "#528bff",
      selectionBackground: "#3e4451",
      black: "#282c34",
      red: "#e06c75",
      green: "#98c379",
      yellow: "#e5c07b",
      blue: "#61afef",
      magenta: "#c678dd",
      cyan: "#56b6c2",
      white: "#abb2bf",
      brightBlack: "#5c6370",
      brightRed: "#e06c75",
      brightGreen: "#98c379",
      brightYellow: "#e5c07b",
      brightBlue: "#61afef",
      brightMagenta: "#c678dd",
      brightCyan: "#56b6c2",
      brightWhite: "#ffffff",
    },
  },
  "solarized-dark": {
    label: "Solarized Dark",
    acc: "#268bd2",
    acc2: "#2aa198",
    term: {
      background: "#002b36",
      foreground: "#839496",
      cursor: "#839496",
      selectionBackground: "#073642",
      black: "#073642",
      red: "#dc322f",
      green: "#859900",
      yellow: "#b58900",
      blue: "#268bd2",
      magenta: "#d33682",
      cyan: "#2aa198",
      white: "#eee8d5",
      brightBlack: "#002b36",
      brightRed: "#cb4b16",
      brightGreen: "#586e75",
      brightYellow: "#657b83",
      brightBlue: "#839496",
      brightMagenta: "#6c71c4",
      brightCyan: "#93a1a1",
      brightWhite: "#fdf6e3",
    },
  },
  "solarized-light": {
    label: "Solarized Light",
    acc: "#268bd2",
    acc2: "#2aa198",
    term: {
      background: "#fdf6e3",
      foreground: "#657b83",
      cursor: "#657b83",
      selectionBackground: "#eee8d5",
      black: "#073642",
      red: "#dc322f",
      green: "#859900",
      yellow: "#b58900",
      blue: "#268bd2",
      magenta: "#d33682",
      cyan: "#2aa198",
      white: "#eee8d5",
      brightBlack: "#002b36",
      brightRed: "#cb4b16",
      brightGreen: "#586e75",
      brightYellow: "#657b83",
      brightBlue: "#839496",
      brightMagenta: "#6c71c4",
      brightCyan: "#93a1a1",
      brightWhite: "#fdf6e3",
    },
  },
  "high-contrast-dark": {
    label: "High Contrast Dark",
    acc: "#4da3ff",
    acc2: "#00e5ff",
    term: {
      background: "#000000",
      foreground: "#ffffff",
      cursor: "#ffffff",
      selectionBackground: "#4da3ff66",
      black: "#000000",
      red: "#ff5555",
      green: "#00ff7f",
      yellow: "#ffff00",
      blue: "#4da3ff",
      magenta: "#ff66ff",
      cyan: "#00e5ff",
      white: "#ffffff",
      brightBlack: "#808080",
      brightRed: "#ff8080",
      brightGreen: "#66ff99",
      brightYellow: "#ffff66",
      brightBlue: "#80bfff",
      brightMagenta: "#ff99ff",
      brightCyan: "#66f0ff",
      brightWhite: "#ffffff",
    },
  },
  "high-contrast-light": {
    label: "High Contrast Light",
    acc: "#0044cc",
    acc2: "#006699",
    term: {
      background: "#ffffff",
      foreground: "#000000",
      cursor: "#000000",
      selectionBackground: "#0044cc33",
      black: "#000000",
      red: "#b00020",
      green: "#006622",
      yellow: "#805500",
      blue: "#0044cc",
      magenta: "#880088",
      cyan: "#006688",
      white: "#f0f0f0",
      brightBlack: "#444444",
      brightRed: "#d50000",
      brightGreen: "#008833",
      brightYellow: "#996600",
      brightBlue: "#0055ff",
      brightMagenta: "#aa00aa",
      brightCyan: "#0088aa",
      brightWhite: "#ffffff",
    },
  },
};

export interface TerminalOpts {
  fontFamily?: string;
  fontWeight?: "normal" | "500" | "bold";
  fontSize?: number;
  lineHeight?: number;
  cursorStyle?: "block" | "underline" | "bar";
  cursorBlink?: boolean;
  gpuRendering?: boolean;
  wordSeparator?: string;
  customKeyEventHandler?: (ev: KeyboardEvent) => boolean;
}

/** Detects mobile or constrained-RAM/CPU devices to keep terminal RAM and GPU usage lean. */
export function isLowEndOrMobileDevice(): boolean {
  if (typeof navigator === "undefined") return false;
  const mem = (navigator as Navigator & { deviceMemory?: number }).deviceMemory;
  const cores = navigator.hardwareConcurrency;
  const coarse = typeof matchMedia === "function" && matchMedia("(max-width: 900px), (pointer: coarse)").matches;
  return coarse || (typeof mem === "number" && mem <= 4) || (typeof cores === "number" && cores <= 4);
}

export function makeTerminal(
  host: HTMLElement,
  themeName: ThemeName = "onyx",
  opts: TerminalOpts = {},
): { term: Terminal; fit: FitAddon } {
  const selected = THEMES[themeName]?.term ?? THEMES.onyx.term;
  const constrained = isLowEndOrMobileDevice();
  const fontFamily = opts.fontFamily
    ? `"${opts.fontFamily}", "Sometype Mono", ui-monospace, monospace`
    : '"Sometype Mono", ui-monospace, monospace';
  const term = new Terminal({
    fontFamily,
    fontWeight: opts.fontWeight ?? "normal",
    fontSize: opts.fontSize ?? 14,
    lineHeight: opts.lineHeight ?? 1.2,
    cursorStyle: opts.cursorStyle ?? "block",
    cursorBlink: opts.cursorBlink ?? true,
    wordSeparator: opts.wordSeparator,
    // Keep mobile / low-RAM devices lean (1,500 lines vs 5,000 on desktop).
    scrollback: constrained ? 1500 : 5000,
    theme: selected,
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  if (opts.customKeyEventHandler) {
    term.attachCustomKeyEventHandler(opts.customKeyEventHandler);
  }
  term.open(host);
  // Avoid mobile WebGL context exhaustion & 20-40 MB VRAM glyph atlases per tab on phones/low-end devices.
  const enableWebgl = opts.gpuRendering !== false && !constrained;
  if (enableWebgl) {
    try {
      const gl = new WebglAddon();
      gl.onContextLoss(() => {
        try { gl.dispose(); } catch { /* already disposed */ }
      });
      term.loadAddon(gl);
      // xterm throws from a pending frame when a terminal is disposed before its WebGL renderer.
      const dispose = term.dispose.bind(term);
      term.dispose = () => { try { gl.dispose(); } catch { /* already gone */ } dispose(); };
    } catch {
      /* falls back to default renderer */
    }
  }
  fit.fit();
  return { term, fit };
}
