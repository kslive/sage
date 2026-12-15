package io.kslive.sage

import android.app.Application
import android.os.SystemClock
import androidx.compose.runtime.*
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.*
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.json.JSONObject
import java.net.SocketTimeoutException
import java.net.UnknownHostException
import java.io.IOException
import java.net.URI
import java.net.URLDecoder

internal enum class Sheet { SETTINGS, TOKEN, NEW, RENAME, DELETE, LOGOUT, CONFLICT, INSERT, EXTERNAL }
internal interface RepositoryProvider {
    fun forAccount(account:Account):Remote
    fun directory(token:String):RepositoryDirectory
}

internal class SageModel(val app:Application) : AndroidViewModel(app) {
    private val accounts=Accounts(app)
    private var account:Account?=null
    private val pending=Mutex()
    private var activeRemote:Remote?=null
    private var auto:Job?=null
    private var searchJob:Job?=null
    val options=Options(app)
    private var visible=false
    private var lastAttempt:Long?=null
    private var lastEdit:Long?=null
    private var alarmId=0L
    var lastSuccess by mutableLongStateOf(0L); private set
    private var stamp=0L
    val editor=EditorHandle()
    var vault by mutableStateOf<Vault?>(null); private set
    var started by mutableStateOf(false); private set
    var busy by mutableStateOf(false); private set
    var switching by mutableStateOf(false); private set
    var saving by mutableStateOf(false); private set
    var status by mutableStateOf(""); private set
    var repo by mutableStateOf(""); private set
    var error by mutableStateOf<String?>(null); private set
    var alert by mutableStateOf<String?>(null)
    var saveError by mutableStateOf<String?>(null); private set
    var note by mutableStateOf<Document?>(null); private set
    var raw by mutableStateOf(accounts.markdown)
        private set
    var viewing by mutableStateOf(false); private set
    var hideFiles by mutableStateOf(false)
    var sheet by mutableStateOf<Sheet?>(null)
    var paths by mutableStateOf(Index()); private set
    var expanded by mutableStateOf(setOf<String>()); private set
    var query by mutableStateOf(""); private set
    var hits by mutableStateOf(listOf<Hit>()); private set
    var searching by mutableStateOf(false); private set
    var external by mutableStateOf(""); private set
    var linkText by mutableStateOf(""); private set
    var newFolder by mutableStateOf(""); private set
    var readOnly by mutableStateOf(false); private set
    var sheetError by mutableStateOf<String?>(null); private set
    val title:String get()=repo.substringAfterLast('/')
    val loggedIn get()=vault!=null
    val header get()=when {
        saving -> tr("Сохраняю…","Saving…")
        busy -> status
        saveError!=null -> tr("Не сохранено","Not saved")
        paths.conflicts.isNotEmpty() -> tr("Проверить версии · ${paths.conflicts.size}","Review conflicts · ${paths.conflicts.size}")
        error!=null -> tr("Синхронизация не завершена","Sync incomplete")
        paths.changes.isNotEmpty() -> tr("На устройстве · ${paths.changes.size}","On device · ${paths.changes.size}")
        readOnly -> tr("Только чтение в GitHub","GitHub is read-only")
        else -> tr("Синхронизировано","Synced")
    }
    private fun source(a:Account)=(app as? RepositoryProvider)?.forAccount(a) ?: GitHub(a)

    init {
        editor.incoming=::event
        editor.failure={ saveError=tr("Редактор не ответил. Нажми «Повторить» для сохранения правок.","The editor stopped responding. Tap Retry to save changes.") }
        viewModelScope.launch {
            try {
                val restored=withContext(Dispatchers.IO) {
                    accounts.load()?.let { a -> a to Vault(accounts.path(a)).also { it.prune() } }
                }
                if (restored!=null) attach(restored.first,restored.second)
            } catch (e:Exception) {
                if (e is CancellationException) throw e
                error=tr("Не удалось открыть сохранённую библиотеку. Введи токен заново.","Could not open your saved notes. Paste the token again.")
            } finally { started=true }
            if (loggedIn) resumeSync()
        }
    }

