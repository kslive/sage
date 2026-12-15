package io.kslive.sage

import android.app.Application
import android.app.Instrumentation
import android.content.Context
import androidx.test.runner.AndroidJUnitRunner

/** Built into the instrumentation APK only. No account or real requests. */
class SageTestRunner:AndroidJUnitRunner() {
    override fun newApplication(cl:ClassLoader?, name:String?, context:Context?):Application =
        Instrumentation.newApplication(TestApp::class.java,context)
}

internal class TestApp:Application(),RepositoryProvider {
    val upstream=TestVault()
    var offerMultiple=false
    override fun directory(token:String)=object:RepositoryDirectory {
        override fun page(number:Int):RepositoryPage {
            check(token=="local-qa-example")
            val candidates=if(offerMultiple) listOf("qa/demo","team/notebook","team/ideas") else listOf("qa/demo")
            return RepositoryPage(candidates.map { RepositoryChoice(it,true,false) },false)
        }
        override fun cancel()=Unit
    }
    override fun forAccount(account:Account):Remote {
        check(account.repo=="qa/demo" && account.token=="local-qa-example")
        return upstream
    }
}

internal class TestVault:Remote {
    val home="README.md"
    val project="Проекты/Дорожная карта.md"
    private val files=linkedMapOf(
        home to "# Библиотека\n\nОткрыть [дорожную карту](<Проекты/Дорожная карта.md>).\n",
        project to """# Дорожная карта

Здесь собраны идеи для **первого прототипа**. Главный ориентир — простой путь от наблюдения до работающего экрана.

## План на неделю

- [x] Согласовать сценарии для планшета
- [x] Выбрать сетку и размеры шрифта
- [ ] Проверить адаптивную навигацию
- [ ] Подготовить сборку для тестирования

> Сначала проверим сценарий целиком. Затем займёмся деталями.

## Материалы

См. [Заметки к релизу](<Заметки к релизу.md>) и [[Идеи]].

| Этап | Срок |
| --- | --- |
| Прототип | Среда |
| Проверка | Пятница |
""",
        "Проекты/Заметки к релизу.md" to "# Заметки к релизу\n\nОбновление на этой неделе.\n",
        "Идеи.md" to "# Идеи\n\nСписок для новой версии.",
        "Проекты/Исследования/Сценарии.md" to "## Настроить локальную сеть",
        "Встречи/Планирование.md" to "# Планирование",
        "Дневник/Понедельник.md" to "Вчера",
        "Дневник/Вторник.md" to "Сегодня",
        "Справочник/Быстрые команды.md" to "## Редактор",
        "Справочник/Чтение.md" to "Список"
    ).mapValues {it.value.toByteArray()}.toMutableMap()
    private var revision=1
    private fun current()=RemoteHead(50,"main",blobId("revision-$revision".toByteArray()),
        blobId("tree-$revision".toByteArray()))
    @Volatile var writes=0
    @Volatile var reads=0
    @Synchronized override fun head():Server {
        reads++
        return Server(current(),true)
    }
    override fun history(head:String)=listOf(Revision(head,"Review tablet navigation",null))
    @Synchronized override fun listing(head:RemoteHead)=TreeListing(files.mapValues {
        RemoteFile(Version(blobId(it.value)),it.value.size)
    })
    @Synchronized override fun fetch(head:RemoteHead,files:Map<String,RemoteFile>,vault:Vault,progress:(String)->Unit) {
        files.forEach { (name,item) ->vault.cache(item.version,this.files.getValue(name),true) }
    }
    @Synchronized override fun publish(sent:Index,vault:Vault):RemoteHead {
        check(sent.head==current().sha)
        sent.changes.forEach { (path,entry) ->
            if(entry.local==null) files.remove(path)
            else files[path]=vault.rawText(entry.local).toByteArray()
        }
        writes++
        revision++
        return current()
    }
    @Synchronized fun replace(path:String,text:String) { files[path]=text.toByteArray();revision++ }
    @Synchronized fun text(path:String)=files[path]?.toString(Charsets.UTF_8)
}
