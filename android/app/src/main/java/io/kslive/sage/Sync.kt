package io.kslive.sage


internal data class RemoteFile(val version:Version, val size:Int)
internal data class TreeListing(val files:Map<String,RemoteFile>, val protected:Set<String> = emptySet()) {
    fun check(changes:Map<String,Entry>) {
        for ((path,item) in changes) {
            ensure(path.note() && safePath(path) && !item.conflict && item.base==files[path]?.version) {
                tr("Сначала проверь версии изменённых заметок.","Review conflicting edits first.")
            }
            if (item.local!=null) {
                ensure(path !in protected && parents(path).none { it in protected } &&
                    protected.none { it.startsWith("$path/") } &&
                    files.keys.none { it.startsWith("$path/") || path.startsWith("$it/") }) {
                    tr("Путь «$path» уже занят в GitHub. Переименуй заметку.","“$path” is taken on GitHub. Rename the note.")
                }
            }
        }
    }
}
internal data class Server(val head:RemoteHead, val canWrite:Boolean)
internal data class Revision(val sha:String, val subject:String, val time:Long?)
internal interface Remote {
    fun history(head:String):List<Revision> = emptyList()
    fun head():Server
    fun listing(head:RemoteHead):TreeListing
    fun fetch(head:RemoteHead, files:Map<String,RemoteFile>, vault:Vault, progress:(String)->Unit)
    fun publish(sent:Index, vault:Vault):RemoteHead
    fun cancel() {}
}

/** Called off the main thread, one sync at a time. Never hold a vault lock
 * across network I/O. Failed reads leave the previous manifest intact. */
internal class Sync(private val vault:Vault, private val remote:Remote) {
    fun run(push:Boolean, progress:(String)->Unit):Server {
        progress(tr("Проверяю GitHub…","Checking GitHub…"))
        val server=remote.head()
        val head=server.head
        head.checkAgainst(vault.index)
        if (head.sha==vault.index.head && (!push || vault.index.changes.isEmpty())) return server
        progress(tr("Сверяю список файлов…","Comparing file lists…"))
        val listing=remote.listing(head)
        val missing=listing.files.filter { (_,file) -> !vault.has(file.version) }
        if (missing.isNotEmpty()) remote.fetch(head, missing, vault, progress)
        ensure(listing.files.all { vault.has(it.value.version) }) { tr("GitHub вернул не все файлы. Попробуй ещё раз.","GitHub did not return every file. Try again.") }
        progress(tr("Сохраняю файлы…","Saving files…"))
        vault.merge(head,listing.files.mapValues { it.value.version })
        val sent=vault.index
        if (!push || sent.conflicts.isNotEmpty() || sent.changes.isEmpty()) return server
        ensure(server.canWrite) { tr("Файлы сохранены на устройстве. Токену нужен доступ на запись в Contents.","Files saved on this device. Your token needs write access to Contents.") }
        listing.check(sent.changes)
        progress(tr("Отправляю правки…","Sending edits…"))
        val published=remote.publish(sent,vault)
        vault.acknowledge(sent,published)
        return Server(published,true)
    }
}