    private fun hint(e:Exception):String = when(e) {
        is CancellationException -> throw e
        is Problem -> e.hint
        is UnknownHostException,is SocketTimeoutException -> tr("Нет связи с GitHub. Проверь интернет и повтори.","Cannot reach GitHub. Check your connection and try again.")
        is IOException -> tr("Не удалось связаться с GitHub или прочитать файл. Повтори попытку.","Could not reach GitHub or read a file. Try again.")
        else -> tr("Не удалось завершить синхронизацию. Проверь доступ к GitHub.","Sync failed. Check your GitHub permissions.")
    }
    private suspend fun attach(a:Account, store:Vault) {
        choices=null
        nextPage=0
        repo=a.repo
        account=a
        lastSuccess=accounts.lastSync(a)
        if (lastAttempt==null && options.rate.period!=null) {
            val age=if(lastSuccess>0L) (System.currentTimeMillis()-lastSuccess).coerceIn(0L,3_600_000L)
                else 3_600_000L
            lastAttempt=SystemClock.elapsedRealtime()-age
        }
        val wanted=accounts.last(a)?.takeIf { it in store.index.notes } ?:
            store.index.notes.firstOrNull { it.equals("README.md",true) } ?: store.index.notes.firstOrNull()
        val initial=wanted?.let { document(store,it) }
        vault=store
        paths=store.index
        note=initial
        expanded=wanted?.let(::parents).orEmpty()
        viewing=false
        sheet=null
        error=null
    }
    private suspend fun document(store:Vault,path:String):Document? {
        val ver=store.index.entries[path]?.local ?: return null
        val body=withContext(Dispatchers.IO) { store.content(ver) }
        return Document(path,++stamp,ver,body)
    }
    private fun progress(remote:Remote,text:String) {
        viewModelScope.launch { if (activeRemote===remote) status=text }
    }
    var choices by mutableStateOf<List<RepositoryChoice>?>(null); private set
    var nextPage by mutableIntStateOf(0); private set
    private var activeDirectory:RepositoryDirectory?=null
    private var cancelRequested=false

    fun resetChoice() {
        if (busy) return
        choices=null
        nextPage=0
        error=null
    }
    fun discover(input:String, more:Boolean=false) {
        if (busy || loggedIn) return
        val token=input.trim()
        try { validateToken(token) } catch (e:Problem) { error=e.hint;return }
        val page=if (more) nextPage else 1
        if(page<=0) return
        val directory=(app as? RepositoryProvider)?.directory(token) ?: GitHubDirectory(token)
        activeDirectory=directory
        cancelRequested=false
        error=null
        busy=true
        status=tr("Ищу репозитории…","Looking for repositories…")
        viewModelScope.launch {
            var only:String?=null
            try {
                val result=withContext(Dispatchers.IO) { directory.page(page) }
                if (cancelRequested) return@launch
                val rows=((if(more) choices.orEmpty() else emptyList())+result.rows).distinctBy { it.name.lowercase() }
                when {
                    rows.isEmpty() -> error=tr("Нет доступных репозиториев. Проверь токен или укажи адрес вручную.","No repositories found. Check the token or enter a repository manually.")
                    !more && rows.size==1 && !result.more -> only=rows.single().name
                    else -> {
                        choices=rows
                        nextPage=if (result.more) page+1 else 0
                    }
                }
            } catch (e:Exception) {
                if (!cancelRequested) error=hint(e)
            } finally {
                activeDirectory=null
                busy=false
                status=""
            }
            if (!cancelRequested) only?.let { login(it,token) }
        }
    }

    fun login(input:String, token:String) {
        if (busy) return
        val changing=loggedIn
        val a=try { Account(if(changing) repo else input.trim(),token.trim()) }
            catch(e:Problem) { if(changing) sheetError=e.hint else error=e.hint;return }
        error=null;sheetError=null
        cancelRequested=false
        status=tr("Подключаюсь…","Connecting…");busy=true
        viewModelScope.launch {
            try {
                val remote=source(a)
                activeRemote=remote
                val result=withContext(Dispatchers.IO) {
                    val store=vault ?: Vault(accounts.path(a)).also { it.prune() }
                    val result=Sync(store,remote).run(false) { progress(remote,it) }
                    accounts.save(a)
                    store to result
                }
                lastAttempt=SystemClock.elapsedRealtime()
                if (changing) {
                    account=a
                    sheet=null
                    reconcile()
                } else attach(a,result.first)
                readOnly=!result.second.canWrite
                if (paths.changes.isEmpty()) synced(a)
                schedule()
            } catch (e:Exception) {
                if (!cancelRequested) { if (changing) sheetError=hint(e) else error=hint(e) }
            } finally { activeRemote=null;busy=false;status="" }
        }
    }
    fun cancelLogin() { cancelRequested=true;activeDirectory?.cancel();activeRemote?.cancel() }

