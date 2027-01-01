package io.github.alexsjones.narsil

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import io.github.alexsjones.narsil.core.Paired
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Where the token is kept: encrypted with a key that cannot leave the phone's keystore. */
class Vault(context: Context) {
    private val kept = context.getSharedPreferences("computer", Context.MODE_PRIVATE)

    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(NAME, null) as? SecretKey)?.let { return it }
        val spec = KeyGenParameterSpec.Builder(NAME, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply { init(spec) }.generateKey()
    }

    fun keep(paired: Paired) {
        val cipher = Cipher.getInstance(CIPHER).apply { init(Cipher.ENCRYPT_MODE, key()) }
        val sealed = cipher.doFinal(paired.token.toByteArray())
        kept.edit()
            .putString("host", paired.host).putInt("port", paired.port).putString("computer", paired.computer)
            .putString("iv", Base64.encodeToString(cipher.iv, Base64.NO_WRAP))
            .putString("token", Base64.encodeToString(sealed, Base64.NO_WRAP))
            .apply()
    }

    /** Null when there is none, or when it can no longer be opened: then the phone is paired again. */
    fun read(): Paired? = runCatching {
        val bytes = { name: String -> Base64.decode(kept.getString(name, null) ?: return null, Base64.NO_WRAP) }
        val cipher = Cipher.getInstance(CIPHER).apply { init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes("iv"))) }
        val host = kept.getString("host", null) ?: return null
        Paired(host, kept.getInt("port", 0), String(cipher.doFinal(bytes("token"))), kept.getString("computer", null) ?: host)
    }.getOrNull()

    fun clear() = kept.edit().clear().apply()

    private companion object {
        const val NAME = "narsil-token"
        const val CIPHER = "AES/GCM/NoPadding"
    }
}
