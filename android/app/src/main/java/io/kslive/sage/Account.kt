package io.kslive.sage

import android.app.Application
import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import org.json.JSONObject
import java.io.File
import java.security.KeyStore
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

internal fun validateToken(token:String) {
    ensure(token.length in 10..500 && token.all { it.code in 33..126 }) { tr("Вставь токен GitHub без пробелов.","Paste a GitHub token without spaces.") }
}

internal class Account(val repo: String, val token: String) {
    val key = MessageDigest.getInstance("SHA-256").digest(repo.lowercase().toByteArray()).hex()
    init {
        ensure(validRepo(repo)) { tr("Укажи GitHub-репозиторий в формате владелец/название.","Use the owner/repository format.") }
        validateToken(token)
    }
}

/** Android Keystore encrypts the only persisted copy of the GitHub credential.
 * The WebView and public release checker have no access to this class. */
internal class Accounts(private val app:Application) {
    private val alias="sage.github.pat.v1"
    private val prefs=app.getSharedPreferences("sage.session", Context.MODE_PRIVATE)
    private val raw=app.getSharedPreferences("sage.view",Context.MODE_PRIVATE)
    fun path(account:Account) = File(app.noBackupFilesDir,"notes/${account.key}")
    fun last(account:Account) = raw.getString("last.${account.key}",null)
    fun last(account:Account,name:String?) { raw.edit().putString("last.${account.key}",name).apply() }
    fun lastSync(account:Account) = raw.getLong("sync.${account.key}",0L)
    fun synced(account:Account,at:Long){raw.edit().putLong("sync.${account.key}",at).apply()}
    // Remove the discontinued list once when upgrading from the first test builds.
    init {
        val oldKeys=raw.all.keys.filter { it.startsWith("recent.") }
        if (oldKeys.isNotEmpty()) raw.edit().apply { oldKeys.forEach { remove(it) } }.apply()
    }
    var markdown:Boolean
        get()=raw.getBoolean("source",false)
        set(value){raw.edit().putBoolean("source",value).apply()}
    private fun key(create:Boolean):SecretKey {
        val ks=KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (ks.getKey(alias,null) as? SecretKey)?.let { return it }
        ensure(create) { tr("Android не может открыть сохранённый ключ. Вставь токен заново.","Android could not open the saved key. Paste your token again.") }
        val gen=KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES,"AndroidKeyStore")
        gen.init(KeyGenParameterSpec.Builder(alias,KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setKeySize(256).setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build())
        return gen.generateKey()
    }
    fun load():Account? {
        val stored=prefs.getString("credential",null) ?: return null
        val blob=Base64.decode(stored, Base64.NO_WRAP)
        check(blob.size>28)
        val cipher=Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE,key(false), GCMParameterSpec(128,blob,0,12))
        val data=cipher.doFinal(blob,12,blob.size-12)
        try {
            val obj=JSONObject(data.toString(Charsets.UTF_8))
            return Account(obj.getString("repo"),obj.getString("pat"))
        } finally { data.fill(0) }
    }
    fun save(account:Account) {
        val cipher=Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE,key(true))
        check(cipher.iv.size==12)
        val data=JSONObject().put("repo",account.repo).put("pat",account.token).toString().toByteArray()
        try {
            val blob=Base64.encodeToString(cipher.iv+cipher.doFinal(data),Base64.NO_WRAP)
            check(prefs.edit().putString("credential",blob).commit())
        } finally { data.fill(0) }
    }
    fun logout(account:Account) {
        check(prefs.edit().remove("credential").commit())
        raw.edit().remove("last.${account.key}").remove("sync.${account.key}").apply()
        val ks=KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        if (ks.containsAlias(alias)) ks.deleteEntry(alias)
        val dir=path(account)
        ensure(!dir.exists() || dir.deleteRecursively()) { tr("Токен удалён. Очисти локальную копию в настройках приложения.","Token removed. Clear the local copy in Android app settings.") }
    }
}