    fun show(page:Sheet,folder:String="") {
        sheetError=null
        if(page==Sheet.NEW) newFolder=folder
        sheet=page
    }
    fun closeSheet(){ if (!switching) { sheet=null;sheetError=null } }
    fun changeMode(value:Boolean) { raw=value;accounts.markdown=value }
    fun folder(path:String) { expanded=if (path in expanded) expanded-path else expanded+path }

    fun search(text:String) {
        query=text.take(240)
        searchJob?.cancel()
        if (query.isBlank()) { hits=emptyList();searching=false;return }
        val store=vault ?: return
        val q=query
        searching=true
        searchJob=viewModelScope.launch {
            try {
                delay(130)
                hits=withContext(Dispatchers.Default) { store.search(q) { ensureActive() } }
            } catch(e:Exception) { if(e is CancellationException) throw e;alert=tr("Не удалось закончить поиск.","Could not complete the search.") }
            finally { if (query==q) searching=false }
        }
    }

    private fun event(data:JSONObject) {
        val doc=note ?: return
        if (doc.epoch!=data.optLong("epoch",-1L)) return
        when(data.optString("type")) {
            "dirty" -> saving=true
            "doc" -> if(data.has("text")) input(doc.epoch,data.optLong("seq"),data.getString("text"))
            "openLink" -> follow(data.optString("href"))
            "requestLink" -> { linkText=data.optString("label").take(320); show(Sheet.INSERT) }
        }
    }

    fun input(epoch:Long,seq:Long,text:String) {
        val doc=note ?: return
        if (doc.epoch!=epoch || seq<=doc.seq) return
        doc.seq=seq;doc.body=text;doc.unsaved=true;saving=true
        viewModelScope.launch { save(doc) }
    }
    private suspend fun save(doc:Document):Boolean = pending.withLock {
        val store=vault ?: return@withLock false
        if (!doc.unsaved || doc!==note) return@withLock true
        val at=doc.seq
        val body=doc.body
        try {
            val result=withContext(Dispatchers.IO) { store.save(doc.path,body,doc.version,protectDraft=true) }
            doc.version=result
            doc.unsaved=doc.seq!=at
            paths=store.index
            saveError=null
            if (paths.changes.isNotEmpty() && paths.conflicts.isEmpty()) schedule()
            true
        } catch(e:Exception) {
            if (e is CancellationException) throw e
            saveError=(e as? Problem)?.hint ?: tr("Не удалось сохранить заметку. Проверь свободное место.","Could not save your note. Check available storage.")
            false
        } finally { if (doc===note && at==doc.seq) saving=false }
    }

    private fun flush(blur:Boolean=false,after:suspend ()->Unit={}) {
        editor.snapshot(blur) {
            viewModelScope.launch {
                val doc=note
                if (doc==null || save(doc)) after()
            }
        }
    }
    fun pause(){ if(loggedIn) flush() }
    fun retrySave()=flush()
    fun copyText(copy:(String)->Unit) {
        val source=note ?: return
        editor.snapshot {
            if (source!==note) return@snapshot
            if (source.body.toByteArray().size>300_000) {
                alert=tr("Заметка слишком велика для буфера обмена Android.","This note is too large for the Android clipboard.")
            } else try {
                copy(source.body)
                if (android.os.Build.VERSION.SDK_INT<33) alert=tr("Markdown скопирован","Markdown copied")
            } catch (_:Exception) { alert=tr("Не удалось скопировать заметку.","Could not copy this note.") }
        }
    }
    // Foreground only. Stop the timer and invalidate an outstanding WebView
    // snapshot when the user changes policy, signs out or leaves Sage.
    private fun cancelAlarm() {
        alarmId++
        auto?.cancel()
        auto=null
    }

