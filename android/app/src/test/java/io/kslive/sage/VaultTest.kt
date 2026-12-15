package io.kslive.sage

import org.junit.Assert.*
import org.junit.Test
import org.junit.Rule
import org.junit.rules.TemporaryFolder

class VaultTest {
    @get:Rule val folder = TemporaryFolder()
    private val dir by lazy { folder.newFolder() }
    private val work by lazy { Vault(dir) }
    private val head = RemoteHead(900,"main","a".repeat(40),"b".repeat(40))
    private fun blob(text:String): Version {
        val value = text.toByteArray()
        return Version(blobId(value)).also { work.cache(it,value,true) }
    }
    private val file="Планы/Спринт.md"
    @Test fun resolvesLinksAndRejectsTraversal() {
        val names=listOf(file,"Планы/Тест предложение.md","Новая.md","top/Новая.md","Планы/Дела+A.md")
        assertEquals(names[1],findNote(file,"Тест%20предложение",names))
        assertEquals(names[2],findNote(file,"../Новая.md",names))
        assertEquals(names[4],findNote(file,"Дела+A",names))
        assertEquals(names[0],findNote(file,"Спринт",names))
        assertNull(findNote(file,"../../Новая.md",names))
        assertNull(findNote(file,"file:///bad",names))
        for (invalid in listOf(".git/config","list///p","../main","/tmp/x","foo\\.md","a\u0000y",".md"))
            assertNull(noteName(invalid))
        assertEquals(file,noteName(" Планы/ Спринт "))
    }
    @Test fun diskTreeAndOfflineEdits() {
        val v=blob("\uFEFF# Один\r\nМои дела\r\n")
        work.merge(head,mapOf(file to v))
        val next=work.save(file,"# Один\nЦель\n",v)
        assertEquals("\uFEFF# Один\r\nЦель\r\n",work.rawText(next))
        val other=work.create("Входящие/Мысли.md","Спринт по плану")
        val reopened=Vault(dir)
        reopened.prune()
        assertEquals(next,reopened.index.entries[file]!!.local)
        assertEquals(file,reopened.search("цЕЛЬ").single().path)
        assertEquals(file,reopened.search("спринт").first().path)
        val tree=FolderTree(reopened.index.notes)
        assertEquals(2,tree.visible(emptySet()).size)
        assertEquals(3,tree.visible(setOf("Планы")).size)
        assertEquals(4,tree.visible(tree.directories).size)
        reopened.move("Входящие/Мысли.md","Новая.md",other)
        assertEquals(2,reopened.index.changes.size)
        reopened.move("Новая.md",null,other)
        assertEquals(1,reopened.index.changes.size)
        assertThrows(Problem::class.java) { reopened.save(file,"old",v) }
    }
    @Test fun divergencePreservesBothAndPreventsStaleOverwrite() {
        val initial=blob("first")
        work.merge(head,mapOf(file to initial))
        val mine=work.save(file,"Android",initial)
        val theirs=blob("Mac")
        work.merge(head.copy(sha="c".repeat(40)),mapOf(file to theirs))
        val conflict=work.index.entries.getValue(file)
        assertTrue(conflict.conflict)
        assertEquals(mine,conflict.local)
        assertEquals(theirs,conflict.base)
        work.merge(head.copy(sha="c".repeat(40)),mapOf(file to theirs))
        assertEquals(conflict,work.index.entries[file])
        val copy=work.resolve(file,conflict,Resolution.BOTH)!!
        assertEquals(theirs,work.index.entries.getValue(file).local)
        assertEquals(mine,work.index.entries.getValue(copy).local)
        assertEquals(listOf(copy),work.index.changes.keys.toList())
        assertThrows(Problem::class.java) { work.resolve(file,conflict,Resolution.LOCAL) }
    }
    @Test fun noSilentDeleteOnRemoteEdit() {
        val v=blob("v1")
        work.merge(head,mapOf(file to v))
        work.move(file,null,v)
        val rev=blob("v2")
        work.merge(head,mapOf(file to rev))
        assertEquals(listOf(file),work.index.conflicts)
        work.resolve(file,work.index.entries.getValue(file),Resolution.REMOTE)
        assertEquals(rev,work.index.entries.getValue(file).local)
        assertTrue(work.index.changes.isEmpty())
        assertThrows(Problem::class.java) { work.merge(head.copy(repoId=123),mapOf()) }
        assertThrows(Problem::class.java) { work.merge(head.copy(branch="qa"),mapOf()) }
        assertEquals(rev,work.index.entries.getValue(file).local)
    }
    @Test fun invalidObjectsNeverBecomeNotes() {
        val v=Version("f".repeat(40))
        assertThrows(Problem::class.java) { work.cache(v,"x".toByteArray(),true) }
        assertFalse(work.has(v))
        assertThrows(Problem::class.java) { blob("hello\u0000world") }
        val invalid=byteArrayOf(-1,-1)
        assertThrows(Problem::class.java) { work.cache(Version(blobId(invalid)),invalid,true) }
    }
}
