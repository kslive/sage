package io.kslive.sage

import java.net.URLDecoder
import java.nio.ByteBuffer
import java.nio.charset.CharacterCodingException
import java.security.MessageDigest
import java.util.Locale

internal const val NOTE_LIMIT = 4 * 1024 * 1024
internal const val IMAGE_LIMIT = 12 * 1024 * 1024
internal const val ENTRY_LIMIT = 30_000
internal const val LIBRARY_LIMIT = 320L * 1024 * 1024
internal const val TEXT_LIMIT = 96L * 1024 * 1024
internal val validSha = Regex("[0-9a-f]{40}")
internal val repoPattern = Regex("[A-Za-z0-9][A-Za-z0-9-]{0,38}/[A-Za-z0-9_.-]{1,100}")
internal fun validRepo(value: String) = value.matches(repoPattern) && value.substringAfter('/') !in setOf(".", "..")
internal fun String.folder() = substringBeforeLast('/', "")
internal fun String.leaf() = substringAfterLast('/')
internal fun String.title() = leaf().substringBeforeLast('.')
internal fun String.note() = endsWith(".md", true) || endsWith(".markdown", true)
internal fun String.mime(): String? = when (substringAfterLast('.', "").lowercase(Locale.ROOT)) {
    "png" -> "image/png"
    "jpeg", "jpg" -> "image/jpeg"
    "gif" -> "image/gif"
    "webp" -> "image/webp"
    else -> null
}
internal fun String.supported() = safePath(this) && (note() || mime() != null)
internal fun safePath(path: String): Boolean {
    if (path.isEmpty() || path.length > 3000 || path.any { it == '\\' || it.isISOControl() }) return false
    return path.split('/').all { it.isNotBlank() && !it.startsWith('.') && it.toByteArray().size <= 255 }
}

internal fun noteName(input: String): String? {
    val path = input.trim().trimEnd('/').split('/').joinToString("/") { it.trim() }
    if (path.isEmpty()) return null
    val result = if (path.note()) path else "$path.md"
    return result.takeIf { safePath(it) && it.title().isNotBlank() }
}

internal fun relativePath(folder: String, raw: String): String? {
    val part = runCatching { URLDecoder.decode(raw.trim().removeSurrounding("<", ">")
        .replace("+", "%2B"), "UTF-8") }.getOrNull() ?: return null
    if (part.contains('\\') || part.startsWith("//") || ':' in part.substringBefore('/')) return null
    val result = mutableListOf<String>()
    if (!part.startsWith('/') && folder.isNotEmpty()) result.addAll(folder.split("/"))
    for (segment in part.split('/')) when (segment) {
        "", "." -> Unit
        ".." -> if (result.isEmpty()) return null else result.removeAt(result.lastIndex)
        else -> result += segment
    }
    return result.joinToString("/").takeIf(::safePath)
}

internal fun findNote(from: String, raw: String, paths: Collection<String>): String? {
    if (raw.isEmpty()) return from
    val near = relativePath(from.folder(), raw) ?: return null
    val root = relativePath("", raw)
    for (path in listOfNotNull(near, root).distinct()) {
        val names = if (path.note()) listOf(path) else listOf("$path.md", "$path.markdown")
        names.firstOrNull { it in paths }?.let { return it }
        paths.singleOrNull { existing -> names.any { it.equals(existing, ignoreCase = true) } }?.let { return it }
    }
    if ('/' in raw) return null
    val title = if (near.note()) near.title() else near.leaf()
    return paths.singleOrNull { it.note() && it.title().equals(title, ignoreCase = true) }
}

internal class Problem(val hint: String) : Exception(hint)
internal inline fun ensure(ok: Boolean, message: () -> String) { if (!ok) throw Problem(message()) }

internal fun ByteArray.hex(): String = buildString(size * 2) {
    val digits = "0123456789abcdef"
    for (b in this@hex) { append(digits[(b.toInt() ushr 4) and 15]); append(digits[b.toInt() and 15]) }
}
internal fun blobId(bytes: ByteArray): String = MessageDigest.getInstance("SHA-1").run {
    update("blob ${bytes.size}\u0000".toByteArray())
    digest(bytes).hex()
}
internal fun utf8(bytes: ByteArray): String {
    val text = try { Charsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(bytes)).toString() }
        catch (_: CharacterCodingException) { throw Problem(tr("Одна из заметок сохранена не в UTF-8.","A note is not encoded in UTF-8.")) }
    ensure('\u0000' !in text) { tr("Вместо Markdown получены двоичные данные.","Expected Markdown but received binary data.") }
    return text
}

internal data class Version(val sha: String, val mode: String = "100644") {
    init { require(validSha.matches(sha) && mode in listOf("100644", "100755")) }
}
internal data class Entry(
    val base: Version?, val local: Version?, val conflict: Boolean = false, val edited: Long = 0
) {
    val changed: Boolean get() = base != local
}
internal data class Index(
    val repoId: Long = 0L,
    val branch: String = "",
    val head: String = "",
    val tree: String = "",
    val entries: Map<String, Entry> = emptyMap()
) {
    val notes: List<String> by lazy { entries.filter { (name, entry) -> entry.local != null && name.note() }.keys.toList() }
    val changes by lazy { entries.filterValues { it.changed } }
    val conflicts by lazy { entries.filterValues { it.conflict }.keys.toList() }
}

internal data class Hit(val path: String, val excerpt: String?, val rank: Int)
internal data class RowFile(val path: String, val depth: Int, val directory: Boolean, val count: Int=0)

internal class FolderTree(paths: List<String>) {
    private class Folder {
        val sub = sortedMapOf<String, Folder>(compareBy<String> { it.lowercase() }.thenBy { it })
        val files = mutableListOf<String>()
        var count = 0
    }
    private val root = Folder()
    val directories = linkedSetOf<String>()
    init {
        for (path in paths) {
            var dir = root
            dir.count++
            var current = ""
            for (part in path.split('/').dropLast(1)) {
                current = if (current.isBlank()) part else "$current/$part"
                directories += current
                dir = dir.sub.getOrPut(part) { Folder() }
                dir.count++
            }
            dir.files += path
        }
    }
    fun visible(expanded: Set<String>): List<RowFile> = buildList {
        fun walk(node: Folder, parent: String, depth: Int) {
            node.sub.forEach { (name, child) ->
                val path = if (parent.isBlank()) name else "$parent/$name"
                add(RowFile(path, depth, true, child.count))
                if (path in expanded) walk(child, path, depth+1)
            }
            node.files.sortedWith(String.CASE_INSENSITIVE_ORDER).forEach { add(RowFile(it, depth, false)) }
        }
        walk(root, "", 0)
    }
}
internal fun parents(path: String): Set<String> = generateSequence(path.folder()) { it.folder() }
    .takeWhile { it.isNotEmpty() }.toSet()
