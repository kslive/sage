package io.kslive.updates

import org.json.JSONArray
import java.io.*
import java.net.URI
import java.security.MessageDigest
import javax.net.ssl.HttpsURLConnection

internal const val PRODUCT = "Sage"
internal const val REPO = "kslive/sage"
internal const val APK = "Sage-Android.apk"
private const val MAX_APK = 160L*1024*1024
private const val MAX_METADATA = 4*1024*1024
private val stable = Regex("""(0|[1-9]\d{0,5})\.(0|[1-9]\d{0,5})\.(0|[1-9]\d{0,5})""")
private val checksum = Regex("sha256:[a-f0-9]{64}")

internal data class Version(val major: Int, val minor: Int, val patch: Int) : Comparable<Version> {
    override fun compareTo(other: Version): Int =
        compareValuesBy(this, other, Version::major, Version::minor, Version::patch)
    override fun toString() = "$major.$minor.$patch"
    companion object {
        fun parse(value: String): Version? {
            val m = stable.matchEntire(value) ?: return null
            return Version(m.groupValues[1].toInt(),m.groupValues[2].toInt(),m.groupValues[3].toInt())
        }
    }
}

internal data class Release(val version: Version, val notes:String, val size:Long, val sha256:String) {
    val url get() = URI("https://github.com/$REPO/releases/download/android-v$version/$APK")
}
internal fun latest(metadata:String, current:Version):Release? {
    val releases = JSONArray(metadata)
    var newest:Release?=null
    for (i in 0 until releases.length()) {
        val item = releases.optJSONObject(i) ?: continue
        if (item.optBoolean("draft",true) || item.optBoolean("prerelease",true)) continue
        val tag = item.optString("tag_name")
        if (!tag.startsWith("android-v")) continue
        val version = Version.parse(tag.removePrefix("android-v")) ?: continue
        if (version <= (newest?.version ?: current)) continue
        val assets = item.optJSONArray("assets") ?: continue
        for (j in 0 until assets.length()) {
            val asset = assets.optJSONObject(j) ?: continue
            if (asset.optString("state")!="uploaded" || asset.optString("name")!=APK) continue
            val size = asset.optLong("size")
            val digest = asset.optString("digest")
            if (size !in 1..MAX_APK || !checksum.matches(digest)) continue
            val notes = if(item.isNull("body")) "" else item.optString("body").trim().take(2400)
            val release = Release(version, notes, size, digest.removePrefix("sha256:"))
            if (asset.optString("browser_download_url") == release.url.toString()) newest=release
        }
    }
    return newest
}
internal fun allowedRedirect(uri:URI):Boolean =
    uri.scheme=="https" && uri.userInfo==null && uri.fragment==null && uri.port in listOf(-1,443) &&
        uri.host in setOf("release-assets.githubusercontent.com","objects.githubusercontent.com",
            "github-releases.githubusercontent.com")

internal fun ByteArray.hex() = joinToString("") { "%02x".format(it.toInt() and 255) }
internal fun checkedCopy(input: InputStream, release: Release, out:OutputStream, percent:(Int)->Unit) {
    require(release.size in 1..MAX_APK)
    val digest=MessageDigest.getInstance("SHA-256")
    var received=0L
    var prev=-1
    val buffer=ByteArray(65536)
    while(true) {
        val n=input.read(buffer)
        if(n<0)break
        received+=n
        require(received<=release.size)
        digest.update(buffer,0,n)
        out.write(buffer,0,n)
        val value = (100*received/release.size).toInt()
        if (value!=prev) { prev=value; percent(value) }
    }
    require(received==release.size && digest.digest().hex()==release.sha256)
}

/** A public Android-only channel. Credentials used for other features never
 * enter this client, including on redirects to the GitHub release CDN. */
internal class ReleaseFeed {
    @Volatile private var active: HttpsURLConnection? = null
    fun cancel() { active?.disconnect() }
    private fun <T> read(uri:URI, redirects:Int, consume:(InputStream)->T):T {
        val connection=uri.toURL().openConnection() as HttpsURLConnection
        active=connection
        var next:URI?=null
        try {
            connection.instanceFollowRedirects=false
            connection.connectTimeout=8500
            connection.readTimeout=18500
            connection.useCaches=false
            connection.setRequestProperty("User-Agent","$PRODUCT-Android-Update")
            connection.setRequestProperty("Accept-Encoding","identity")
            if (uri.host=="api.github.com")
                connection.setRequestProperty("Accept","application/vnd.github+json")
            when(connection.responseCode) {
                200 -> return connection.inputStream.use(consume)
                301,302,303,307,308 -> {
                    check(redirects>0)
                    next=URI(checkNotNull(connection.getHeaderField("Location")))
                    check(allowedRedirect(next))
                }
                else -> throw IOException("Update feed unavailable")
            }
        } finally { connection.disconnect(); active=null }
        return read(checkNotNull(next),redirects-1,consume)
    }
    fun check(current:Version):Release? {
        return read(URI("https://api.github.com/repos/$REPO/releases?per_page=50"),0) { input ->
            val bytes=ByteArrayOutputStream()
            val block=ByteArray(16384)
            while(true) {
                val n=input.read(block)
                if (n<0) break
                require(bytes.size()+n<=MAX_METADATA)
                bytes.write(block,0,n)
            }
            latest(bytes.toString("UTF-8"),current)
        }
    }
    fun fetch(release:Release,to:File,progress:(Int)->Unit) {
        read(release.url,3) { input ->
            to.outputStream().use { out ->
                checkedCopy(input,release,out,progress)
                out.fd.sync()
            }
        }
    }
}

