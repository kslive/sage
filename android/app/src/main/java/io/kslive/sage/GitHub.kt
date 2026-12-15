package io.kslive.sage

import okhttp3.*
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.zip.ZipInputStream

private const val GITHUB="https://api.github.com/"
private const val JSON="application/vnd.github+json"
private const val MAX_METADATA=24*1024*1024
private const val ZIP_LIMIT=512L*1024*1024

internal fun InputStream.bounded(max:Int):ByteArray {
    val result=ByteArrayOutputStream(minOf(max,65536))
    val buf=ByteArray(32768)
    while (true) {
        val n=read(buf)
        if (n<0) break
        ensure(n<=max-result.size()) { tr("GitHub вернул слишком большой файл.","GitHub returned a file that is too large.") }
        result.write(buf,0,n)
    }
    return result.toByteArray()
}

internal fun archiveUrl(url:HttpUrl) = url.scheme=="https" && url.host=="codeload.github.com" &&
    url.port==443 && url.username.isEmpty() && url.password.isEmpty() && url.fragment==null

private fun githubClient()=OkHttpClient.Builder().connectTimeout(12,TimeUnit.SECONDS)
        .readTimeout(45,TimeUnit.SECONDS).callTimeout(180,TimeUnit.SECONDS)
        .followRedirects(false).followSslRedirects(false).retryOnConnectionFailure(false).build()

internal abstract class GitHubSession(
    private val token:String, protected val api:HttpUrl, private val client:OkHttpClient
) {
    init { validateToken(token) }
    private val stopped=AtomicBoolean(false)
    @Volatile private var active:Call?=null
    protected fun stop() { stopped.set(true); active?.cancel() }
    protected fun request(url:HttpUrl, accept:String=JSON):Request.Builder {
        require(url.scheme==api.scheme && url.host==api.host && url.port==api.port)
        return Request.Builder().url(url)
            .header("Authorization","Bearer $token")
            .header("Accept",accept)
            .header("User-Agent","Sage-Android")
            .header("X-GitHub-Api-Version","2022-11-28")
    }
    protected fun <T> send(request:Request,redirect:Boolean=false,block:(Response)->T):T {
        val call=client.newCall(request)
        active=call
        try {
            if (stopped.get()) throw IOException("cancelled")
            return call.execute().use { response ->
                if (!response.isSuccessful && !(redirect && response.code==302)) {
                    val write=request.method!="GET"
                    throw Problem(when(response.code) {
                        401 -> tr("GitHub отклонил токен. Проверь срок его действия.","GitHub rejected the token. Check its expiration date.")
                        403,429 -> if (response.header("X-RateLimit-Remaining")=="0" || response.code==429)
                            tr("Лимит GitHub исчерпан. Повтори синхронизацию позже.","GitHub rate limit reached. Try syncing later.")
                            else if (write) tr("GitHub запретил запись. Проверь права Contents и защиту ветки.","GitHub rejected the write. Check Contents permissions and branch protection.")
                            else tr("GitHub запретил чтение. Проверь доступ токена к Contents.","GitHub denied read access. Check Contents permissions.")
                        404 -> if (write) tr("Нет права на запись. Проверь доступ токена к репозиторию.","Write access denied. Check the token’s repository permissions.")
                            else tr("Репозиторий или ветка недоступны. Проверь токен и название.","Repository or branch unavailable. Check your token and the repository name.")
                        409,422 -> if (write) tr("Ветка изменилась или защищена. Правки на устройстве, повтори синхронизацию.","The branch changed or is protected. Edits are saved on this device. Try syncing again.")
                            else tr("Репозиторий должен содержать хотя бы один коммит.","The repository needs at least one commit.")
                        in 300..399 -> tr("Репозиторий перенесён. Проверь его адрес.","The repository moved. Check its location.")
                        else -> tr("GitHub временно недоступен (${response.code}). Повтори позже.","GitHub is temporarily unavailable (${response.code}). Try again later.")
                    })
                }
                block(response)
            }
        } finally { if (active===call) active=null }
    }
}

internal data class RepositoryChoice(val name:String, val privateRepo:Boolean, val readOnly:Boolean)
internal data class RepositoryPage(val rows:List<RepositoryChoice>, val more:Boolean)

internal interface RepositoryDirectory {
    fun page(number:Int):RepositoryPage
    fun cancel()
}

/** Enumerate metadata only. The login screen keeps the token in memory until a
 * successful first pull. Construct page URLs locally, never follow a Link URL. */
