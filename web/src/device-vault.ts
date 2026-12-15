/**
 * Browser device vault providing local PIN-encrypted credential storage via IndexedDB and Web Crypto.
 *
 * Security invariants:
 * - Plaintext PINs or unencrypted device credentials are NEVER stored in browser storage
 *   (no localStorage, no sessionStorage, no cookies), and PINs are NEVER transmitted over the wire.
 * - Credentials are encrypted locally with AES-256-GCM using a key derived via PBKDF2-SHA-256
 *   (310,000 iterations, 128-bit random salt, 96-bit random IV) and bound with Additional
 *   Authenticated Data (AAD) tying the ciphertext to the current origin and deviceId.
 * - Progressive lockout backoff and automatic vault wipe after 10 consecutive wrong PINs protect
 *   against local offline UI guessing on a lost/unlocked phone or laptop.
 */

export interface EnrolledDeviceRecord {
  version?: number;
  deviceId: string;
  label: string;
  salt: Uint8Array;
  iv: Uint8Array;
  ciphertext: Uint8Array;
  iterations?: number;
  failedAttempts?: number;
  lockedUntilMs?: number;
}

export interface VaultLockoutStatus {
  failedAttempts: number;
  maxAttempts: number;
  remainingMs: number;
}

const DB_NAME = 'oxidite_vault';
const STORE_NAME = 'devices';
const KEY_CURRENT_DEVICE = 'current_device';
const LEGACY_PBKDF2_ITERATIONS = 100_000;
const PBKDF2_ITERATIONS = 310_000;
const VAULT_VERSION = 2;
const MAX_FAILED_ATTEMPTS = 10;

function computeCooldownMs(failedAttempts: number): number {
  if (failedAttempts <= 3) return 0;
  // 4 -> 5s, 5 -> 15s, 6 -> 30s, 7 -> 60s, 8 -> 120s, 9 -> 300s
  const table = [5_000, 15_000, 30_000, 60_000, 120_000, 300_000];
  const idx = Math.min(table.length - 1, failedAttempts - 4);
  return table[idx] ?? 300_000;
}

function currentOriginTag(): string {
  if (typeof location !== 'undefined' && typeof location.origin === 'string' && location.origin) {
    return location.origin;
  }
  return 'local';
}

function buildAadBytes(deviceId: string): Uint8Array {
  return new TextEncoder().encode(`oxidite-vault-v${VAULT_VERSION}:${currentOriginTag()}:${deviceId}`);
}

function closeDbQuietly(db: IDBDatabase | null): void {
  if (db && typeof db.close === 'function') {
    try {
      db.close();
    } catch {
      // Ignore close errors in mock/closing databases
    }
  }
}

export class DeviceVault {
  /**
   * Checks whether both IndexedDB and Web Crypto SubtleCrypto are available.
   */
  static isAvailable(): boolean {
    const hasIdb = typeof indexedDB !== 'undefined' && indexedDB !== null;
    const hasSubtle = typeof crypto !== 'undefined' && crypto !== null && Boolean(crypto.subtle);
    return hasIdb && hasSubtle;
  }