    fun resume() {
        visible=true
        if(started && loggedIn) resumeSync()
    }
    fun background() {
        visible=false
        cancelAlarm()
    }
    private fun resumeSync() {
        if (!visible || !options.enabled || busy || switching) return
        val now=SystemClock.elapsedRealtime()
        if (options.rate==SyncRate.EDIT && paths.changes.isEmpty()) {
            if (lastAttempt==null || now-(lastAttempt ?: now)>=60_000) sync()
            return
        }
        schedule(edited=false)
    }
    fun setRate(rate:SyncRate) {
        if (rate==options.rate) return
        options.setRateValue(rate)
        cancelAlarm()
        val now=SystemClock.elapsedRealtime()
        if (rate.period!=null) lastAttempt=now
        if (rate==SyncRate.EDIT) lastEdit=now
        schedule(edited=false)
    }
    fun setAuto(on:Boolean)=setRate(if(on) options.previousRate else SyncRate.MANUAL)

    private fun schedule(edited:Boolean=true) {
        val now=SystemClock.elapsedRealtime()
        if (edited) lastEdit=now
        if (!visible || !loggedIn || !options.enabled) return
        val rate=options.rate
        if (rate.period!=null && auto?.isActive==true) return
        cancelAlarm()
        if (rate==SyncRate.EDIT && (readOnly || paths.conflicts.isNotEmpty())) return
        val wait=rate.waitMillis(now,lastAttempt,lastEdit,paths.changes.isNotEmpty()) ?: return
        val id=alarmId
        auto=viewModelScope.launch {
            if (wait==0L) yield() else delay(wait)
            while (busy || switching || saving) delay(300)
            if (id!=alarmId || !visible || !loggedIn || rate!=options.rate) return@launch
            auto=null
            if (rate!=SyncRate.EDIT || (paths.changes.isNotEmpty() && paths.conflicts.isEmpty() && !readOnly)) sync()
        }
    }

    private fun synced(a:Account) {
        lastSuccess=System.currentTimeMillis()
        accounts.synced(a,lastSuccess)
    }

    fun sync(manual:Boolean=false) {
        if (busy || switching || (!manual && (!visible || !options.enabled))) return
        val a=account ?: return
        val store=vault ?: return
        val id=alarmId
        flush {
            if (busy || switching || vault!==store || a!==account) return@flush
            if (!manual && (id!=alarmId || !visible || !options.enabled)) return@flush
            cancelAlarm()
            busy=true
            error=null
            lastAttempt=SystemClock.elapsedRealtime()
            status=tr("Проверяю GitHub…","Checking GitHub…")
            val remote=source(a)
            activeRemote=remote
            try {
                val result=withContext(Dispatchers.IO) { Sync(store,remote).run(true) { progress(remote,it) } }
                readOnly=!result.canWrite
                if (store.index.conflicts.isEmpty()) synced(a)
                if (manual && store.index.changes.isEmpty()) alert=tr("Все заметки синхронизированы","All notes synced")
            } catch (e:Exception) {
                error=hint(e)
                if (manual) alert=error
            } finally {
                activeRemote=null
                busy=false
                status=""
                lastAttempt=SystemClock.elapsedRealtime()
                reconcile()
                if (options.rate.period!=null || error==null) schedule(edited=false)
            }
        }
    }

    suspend fun revisions(head:String):List<Revision> {
        val a=account ?: return emptyList()
        if (head.isBlank()) return emptyList()
        val remote=source(a)
        return try {
            val result=withContext(Dispatchers.IO) { remote.history(head) }
            if (a===account && paths.head==head) result else emptyList()
        } finally { if (!currentCoroutineContext().isActive) remote.cancel() }
    }

