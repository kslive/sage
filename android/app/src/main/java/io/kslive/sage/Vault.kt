package io.kslive.sage

import java.io.*
import java.nio.file.Files
import java.nio.file.StandardCopyOption.*
import java.util.concurrent.ConcurrentHashMap

// Git paths are keys only. Nothing from an archive is used as a path on the phone.
internal class Vault(private val dir: File) {
    private val objects = File(dir, "objects").apply { mkdirs() }
    private val manifest = File(dir, "state")
    private val texts = ConcurrentHashMap<String, String>()
    @Volatile var index = load()
        private set

    private fun load(): Index {
        if (!manifest.isFile) return Index()
        return DataInputStream(manifest.inputStream().buffered()).use { input ->
            require(input.readInt() == 0x53414701)
            val repo = input.readLong()
            val branch = input.readUTF()
            val head = input.readUTF()
            val tree = input.readUTF()
            val entries = linkedMapOf<String, Entry>()
            fun version(): Version? = if (input.readBoolean()) Version(input.readUTF(), input.readUTF()) else null
            val count = input.readInt()
            require(count in 0..ENTRY_LIMIT)
            repeat(count) {
                val path = input.readUTF()
                require(path.supported() && path !in entries)
                val entry = Entry(version(), version(), input.readBoolean(), input.readLong())
                for (v in listOfNotNull(entry.local,entry.base)) require(file(v).isFile)
                entries[path] = entry
            }
            require(input.read() == -1)
            Index(repo, branch, head, tree, entries)
        }
    }

    private fun file(v: Version) = File(objects, v.sha)
    private fun atomic(dest: File, write: (DataOutputStream) -> Unit) {
        val temp = File.createTempFile("sage-", ".part", dest.parentFile)
        try {
            FileOutputStream(temp).use { raw ->
                val out = DataOutputStream(raw.buffered())
                write(out)
                out.flush()
                raw.fd.sync()
            }
            Files.move(temp.toPath(), dest.toPath(), ATOMIC_MOVE, REPLACE_EXISTING)
        } finally { if (temp.exists()) temp.delete() }
    }

    private fun persist(next: Index) {
        if (next == index) return
        ensure(next.entries.size <= ENTRY_LIMIT) { tr("Слишком много файлов для мобильной версии Sage.","Too many files for Sage on Android.") }
        atomic(manifest) { output ->
            fun version(v: Version?) {
                output.writeBoolean(v != null)
                if (v != null) { output.writeUTF(v.sha); output.writeUTF(v.mode) }
            }
            output.writeInt(0x53414701)
            output.writeLong(next.repoId)
            output.writeUTF(next.branch)
            output.writeUTF(next.head)
            output.writeUTF(next.tree)
            output.writeInt(next.entries.size)
            next.entries.forEach { (name, entry) ->
                output.writeUTF(name)
                version(entry.base)
                version(entry.local)
                output.writeBoolean(entry.conflict)
                output.writeLong(entry.edited)
            }
        }
        index = next
    }

    // Only on startup, never while a fetch or a write is in flight.
    fun prune() {
        val keep = index.entries.values.flatMap { listOfNotNull(it.base?.sha, it.local?.sha) }.toHashSet()
        objects.listFiles()?.forEach { if (it.name !in keep && (it.name.matches(validSha) || it.name.endsWith(".part"))) it.delete() }
    }
    fun has(v: Version) = file(v).isFile
    fun cache(v: Version, data: ByteArray, markdown: Boolean) {
        ensure(data.size <= (if (markdown) NOTE_LIMIT else IMAGE_LIMIT) && blobId(data) == v.sha) {
            tr("Файл не прошёл проверку Git. Локальные заметки сохранены.","Git verification failed. Local notes are safe.")
        }
        if (markdown) utf8(data)
        if (!has(v)) atomic(file(v)) { it.write(data) }
    }
    fun rawText(v: Version): String = texts[v.sha] ?: run {
        val bytes = file(v).readBytes()
        ensure(bytes.size <= NOTE_LIMIT && blobId(bytes) == v.sha) { tr("Не удалось проверить локальную копию заметки.","Could not verify the local copy of the note.") }
        val value = utf8(bytes)
        if (texts.size > index.entries.size + 12) {
            val current = index.entries.values.mapNotNullTo(hashSetOf()) { it.local?.sha }
            texts.keys.removeAll { it !in current }
        }
        texts[v.sha] = value
        value
    }
    fun content(v: Version): String = rawText(v).removePrefix("\uFEFF").replace("\r\n","\n").replace('\r','\n')
    fun media(base: String, path: String): Pair<String, InputStream>? {
        val name = relativePath(base, path) ?: return null
        val type = name.mime() ?: return null
        val v = index.entries[name]?.local ?: return null
        return type to file(v).inputStream()
    }

