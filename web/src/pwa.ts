/**
 * PWA-first installation & Service Worker lifecycle helper.
 * Supports native Android/Desktop Chrome/Edge `beforeinstallprompt` as well as
 * non-intrusive iOS Safari "Add to Home Screen" guidance (which protects IndexedDB vault).
 */

const DISMISS_KEY = "oxidite.pwa_banner_dismissed";

export interface BeforeInstallPromptEvent extends Event {
  prompt(): Promise<void>;
  userChoice: Promise<{ outcome: "accepted" | "dismissed"; platform: string }>;
}

export interface PwaInstallState {
  standalone: boolean;
  isIosSafari: boolean;
  canPromptInstall: boolean;
  dismissed: boolean;
}

export function isStandalonePwa(
  nav: { standalone?: boolean } = typeof navigator !== "undefined" ? (navigator as Navigator & { standalone?: boolean }) : {},
  matchMediaFn: ((q: string) => { matches: boolean }) | undefined = typeof matchMedia === "function" ? matchMedia : undefined,
): boolean {
  if (nav.standalone === true) return true;
  return Boolean(matchMediaFn?.("(display-mode: standalone)").matches);
}

export function isIosSafariBrowser(userAgent = typeof navigator !== "undefined" ? navigator.userAgent : ""): boolean {
  const ua = userAgent.toLowerCase();
  const isIos = /iphone|ipad|ipod/.test(ua);
  const isSafari = ua.includes("safari") && !ua.includes("crios") && !ua.includes("fxios") && !ua.includes("edgios");
  return isIos && isSafari;
}

export function isBannerDismissed(): boolean {
  try {
    return localStorage.getItem(DISMISS_KEY) === "1";
  } catch {
    return false;
  }
}

export function dismissInstallBanner(): void {
  try {
    localStorage.setItem(DISMISS_KEY, "1");
  } catch {
    // Ignore storage errors
  }
}

export interface PwaBannerCallbacks {
  onStateChange(state: PwaInstallState): void;
}

export interface PwaController {
  triggerInstall(): Promise<boolean>;
  dismiss(): void;
}

export function initPwa(callbacks: PwaBannerCallbacks): PwaController {
  let deferredPrompt: BeforeInstallPromptEvent | null = null;
  let dismissed = isBannerDismissed();
  const standalone = isStandalonePwa();
  const isIosSafari = isIosSafariBrowser();

  const emit = () => {
    callbacks.onStateChange({
      standalone,
      isIosSafari,
      canPromptInstall: deferredPrompt !== null,
      dismissed,
    });
  };

  // Register security-hardened Service Worker only in secure contexts (HTTPS Tailscale or localhost)
  if (
    typeof navigator !== "undefined" &&
    "serviceWorker" in navigator &&
    typeof window !== "undefined" &&
    window.isSecureContext
  ) {
    void navigator.serviceWorker.register("/sw.js", { scope: "/" }).catch(() => {
      // Non-fatal in dev or embedded WebView
    });
  }

  if (typeof window !== "undefined") {
    window.addEventListener("beforeinstallprompt", (ev) => {
      ev.preventDefault();
      deferredPrompt = ev as BeforeInstallPromptEvent;
      emit();
    });
    window.addEventListener("appinstalled", () => {
      deferredPrompt = null;
      dismissed = true;
      dismissInstallBanner();
      emit();
    });
  }

  emit();

  return {
    async triggerInstall(): Promise<boolean> {
      if (!deferredPrompt) return false;
      try {
        await deferredPrompt.prompt();
        const choice = await deferredPrompt.userChoice;
        deferredPrompt = null;
        if (choice.outcome === "accepted") {
          dismissed = true;
          dismissInstallBanner();
          emit();
          return true;
        }
        emit();
        return false;
      } catch {
        return false;
      }
    },
    dismiss(): void {
      dismissed = true;
      dismissInstallBanner();
      emit();
    },
  };
}
