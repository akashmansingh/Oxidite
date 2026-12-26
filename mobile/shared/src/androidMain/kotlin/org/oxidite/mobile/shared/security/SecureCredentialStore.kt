package org.oxidite.mobile.shared.security

import android.content.Context
import android.content.SharedPreferences
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey

// Android actual: values are encrypted with a AES256-GCM master key held in
// the AndroidKeyStore (hardware-backed when available), so the gateway token
// is unreadable even with root filesystem access or a stolen backup.
actual class SecureCredentialStore private constructor(
    private val prefs: SharedPreferences,
) {
    actual fun saveDeviceToken(token: String) {
        prefs.edit().putString(KEY_DEVICE_TOKEN, token).apply()
    }

    actual fun readDeviceToken(): String? = prefs.getString(KEY_DEVICE_TOKEN, null)

    actual fun clear() {
        prefs.edit().remove(KEY_DEVICE_TOKEN).apply()
    }

    companion object {
        private const val PREFS_FILE = "oxidite_secure_credentials"
        private const val KEY_DEVICE_TOKEN = "device_token"

        // Creation needs an Android Context, which common code cannot see,
        // so the activity constructs the store and injects it into the UI.
        fun create(context: Context): SecureCredentialStore {
            val masterKey = MasterKey.Builder(context)
                .setKeyScheme(MasterKey.KeyScheme.AES256_GCM)
                .build()
            val prefs = EncryptedSharedPreferences.create(
                context,
                PREFS_FILE,
                masterKey,
                EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
                EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM,
            )
            return SecureCredentialStore(prefs)
        }
    }
}