    fun search(query: String, state: Index = index, check: () -> Unit = {}): List<Hit> {
        val term = query.trim()
        if (term.isEmpty()) return emptyList()
        return buildList {
            for (name in state.notes) {
                check()
                val rank = when {
                    name.title().equals(term,true) -> 0
                    name.title().startsWith(term,true) -> 1
                    name.title().contains(term,true) -> 2
                    name.contains(term,true) -> 3
                    else -> 4
                }
                var excerpt: String? = null
                if (rank == 4) {
                    val text = rawText(state.entries.getValue(name).local!!)
                    val pos = text.indexOf(term,ignoreCase=true)
                    if (pos < 0) continue
                    val from = (pos-32).coerceAtLeast(0)
                    excerpt = (if (from>0) "…" else "") + text.substring(from, minOf(text.length,pos+72))
                        .replace('\n',' ').replace('\r',' ').trim()
                }
                add(Hit(name,excerpt,rank))
            }
        }.sortedWith(compareBy<Hit> { it.rank }.thenBy { it.path.lowercase() })
    }

    private fun placeFree(name: String) {
        ensure(name.note() && safePath(name)) { tr("Проверь название заметки и папки.","Check the note and folder names.") }
        ensure(index.entries.none { (k,e) -> (e.local != null || e.conflict) &&
            (k.equals(name,true) || k.startsWith("$name/",true) || name.startsWith("$k/",true)) }) {
            tr("Это имя уже занято. Выбери другое.","This name is taken. Choose a different one.")
        }
    }

    @Synchronized fun create(path: String, body: String = ""): Version {
        placeFree(path)
        return save(path, body, null)
    }

    @Synchronized fun save(path: String, body: String, expected: Version?, protectDraft:Boolean=false): Version {
        require(path.note() && safePath(path))
        val old = index.entries[path]
        val diverged = old?.local != expected
        // A pull may finish between the WebView's last event and durable save.
        // Keep both versions even if the other side deleted the note.
        ensure(!diverged || (protectDraft && expected != null && old?.changed != true)) {
            tr("Заметка изменилась во время редактирования. Сохрани текст как копию.","The note changed while you were editing. Save a separate copy.")
        }
        val prev = expected?.let(::rawText).orEmpty()
        if (old?.local != null && content(old.local) == body) return old.local
        val prefix = if (prev.startsWith('\uFEFF')) "\uFEFF" else ""
        val text = prefix + if ("\r\n" in prev && '\n' !in prev.replace("\r\n","")) body.replace("\n","\r\n") else body
        val data = text.toByteArray()
        ensure(data.size <= NOTE_LIMIT && utf8(data) == text) { tr("Заметка превышает 4 МБ или содержит некорректный символ.","The note exceeds 4 MB or contains an invalid character.") }
        val version = Version(blobId(data), expected?.mode ?: old?.base?.mode ?: "100644")
        cache(version, data, true)
        val entry = Entry(old?.base, version, (diverged || old?.conflict == true) && old?.base != version, System.currentTimeMillis())
        persist(index.copy(entries = index.entries + (path to entry)))
        return version
    }