internal class GitHubDirectory(
    token:String, api:HttpUrl=GITHUB.toHttpUrl(), client:OkHttpClient=githubClient()
):GitHubSession(token,api,client),RepositoryDirectory {
    override fun cancel()=stop()
    override fun page(number:Int):RepositoryPage {
        require(number>0)
        val query=api.newBuilder().addPathSegments("user/repos").addQueryParameter("per_page","100")
            .addQueryParameter("sort","pushed").addQueryParameter("direction","desc")
            .addQueryParameter("page",number.toString()).build()
        return send(request(query).build()) { response ->
            val list=JSONArray(utf8(response.body!!.byteStream().bounded(MAX_METADATA)))
            require(list.length()<=100)
            val choices=List(list.length()) { i ->
                val row=list.getJSONObject(i)
                val name=row.getString("full_name")
                ensure(validRepo(name)) { tr("Проверь название репозитория.","Check the repository name.") }
                val ro=row.optBoolean("archived") || row.optJSONObject("permissions")?.optBoolean("push",true)==false
                RepositoryChoice(name,row.optBoolean("private"),ro)
            }
            RepositoryPage(choices.distinctBy { it.name.lowercase() },
                response.headers("Link").any { it.contains("rel=\"next\"",ignoreCase=true) })
        }
    }
}

internal class GitHub(
    account:Account,
    api:HttpUrl=GITHUB.toHttpUrl(),
    client:OkHttpClient=githubClient()
):GitHubSession(account.token,api,client),Remote {
    private val repo=api.newBuilder().addPathSegment("repos").addPathSegments(account.repo).build()
    override fun cancel()=stop()
    private fun url(path:String=""):HttpUrl.Builder = repo.newBuilder().apply {
        if (path.isNotEmpty()) addPathSegments(path)
    }
    private fun json(url:HttpUrl, verb:String="GET", body:JSONObject?=null): JSONObject {
        val query=request(url)
        if (body!=null) query.method(verb,body.toString().toRequestBody("application/json".toMediaType()))
        return send(query.build()) { response -> JSONObject(utf8(response.body!!.byteStream().bounded(MAX_METADATA))) }
    }

    override fun history(head:String):List<Revision> {
        require(validSha.matches(head))
        val endpoint=url("commits").addQueryParameter("sha",head)
            .addQueryParameter("per_page","5").build()
        return send(request(endpoint).build()) { response ->
            val rows=JSONArray(utf8(response.body!!.byteStream().bounded(2*1024*1024)))
            require(rows.length()<=5)
            List(rows.length()) { i ->
                val row=rows.getJSONObject(i)
                val id=row.getString("sha")
                require(validSha.matches(id) && (i!=0 || head==id))
                val commit=row.getJSONObject("commit")
                val subject=commit.getString("message").lineSequence().first().trim().take(240)
                    .filterNot { it.isISOControl() || it in '\u202a'..'\u202e' || it in '\u2066'..'\u2069' }
                val time=commit.optJSONObject("committer")?.optString("date")?.let {
                    runCatching { java.time.Instant.parse(it).toEpochMilli() }.getOrNull()
                }
                Revision(id,subject,time)
            }
        }
    }

    override fun head():Server {
        val info=json(repo)
        val id=info.getLong("id")
        val branch=info.getString("default_branch")
        ensure(branch.isNotBlank() && branch.split('/').none { it.isBlank() || it=="." || it==".." }) {
            tr("Не удалось определить ветку GitHub.","Could not determine the default GitHub branch.")
        }
        val ref=json(url("git/ref/heads").addPathSegments(branch).build()).getJSONObject("object")
        val sha=ref.getString("sha")
        ensure(validSha.matches(sha) && ref.getString("type")=="commit") { tr("Неверная ссылка Git.","Invalid Git reference.") }
        val commit=json(url("git/commits/$sha").build())
        require(commit.getString("sha")==sha)
        val tree=commit.getJSONObject("tree").getString("sha")
        return Server(RemoteHead(id,branch,sha,tree),info.optJSONObject("permissions")?.optBoolean("push",true) != false &&
            !info.optBoolean("archived"))
    }

    override fun listing(head:RemoteHead):TreeListing {
        val response=json(url("git/trees/${head.tree}").addQueryParameter("recursive","1").build())
        ensure(response.getString("sha")==head.tree && !response.getBoolean("truncated")) {
            tr("GitHub вернул неполное дерево. Ничего не перезаписано.","GitHub returned a partial tree. No files were overwritten.")
        }
        val rows=response.getJSONArray("tree")
        val files=linkedMapOf<String,RemoteFile>()
        val protected=hashSetOf<String>()
        var total=0L
        var texts=0L
        ensure(rows.length()<=100000) { tr("Слишком много объектов в репозитории.","The repository contains too many objects.") }
        for (i in 0 until rows.length()) {
            val obj=rows.getJSONObject(i)
            val path=obj.getString("path")
            val mode=obj.getString("mode")
            val type=obj.getString("type")
            if (type=="tree") continue
            if (type!="blob" || mode!="100644" && mode!="100755" || !path.supported()) {
                protected+=path
                continue
            }
            val size=obj.getLong("size")
            if (!path.note() && size>IMAGE_LIMIT) { protected+=path; continue }
            ensure(size>=0 && (!path.note() || size<=NOTE_LIMIT)) {
                tr("Файл «$path» превышает 4 МБ. Синхронизация остановлена.","“$path” exceeds 4 MB. Sync stopped.")
            }
            total+=size
            if (path.note()) texts+=size
            ensure(total<=LIBRARY_LIMIT && texts<=TEXT_LIMIT && files.size<ENTRY_LIMIT) {
                tr("Хранилище слишком большое для этой версии Sage.","This repository is too large for this version of Sage.")
            }
            require(path !in files)
            files[path]=RemoteFile(Version(obj.getString("sha"),mode),size.toInt())
        }
        return TreeListing(files,protected)
    }

    override fun fetch(head:RemoteHead, files:Map<String,RemoteFile>, vault:Vault,progress:(String)->Unit) {
        val all=files.entries.distinctBy { it.value.version.sha }
        var done=0
        fun next() {
            done++
            if (done==1 || done%15==0 || done==all.size) progress(tr("Загружаю файлы · $done из ${all.size}","Downloading files · $done of ${all.size}"))
        }
        if (all.size>8) {
            progress(tr("Загружаю хранилище…","Downloading repository…"))
            fun unpack(response:Response) {
                ensure(response.body!!.contentLength()<=ZIP_LIMIT) { tr("Архив GitHub слишком большой.","The GitHub archive is too large.") }
                readArchive(response.body!!.byteStream(),files,vault,::next)
            }
            val signed=send(request(url("zipball/${head.sha}").build()).build(),true) { response ->
                if (response.code==302) {
                    val link=response.header("Location")?.let { response.request.url.resolve(it) }
                    ensure(link!=null && archiveUrl(link)) { tr("GitHub вернул неизвестный адрес архива.","GitHub returned an unexpected archive URL.") }
                    link
                } else { unpack(response);null }
            }
            if (signed!=null) {
                // A fresh request strips the PAT on the cross-origin redirect.
                send(Request.Builder().url(signed).header("User-Agent","Sage-Android").build(),block=::unpack)
            }
        }
        val missing=all.filterNot { vault.has(it.value.version) }
        ensure(missing.size<=24) { tr("В архиве отсутствуют файлы. Проверь доступ к содержимому репозитория.","Some files are missing from the archive. Check repository permissions.") }
        for ((path,file) in missing) {
            val request=request(url("git/blobs/${file.version.sha}").build(),"application/vnd.github.raw+json")
            val data=send(request.build()) { it.body!!.byteStream().bounded(file.size) }
            vault.cache(file.version,data,path.note())
            next()
        }
    }

    override fun publish(sent:Index,vault:Vault):RemoteHead {
        val changes=JSONArray()
        for ((path,entry) in sent.changes) {
            require(safePath(path) && path.note() && !entry.conflict)
            val row=JSONObject().put("path",path).put("type","blob").put("mode",entry.local?.mode ?: entry.base!!.mode)
            when {
                entry.local==null -> row.put("sha",JSONObject.NULL)
                else -> row.put("content",vault.rawText(entry.local))
            }
            changes.put(row)
        }
        require(changes.length()>0)
        val tree=json(url("git/trees").build(),"POST",JSONObject().put("base_tree",sent.tree).put("tree",changes)).getString("sha")
        require(validSha.matches(tree))
        val commit=json(url("git/commits").build(),"POST",JSONObject()
            .put("message","Update notes from Sage for Android")
            .put("tree",tree).put("parents",JSONArray().put(sent.head)))
        val sha=commit.getString("sha")
        require(validSha.matches(sha) && commit.getJSONObject("tree").getString("sha")==tree)
        val result=json(url("git/refs/heads").addPathSegments(sent.branch).build(),"PATCH",
            JSONObject().put("sha",sha).put("force",false))
        ensure(result.getJSONObject("object").getString("sha")==sha) { tr("GitHub не подтвердил запись. Проверь синхронизацию.","GitHub did not confirm the write. Check the sync status.") }
        return RemoteHead(sent.repoId,sent.branch,sha,tree)
    }
}

