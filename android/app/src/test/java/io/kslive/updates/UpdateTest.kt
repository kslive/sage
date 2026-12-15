package io.kslive.updates

import org.json.*
import org.junit.Test
import org.junit.Assert.*
import java.io.ByteArrayOutputStream
import java.net.URI
import java.security.MessageDigest

class UpdateTest {
    private val current=Version(0,1,0)
    private val offered=Version(0,2,7)
    private val original=BuildIdentity("app",current.toString(),123,setOf("cert"),false)
    private val candidate=original.copy(name=offered.toString(),code=124)
    private val bytes=ByteArray(600193){(it*7).toByte()}
    private val digest=MessageDigest.getInstance("SHA-256").digest(bytes).hex()
    private val release=Release(offered,"Notes",bytes.size.toLong(),digest)
    private fun entry(version:Version=offered)=JSONObject().apply {
        put("tag_name","android-v$version");put("body","Notes");put("draft",false);put("prerelease",false)
        put("assets",JSONArray().put(JSONObject().apply {
            put("state","uploaded");put("name",APK);put("digest","sha256:$digest")
            put("size",bytes.size);put("browser_download_url",release.copy(version=version).url.toString())
        }))
    }
    private fun parse(vararg values:JSONObject)=latest(JSONArray(values.toList()).toString(),current)
    @Test fun exactPublicChannel() {
        assertEquals(release,parse(entry(current),entry(),entry(Version(0,1,9))))
        assertEquals(Version(0,10,1),parse(entry(),entry(Version(0,10,1)))!!.version)
        assertNull(parse(entry(current),entry().put("tag_name","v9.2.1"),
            entry().put("draft",true),entry().put("prerelease",true),entry().put("tag_name","android-v1.2.3-beta")))
        for ((key,value) in listOf("digest" to "","digest" to "sha256:0","size" to -1,
            "browser_download_url" to "https://github.com/x/y","name" to "Sage.dmg")) {
            val item=entry()
            item.getJSONArray("assets").getJSONObject(0).put(key,value)
            assertNull(parse(item))
        }
    }
    @Test fun identityChecks() {
        assertTrue(mayUpdate(original,candidate,offered))
        for (invalid in listOf(candidate.copy(id="other"),candidate.copy(signers=setOf("other")),
            candidate.copy(code=122),candidate.copy(code=123),candidate.copy(debug=true),candidate.copy(name="1.0.0")))
            assertFalse(mayUpdate(original,invalid,offered))
        assertFalse(mayUpdate(original,candidate.copy(name=current.toString()),current))
        assertFalse(mayUpdate(original.copy(signers=emptySet()),candidate.copy(signers=emptySet()),offered))
    }
    @Test fun tamperingAndTruncation() {
        val out=ByteArrayOutputStream()
        checkedCopy(bytes.inputStream(),release,out){}
        assertArrayEquals(bytes,out.toByteArray())
        for (bad in listOf(bytes.copyOf(bytes.size-1),bytes+1.toByte(),bytes.clone().apply { set(55,0) })) {
            assertThrows(IllegalArgumentException::class.java){
                checkedCopy(bad.inputStream(),release,ByteArrayOutputStream()){}
            }
        }
    }
    @Test fun noArbitraryRedirect() {
        assertTrue(allowedRedirect(URI("https://release-assets.githubusercontent.com/file?test=1")))
        for (unsafe in listOf("https://release-assets.githubusercontent.com.invalid/f",
            "http://objects.githubusercontent.com/f","https://objects.githubusercontent.com:9843/f",
            "https://user@release-assets.githubusercontent.com/f","file:///tmp/file"))
            assertFalse(allowedRedirect(URI(unsafe)))
    }
}

