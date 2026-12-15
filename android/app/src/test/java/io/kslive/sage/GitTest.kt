package io.kslive.sage

import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okio.Buffer
import org.json.JSONArray
import org.json.JSONObject
import org.junit.*
import org.junit.Assert.*
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayOutputStream
import java.util.concurrent.TimeUnit
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

class GitTest {
    @get:Rule val folder=TemporaryFolder()
    private val dir by lazy { folder.newFolder() }
    private val vault by lazy { Vault(dir) }
    private val server=MockWebServer()
    private val account=Account("qa/demo","dummy-for-loopback-only")
    private val a="a".repeat(40)
    private val b="b".repeat(40)
    private val c="c".repeat(40)
    private val d="d".repeat(40)
    private val path="Новая/Пример.md"
    private val source="Текст с Mac"
    private val version=Version(blobId(source.toByteArray()))
    private lateinit var git:GitHub
    @Before fun init() {
        server.start()
        git=GitHub(account,server.url("/"))
    }
    @After fun finish(){ server.shutdown() }
    private fun respond(body:String,code:Int=200) { server.enqueue(MockResponse().setResponseCode(code).setBody(body)) }
    private fun head(write:Boolean=true) {
        respond("""{"id":10,"default_branch":"notes/main","permissions":{"push":$write}}""")
        respond("""{"object":{"type":"commit","sha":"$a"}}""")
        respond("""{"sha":"$a","tree":{"sha":"$b"}}""")
    }
    private fun listing(rows:Map<String,String>,truncated:Boolean=false) {
        val files=JSONArray()
        (rows+mapOf(".obsidian/read.md" to "", "abc.json" to "preserve")).forEach { (name,text) ->
            val bytes=text.toByteArray()
            files.put(JSONObject().put("path",name).put("mode","100644").put("type","blob")
                .put("size",bytes.size).put("sha",blobId(bytes)))
        }
        files.put(JSONObject("""{"path":"link.md","mode":"120000","type":"blob"}"""))
        respond(JSONObject().put("sha",b).put("truncated",truncated).put("tree",files).toString())
    }
    private fun request(method:String,path:String):String {
        val req=checkNotNull(server.takeRequest(1,TimeUnit.SECONDS))
        assertEquals("/repos/qa/demo$path",req.path)
        assertEquals(method,req.method)
        assertEquals("Bearer "+account.token,req.getHeader("Authorization"))
        return req.body.readUtf8()
    }
    @Test fun listChoicesDoesNotFollowPaginationOrSendTokenToAnotherOrigin() {
        val dir=GitHubDirectory(account.token,server.url("/"))
        server.enqueue(MockResponse().addHeader("Link","<https://irrelevant.invalid/page/2>; rel=\"next\"")
            .setBody("""[{"full_name":"sample/first","private":true,"permissions":{"push":true}}]"""))
        respond("""[{"full_name":"sample/second","private":false,"permissions":{"push":false}}]""")
        val first=dir.page(1)
        assertTrue(first.more)
        assertEquals(RepositoryChoice("sample/first",true,false),first.rows.single())
        val second=dir.page(2)
        assertFalse(second.more)
        assertEquals(RepositoryChoice("sample/second",false,true),second.rows.single())
        for(page in 1..2) {
            val r=checkNotNull(server.takeRequest(1,TimeUnit.SECONDS))
            assertEquals("GET",r.method)
            assertEquals("/user/repos?per_page=100&sort=pushed&direction=desc&page=$page",r.path)
            assertEquals("Bearer "+account.token,r.getHeader("Authorization"))
        }
        assertEquals(2,server.requestCount)
    }

    @Test fun directoryHandlesEmptyAndUnauthorizedWithoutPersisting() {
        val dir=GitHubDirectory(account.token,server.url("/"))
        respond("[]")
        assertTrue(dir.page(1).rows.isEmpty())
        respond(account.token,401)
        val failure=runCatching { dir.page(1) }.exceptionOrNull()
        assertTrue(failure is Problem)
        assertFalse(failure.toString().contains(account.token))
        assertEquals(2,server.requestCount)
    }

    @Test fun historyPinnedToKnownCommitAndLimitedToFive() {
        respond("""[{"sha":"$a","commit":{"message":"Subject\nBody","committer":{"date":"2026-03-01T10:30:00Z"}}}]""")
        val item=git.history(a).single()
        assertEquals(a,item.sha)
        assertEquals("Subject",item.subject)
        assertNotNull(item.time)
        request("GET","/commits?sha=$a&per_page=5")
        respond("""[{"sha":"$b","commit":{"message":"Different head"}}]""")
        assertThrows(IllegalArgumentException::class.java) { git.history(a) }
        assertThrows(IllegalArgumentException::class.java) { git.history("../main") }
        assertEquals(2,server.requestCount)
    }