// Read only blobs already listed by the Git tree. Never extract paths to disk.
// Bound decompression even for hidden entries, which ZipInputStream would
// otherwise drain silently when advancing to the next entry.
internal fun readArchive(input:InputStream, files:Map<String,RemoteFile>, vault:Vault,next:()->Unit) {
    val waiting=files.values.mapTo(hashSetOf()) { it.version.sha }
    val buffer=ByteArray(32768)
    ZipInputStream(input.buffered()).use { zip ->
        var budget=ZIP_LIMIT
        var count=0
        while (waiting.isNotEmpty()) {
            val entry=zip.nextEntry ?: break
            ensure(++count<=100000) { tr("В архиве слишком много файлов.","Too many files in the archive.") }
            val name=entry.name.substringAfter('/',"")
            val item=files[name]
            if (!entry.isDirectory && item!=null && item.version.sha in waiting) {
                val data=zip.bounded(item.size)
                budget-=data.size
                if (data.size==item.size && blobId(data)==item.version.sha) {
                    vault.cache(item.version,data,name.note())
                    waiting.remove(item.version.sha)
                    next()
                }
            } else {
                while (true) {
                    val n=zip.read(buffer)
                    if(n<0) break
                    budget-=n
                    ensure(budget>=0L) { tr("Архив GitHub слишком большой.","The GitHub archive is too large.") }
                }
            }
            ensure(budget>=0L) { tr("Архив GitHub слишком большой.","The GitHub archive is too large.") }
        }
    }
}