  private static getDb(): Promise<IDBDatabase> {
    if (!this.isAvailable()) {
      return Promise.reject(
        new Error('IndexedDB or Web Crypto is not available; unencrypted fallback is forbidden')
      );
    }

    return new Promise((resolve, reject) => {
      const request = indexedDB.open(DB_NAME, 1);

      request.onupgradeneeded = () => {
        const db = request.result;
        if (!db.objectStoreNames.contains(STORE_NAME)) {
          db.createObjectStore(STORE_NAME);
        }
      };

      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error ?? new Error('Failed to open device vault database'));
    });
  }

  private static async readRecord(): Promise<EnrolledDeviceRecord | null> {
    const db = await this.getDb();
    try {
      return await new Promise<EnrolledDeviceRecord | null>((resolve, reject) => {
        const tx = db.transaction([STORE_NAME], 'readonly');
        const store = tx.objectStore(STORE_NAME);
        const req = store.get(KEY_CURRENT_DEVICE);
        req.onsuccess = () => resolve((req.result as EnrolledDeviceRecord | undefined) ?? null);
        req.onerror = () => reject(req.error ?? new Error('Failed to read device from vault'));
      });
    } finally {
      closeDbQuietly(db);
    }
  }

  private static async writeRecord(record: EnrolledDeviceRecord): Promise<void> {
    const db = await this.getDb();
    try {
      await new Promise<void>((resolve, reject) => {
        const tx = db.transaction([STORE_NAME], 'readwrite');
        const store = tx.objectStore(STORE_NAME);
        const req = store.put(record, KEY_CURRENT_DEVICE);
        req.onsuccess = () => resolve();
        req.onerror = () => reject(req.error ?? new Error('Failed to save enrolled device in vault'));
      });
    } finally {
      closeDbQuietly(db);
    }
  }

  /**
   * Returns true if a device is currently enrolled in the vault.
   */
  static async hasEnrolledDevice(): Promise<boolean> {
    if (!this.isAvailable()) return false;
    try {
      return (await this.readRecord()) !== null;
    } catch {
      return false;
    }
  }

  /**
   * Returns the device ID and non-secret label of the enrolled device, or null.
   */
  static async getEnrolledInfo(): Promise<{ deviceId: string; label: string } | null> {
    if (!this.isAvailable()) return null;
    try {
      const rec = await this.readRecord();
      if (!rec) return null;
      return { deviceId: rec.deviceId, label: rec.label };
    } catch {
      return null;
    }
  }

  /**
   * Returns current local PIN lockout state for UI feedback.
   */
  static async getLockoutStatus(): Promise<VaultLockoutStatus> {
    if (!this.isAvailable()) {
      return { failedAttempts: 0, maxAttempts: MAX_FAILED_ATTEMPTS, remainingMs: 0 };
    }
    try {
      const rec = await this.readRecord();
      if (!rec) {
        return { failedAttempts: 0, maxAttempts: MAX_FAILED_ATTEMPTS, remainingMs: 0 };
      }
      const remainingMs = Math.max(0, (rec.lockedUntilMs ?? 0) - Date.now());
      return {
        failedAttempts: rec.failedAttempts ?? 0,
        maxAttempts: MAX_FAILED_ATTEMPTS,
        remainingMs,
      };
    } catch {
      return { failedAttempts: 0, maxAttempts: MAX_FAILED_ATTEMPTS, remainingMs: 0 };
    }
  }

  /**
   * Updates only the non-secret cached display label of the currently enrolled device.
   */
  static async updateLabel(newLabel: string): Promise<void> {
    const clean = newLabel.trim().slice(0, 64);
    if (!clean || !this.isAvailable()) return;
    try {
      const rec = await this.readRecord();
      if (!rec) return;
      await this.writeRecord({ ...rec, label: clean });
    } catch {
      // Non-fatal metadata update
    }
  }

  /**
   * Derives an AES-GCM wrapping key using PBKDF2-SHA-256 with the user PIN and salt.
   */
  private static async deriveKey(
    pin: string,
    salt: Uint8Array,
    iterations = PBKDF2_ITERATIONS
  ): Promise<CryptoKey> {
    const enc = new TextEncoder();
    const pinKey = await crypto.subtle.importKey(
      'raw',
      enc.encode(pin),
      { name: 'PBKDF2' },
      false,
      ['deriveKey']
    );

    return crypto.subtle.deriveKey(
      {
        name: 'PBKDF2',
        salt: salt as BufferSource,
        iterations,
        hash: 'SHA-256',
      },
      pinKey,
      { name: 'AES-GCM', length: 256 },
      false,
      ['encrypt', 'decrypt']
    );
  }

  /**
   * Enrolls a device by encrypting the server credential using AES-256-GCM + AAD and saving it to IndexedDB.
   */
  static async enroll(
    deviceId: string,
    token: string,
    label: string,
    pin: string
  ): Promise<void> {
    if (!this.isAvailable()) {
      throw new Error('IndexedDB or Web Crypto is not available; unencrypted fallback is forbidden');
    }

    if (!pin || pin.length < 6) {
      throw new Error('PIN must be at least 6 characters');
    }

    const salt = new Uint8Array(16);
    crypto.getRandomValues(salt);

    const iv = new Uint8Array(12);
    crypto.getRandomValues(iv);

    const key = await this.deriveKey(pin, salt, PBKDF2_ITERATIONS);
    const enc = new TextEncoder();
    const aad = buildAadBytes(deviceId);
    const ciphertextBuffer = await crypto.subtle.encrypt(
      { name: 'AES-GCM', iv: iv as BufferSource, additionalData: aad as BufferSource },
      key,
      enc.encode(token)
    );

    const record: EnrolledDeviceRecord = {
      version: VAULT_VERSION,
      deviceId,
      label: label.trim().slice(0, 64) || 'Paired Device',
      salt,
      iv,
      ciphertext: new Uint8Array(ciphertextBuffer),
      iterations: PBKDF2_ITERATIONS,
      failedAttempts: 0,
      lockedUntilMs: 0,
    };

    await this.writeRecord(record);
  }

  /**
   * Unlocks the device credential using the user PIN with progressive brute-force lockout.
   * Throws an error if locked out, PIN is incorrect, or decryption/AAD verification fails.
   */
  static async unlock(pin: string): Promise<string> {
    if (!this.isAvailable()) {
      throw new Error('IndexedDB or Web Crypto is not available; unencrypted fallback is forbidden');
    }

    const record = await this.readRecord();
    if (!record) {
      throw new Error('No enrolled device found');
    }

    const now = Date.now();
    const remainingMs = (record.lockedUntilMs ?? 0) - now;
    if (remainingMs > 0) {
      const waitSecs = Math.ceil(remainingMs / 1000);
      throw new Error(`Too many incorrect PIN attempts. Try again in ${waitSecs}s.`);
    }

    let decryptedBuffer: ArrayBuffer;
    try {
      const key = await this.deriveKey(
        pin,
        record.salt,
        record.iterations ?? LEGACY_PBKDF2_ITERATIONS
      );
      const decryptParams: AesGcmParams =
        (record.version ?? 1) >= 2
          ? {
              name: 'AES-GCM',
              iv: record.iv as BufferSource,
              additionalData: buildAadBytes(record.deviceId) as BufferSource,
            }
          : { name: 'AES-GCM', iv: record.iv as BufferSource };

      decryptedBuffer = await crypto.subtle.decrypt(
        decryptParams,
        key,
        record.ciphertext as BufferSource
      );
    } catch {
      const nextAttempts = (record.failedAttempts ?? 0) + 1;
      if (nextAttempts >= MAX_FAILED_ATTEMPTS) {
        await this.forget();
        throw new Error(
          'Too many incorrect PIN attempts. Local vault was wiped for security — please re-pair this device.'
        );
      }

      const cooldownMs = computeCooldownMs(nextAttempts);
      await this.writeRecord({
        ...record,
        failedAttempts: nextAttempts,
        lockedUntilMs: cooldownMs > 0 ? Date.now() + cooldownMs : 0,
      });

      const left = MAX_FAILED_ATTEMPTS - nextAttempts;
      if (cooldownMs > 0) {
        throw new Error(
          `Incorrect PIN. Wait ${Math.ceil(cooldownMs / 1000)}s before retrying (${left} attempts left before wipe).`
        );
      }
      throw new Error(`Incorrect PIN (${left} attempts remaining before local wipe).`);
    }

    if ((record.failedAttempts ?? 0) > 0 || (record.lockedUntilMs ?? 0) > 0) {
      await this.writeRecord({ ...record, failedAttempts: 0, lockedUntilMs: 0 }).catch(() => {
        // Non-fatal: decryption already succeeded; do not miscount a storage glitch as wrong PIN.
      });
    }
    return new TextDecoder().decode(decryptedBuffer);
  }

  /**
   * Forgets the enrolled device by removing its record from IndexedDB.
   */
  static async forget(): Promise<void> {
    if (!this.isAvailable()) return;
    let db: IDBDatabase | null = null;
    try {
      db = await this.getDb();
      await new Promise<void>((resolve, reject) => {
        const tx = db!.transaction([STORE_NAME], 'readwrite');
        const store = tx.objectStore(STORE_NAME);
        const req = store.delete(KEY_CURRENT_DEVICE);
        req.onsuccess = () => resolve();
        req.onerror = () => reject(req.error ?? new Error('Failed to delete device from vault'));
      });
    } catch {
      // Ignored if DB is already gone or cannot open
    } finally {
      closeDbQuietly(db);
    }
  }
}