    @Synchronized fun move(from: String, to: String?, expected: Version) {
        val old = index.entries[from]
        ensure(from.note() && old != null && old.local == expected && !old.conflict) {
            tr("Заметка изменилась. Сначала проверь её версию.","The note changed. Check its current version first.")
        }
        if (to == from) return
        val entries = index.entries.toMutableMap()
        if (to != null) {
            placeFree(to)
            entries[to] = Entry(entries[to]?.base, expected, edited = System.currentTimeMillis())
        }
        if (old!!.base == null) entries.remove(from)
        else entries[from] = old.copy(local=null)
        persist(index.copy(entries=entries))
    }

    /** Compare each local version with the last common Git version, including deletions. */
    @Synchronized fun merge(incoming: RemoteHead, files: Map<String, Version>) {
        incoming.checkAgainst(index)
        val entries = linkedMapOf<String, Entry>()
        for (path in index.entries.keys + files.keys) {
            val old = index.entries[path]
            val now = files[path]
            require(path.supported() && (now == null || has(now)))
            val entry = when {
                old == null || !old.changed -> Entry(now, now, edited=old?.edited ?: 0L)
                now == old.local -> Entry(now, now, edited=old.edited)
                now == old.base -> old
                else -> old.copy(base=now, conflict=true)
            }
            if (entry.local != null || entry.base != null) entries[path] = entry
        }
        persist(Index(incoming.repoId, incoming.branch, incoming.sha, incoming.tree, entries))
    }

    /** A local edit may finish while GitHub is receiving a commit. Mark only the
     * exact versions that were sent as synced and leave subsequent edits dirty. */
    @Synchronized fun acknowledge(sent:Index, published:RemoteHead) {
        published.checkAgainst(index)
        check(index.head == sent.head)
        val items=index.entries.toMutableMap()
        sent.changes.forEach { (name,version) ->
            val current=items[name]
            if (version.local == null && current?.local == null) items.remove(name)
            else items[name]=Entry(version.local,current?.local,edited=current?.edited ?: 0L)
        }
        persist(index.copy(head=published.sha,tree=published.tree,entries=items))
    }

    @Synchronized fun resolve(path: String, expected: Entry, choice: Resolution): String? {
        val old = index.entries[path]
        ensure(old == expected && expected.conflict) { tr("Версии изменились. Проверь их ещё раз.","The versions changed. Please review them again.") }
        val items = index.entries.toMutableMap()
        var copy: String? = null
        if (choice == Resolution.BOTH && expected.local != null) {
            copy = freeCopy(path)
            items[copy] = Entry(null, expected.local, edited=System.currentTimeMillis())
        }
        val selected = if (choice == Resolution.LOCAL) expected.local else expected.base
        if (selected == null && expected.base == null) items.remove(path)
        else items[path] = Entry(expected.base, selected, edited=expected.edited)
        persist(index.copy(entries=items))
        return copy
    }

    fun freeCopy(path: String): String {
        val prefix = path.folder().let { if (it.isEmpty()) "" else "$it/" }
        val title = path.title().take(50)
        return generateSequence(1) { it+1 }.map { i ->
            prefix + title + " (Android" + (if (i == 1) "" else " $i") + ").md"
        }.first { name -> index.entries.keys.none { it.equals(name, true) } }
    }
}

internal enum class Resolution { BOTH, LOCAL, REMOTE }
internal data class RemoteHead(val repoId: Long, val branch: String, val sha: String, val tree: String) {
    init { require(repoId>0 && branch.isNotEmpty() && sha.matches(validSha) && tree.matches(validSha)) }
    fun checkAgainst(index: Index) {
        ensure(index.repoId == 0L || index.repoId == repoId && branch == index.branch) {
            tr("Репозиторий или основная ветка изменились. Синхронизация остановлена, локальные файлы сохранены.","The repository or default branch changed. Sync stopped and local files were preserved.")
        }
    }
}