    private fun metadata() {
        request("GET","")
        request("GET","/git/ref/heads/notes/main")
        request("GET","/git/commits/$a")
        request("GET","/git/trees/$b?recursive=1")
    }
    private fun install() {
        head()
        listing(mapOf(path to source))
        respond(source)
        Sync(vault,git).run(false){}
        metadata()
        request("GET","/git/blobs/${version.sha}")
        assertEquals(listOf(path),vault.index.notes)
        assertEquals(source,vault.content(vault.index.entries.getValue(path).local!!))
        assertTrue(vault.index.changes.isEmpty())
    }
    @Test fun gitTreeCommitAndRename() {
        install()
        vault.move(path,"New.md",version)
        val edit=vault.save("New.md","Новое\n",version)
        head();listing(mapOf(path to source))
        respond("""{"sha":"$d"}""",201)
        respond("""{"sha":"$c","tree":{"sha":"$d"}}""",201)
        respond("""{"object":{"sha":"$c"}}""")
        val response=Sync(vault,git).run(true){}
        metadata()
        val tree=JSONObject(request("POST","/git/trees"))
        assertEquals(b,tree.getString("base_tree"))
        val changes=tree.getJSONArray("tree")
        assertEquals(2,changes.length())
        val rows=(0..1).map {changes.getJSONObject(it)}.associateBy {it.getString("path")}
        assertTrue(rows.getValue(path).has("sha") && rows.getValue(path).isNull("sha"))
        assertEquals("Новое\n",rows.getValue("New.md").getString("content"))
        val commit=JSONObject(request("POST","/git/commits"))
        assertEquals(a,commit.getJSONArray("parents").getString(0))
        assertEquals(d,commit.getString("tree"))
        val patch=JSONObject(request("PATCH","/git/refs/heads/notes/main"))
        assertEquals(c,patch.getString("sha"))
        assertFalse(patch.getBoolean("force"))
        assertEquals(c,response.head.sha)
        val reloaded=Vault(dir).index
        assertTrue(reloaded.changes.isEmpty())
        assertEquals(edit,reloaded.entries.getValue("New.md").base)
        assertFalse(path in reloaded.entries)
    }
    @Test fun staleRemoteCannotAcknowledgeLocalChanges() {
        install()
        val local=vault.save(path,"Правка",version)
        head();listing(mapOf(path to source))
        respond("""{"sha":"$d"}""")
        respond("""{"sha":"$c","tree":{"sha":"$d"}}""")
        respond("conflict",422)
        assertThrows(Problem::class.java){Sync(vault,git).run(true){}}
        val reloaded=Vault(dir).index
        assertEquals(a,reloaded.head)
        assertEquals(local,reloaded.changes.getValue(path).local)
        assertEquals(version,reloaded.entries.getValue(path).base)
    }
    @Test fun noWritesOnReadOnlyOrTruncated() {
        install()
        val local=vault.save(path,"Локальная",version)
        head(false);listing(mapOf(path to source))
        assertThrows(Problem::class.java){Sync(vault,git).run(true){}}
        metadata()
        head();listing(emptyMap(),true)
        assertThrows(Problem::class.java){Sync(vault,git).run(true){}}
        metadata()
        assertEquals(13,server.requestCount)
        assertEquals(local,vault.index.entries.getValue(path).local)
        assertEquals(version,vault.index.entries.getValue(path).base)
    }
    @Test fun archiveAndRedirectStripAuthorization() {
        val rows=(1..30).associate {"Планы/Заметка $it.md" to "Начало $it"}
        val bytes=ByteArrayOutputStream()
        ZipOutputStream(bytes).use { zip ->
            (mapOf("../other.md" to "Ignore") + rows).forEach { (name,body)->
                zip.putNextEntry(ZipEntry("qa-000001/$name"))
                zip.write(body.toByteArray());zip.closeEntry()
            }
        }
        val client=OkHttpClient.Builder().followRedirects(false).followSslRedirects(false)
            .addInterceptor { chain ->
                val req=chain.request()
                if (req.url.host=="codeload.github.com") {
                    assertNull(req.header("Authorization"))
                    chain.proceed(req.newBuilder().url(server.url("/archive")).build())
                } else chain.proceed(req)
            }.build()
        head();listing(rows)
        server.enqueue(MockResponse().setResponseCode(302).setHeader("Location","https://codeload.github.com/qa/demo/legacy.zip/$a?token=test"))
        server.enqueue(MockResponse().setBody(Buffer().write(bytes.toByteArray())))
        Sync(vault,GitHub(account,server.url("/"),client)).run(false){}
        metadata()
        request("GET","/zipball/$a")
        val req=server.takeRequest()
        assertEquals("/archive",req.path)
        assertNull(req.getHeader("Authorization"))
        assertEquals(30,vault.index.notes.size)
        assertEquals(30,Vault(dir).search("Начало").size)
        assertFalse(dir.parentFile!!.resolve("other.md").exists())
    }
    @Test fun unrecognizedRedirectAndInvalidBlob() {
        val rows=(1..10).associate {"$it.md" to "$it"}
        head();listing(rows)
        server.enqueue(MockResponse().setResponseCode(302).setHeader("Location","https://other.invalid/archive"))
        assertThrows(Problem::class.java) { Sync(vault,git).run(false){} }
        assertEquals(5,server.requestCount)
        assertEquals("",vault.index.head)
        head();listing(mapOf(path to source));respond("oops")
        assertThrows(Problem::class.java) { Sync(vault,git).run(false){} }
        assertEquals("",vault.index.head)
        for(url in listOf("https://codeload.github.com.other.invalid/","http://codeload.github.com/",
            "https://user@codeload.github.com/","https://codeload.github.com:9443/"))
            assertFalse(archiveUrl(url.toHttpUrl()))
    }
    @Test fun errorTextNeverEchoesSentToken() {
        respond(account.token,401)
        val failure=assertThrows(Problem::class.java) { git.head() }
        assertFalse(failure.hint.contains(account.token))
        assertFalse(account.toString().contains(account.token))
        assertEquals(1,server.requestCount)
    }
}