    private fun reconcile() {
        val store=vault ?: return
        paths=store.index
        if (query.isNotBlank()) search(query)
        val current=note ?: return
        if (paths.entries[current.path]?.local==current.version) return
        flush {
            if (switching || current!==note || current.unsaved) return@flush
            paths=store.index
            if (paths.entries[current.path]?.local==current.version) return@flush
            val v=current.seq
            val fresh=document(store,current.path)
            if (current===note && current.seq==v && !current.unsaved && !saving) {
                note=fresh
                if(fresh==null) viewing=false
            }
        }
    }
    private fun action(job:suspend (Vault)->Unit) {
        val store=vault ?: return
        if (switching) return
        flush(blur=true) {
            if (switching || vault!==store) return@flush
            switching=true
            sheetError=null
            try { job(store) } catch(e:Exception) {
                if (e is CancellationException) throw e
                val text=(e as? Problem)?.hint ?: tr("Не удалось сохранить изменения на устройстве.","Could not save changes on this device.")
                if (sheet==null) alert=text else sheetError=text
            } finally { switching=false }
        }
    }
    private suspend fun select(store:Vault,path:String,anchor:String?=null) {
        val a=account ?: return
        val doc=document(store,path) ?: throw Problem(tr("Заметка больше не существует.","The note no longer exists."))
        doc.heading=anchor
        note=doc
        saving=false
        viewing=true
        saveError=null
        expanded=expanded+parents(path)
        accounts.last(a,path)
    }
    fun open(path:String,anchor:String?=null) {
        if (path==note?.path) {
            viewing=true
            if (!anchor.isNullOrBlank()) editor.scroll(anchor)
        } else action { select(it,path,anchor) }
    }
    fun back()=action { viewing=false;hideFiles=false }
    fun changeName(value:String, create:Boolean) {
        val path=noteName(value) ?: run { sheetError=tr("Введи название заметки без скрытых папок.","Enter a note name without hidden folders.");return }
        action { store ->
            val old=note
            withContext(Dispatchers.IO) {
                if (create) store.create(path)
                else if (old!=null) store.move(old.path,path,old.version)
            }
            paths=store.index
            search("")
            select(store,path)
            sheet=null
            schedule()
        }
    }
    fun delete()=action { store ->
        val old=note ?: return@action
        withContext(Dispatchers.IO) { store.move(old.path,null,old.version) }
        account?.let { accounts.last(it,null) }
        paths=store.index
        note=null
        viewing=false
        hideFiles=false
        sheet=null
        if (query.isNotEmpty()) search(query)
        schedule()
    }
    fun resolve(path:String,entry:Entry,choice:Resolution)=action { store ->
        val copy=withContext(Dispatchers.IO) { store.resolve(path,entry,choice) }
        paths=store.index
        val target=copy ?: path
        if (target in paths.notes) select(store,target)
        else if (note?.path==path) { note=null;viewing=false;hideFiles=false }
        if(paths.conflicts.isEmpty()) { sheet=null;schedule() }
    }
    fun logout()=action { store ->
        val a=account ?: return@action
        ensure(!busy && store.index.changes.isEmpty()) { tr("Сначала отправь локальные правки в GitHub.","Sync your local edits to GitHub first.") }
        cancelAlarm()
        lastAttempt=null;lastEdit=null;lastSuccess=0L;readOnly=false
        search("")
        withContext(Dispatchers.IO) { accounts.logout(a) }
        note=null;vault=null;account=null;paths=Index()
        expanded=emptySet();sheet=null;error=null;viewing=false;hideFiles=false
        repo=""
    }

    private fun follow(link:String) {
        val raw=link.trim().removeSurrounding("<",">")
        if (raw.isBlank() || raw.length>3000) return
        val url=runCatching { URI(raw) }.getOrNull()
        if (url!=null && url.scheme?.lowercase() in listOf("https","http") && !url.host.isNullOrBlank() && url.userInfo==null) {
            external=raw
            show(Sheet.EXTERNAL)
            return
        }
        val from=note?.path ?: return
        val target=findNote(from,raw.substringBefore('#'),paths.notes)
        if (target==null) { alert=tr("Не удалось найти заметку по этой ссылке.","No note found for this link.");return }
        val heading=runCatching { URLDecoder.decode(raw.substringAfter('#',""),"UTF-8") }.getOrNull()
        open(target,heading)
    }
    override fun onCleared() {
        cancelAlarm()
        activeDirectory?.cancel()
        activeRemote?.cancel()
        editor.incoming=null
        editor.failure=null
        super.onCleared()
    }
}
