package org.oxidite.mobile.shared.security

// Platform-backed storage for secrets the mobile client must keep at rest,
// primarily the device token issued when pairing with a gateway.
//
// The token is a bearer credential for the user's terminal sessions, so the
// platform implementation must encrypt it at rest (Android: EncryptedSharedPreferences
// backed by AndroidKeyStore). Callers must never log returned values or store
// them in plain preferences, saved instance state, or analytics.
expect class SecureCredentialStore {
    // Persists the device token, replacing any previously stored value.
    fun saveDeviceToken(token: String)

    // Returns the stored device token, or null when the device has never
    // paired (or the store was cleared).
    fun readDeviceToken(): String?

    // Removes every secret held by this store.
    fun clear()
}
