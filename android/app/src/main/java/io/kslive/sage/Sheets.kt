package io.kslive.sage

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.foundation.lazy.*
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.semantics.*
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import android.content.Intent
import android.net.Uri
import androidx.compose.ui.window.SecureFlagPolicy
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import kotlinx.coroutines.*
import java.net.URI

@Composable
internal fun Sheets(vm:SageModel,page:Sheet) {
    if(page==Sheet.SETTINGS) { SettingsPanel(vm);return }
    val title=when(page) {
        Sheet.SETTINGS -> tr("Настройки","Settings")
        Sheet.NEW -> tr("Новая заметка","New note")
        Sheet.RENAME -> tr("Название и папка","Name and folder")
        Sheet.DELETE -> tr("Удалить заметку?","Delete note?")
        Sheet.TOKEN -> tr("Обновить токен","Update token")
        Sheet.LOGOUT -> tr("Выйти из Sage?","Sign out of Sage?")
        Sheet.CONFLICT -> tr("Версии заметки","Note versions")
        Sheet.INSERT -> tr("Вставить ссылку","Insert link")
        Sheet.EXTERNAL -> tr("Открыть в браузере?","Open in browser?")
    }
    val disabled=vm.switching || page==Sheet.TOKEN && vm.busy
    val close={ if(!disabled) vm.closeSheet() }
    Dialog(onDismissRequest=close,properties=DialogProperties(usePlatformDefaultWidth=false,
        securePolicy=if(page==Sheet.TOKEN) SecureFlagPolicy.SecureOn else SecureFlagPolicy.Inherit)) {
        Box(Modifier.fillMaxSize().background(Color.Black.copy(.35f)).clickable(
                interactionSource=null,indication=null,onClick=close)
            .safeDrawingPadding().imePadding().padding(16.dp),contentAlignment=Alignment.Center) {
            Column(Modifier.widthIn(max=460.dp).fillMaxWidth().heightIn(max=700.dp)
                .clip(RoundedCornerShape(20.dp)).background(Raised)
                .border(1.dp,Rule,RoundedCornerShape(20.dp))
                .clickable(interactionSource=null,indication=null) {}) {
                Row(Modifier.fillMaxWidth().padding(start=22.dp,end=9.dp,top=10.dp,bottom=9.dp),
                    verticalAlignment=Alignment.CenterVertically) {
                    Text(title,Modifier.weight(1f),fontSize=19.sp,color=Ink,fontWeight=FontWeight.Bold)
                    Tool(tr("Закрыть","Close"),enabled=!disabled,click=close) {
                        Icon(Icons.Default.Close,null,Modifier.size(21.dp),tint=Muted)
                    }
                }
                Line()
                key(page) {
                    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(21.dp),
                        verticalArrangement=Arrangement.spacedBy(14.dp)) {
                        when(page) {
                            Sheet.SETTINGS -> Unit
                            Sheet.NEW,Sheet.RENAME -> NameInput(vm,page==Sheet.NEW)
                            Sheet.TOKEN -> ReplaceToken(vm)
                            Sheet.CONFLICT -> ResolveChanges(vm)
                            Sheet.INSERT -> LinkInput(vm)
                            Sheet.DELETE -> {
                                Text(vm.note?.path.orEmpty(),fontWeight=FontWeight.Medium,color=Ink)
                                Caption(tr("После синхронизации файл удалится и из GitHub. Его можно будет восстановить из истории репозитория.","The next sync also deletes the file from GitHub. You can restore it from the repository history."))
                                Primary(tr("Удалить","Delete"),enabled=!vm.switching,remove=true) {vm.delete()}
                            }
                            Sheet.LOGOUT -> {
                                Caption(tr("Токен и копия библиотеки на устройстве будут удалены. Все файлы в GitHub сохранятся.","This removes the token and local copy of your notes from this device. Your files on GitHub will stay intact."))
                                if(vm.paths.changes.isNotEmpty() || vm.saving) {
                                    Caption(tr("Сначала синхронизируй правки с GitHub.","Sync your changes to GitHub first."),Amber)
                                    Primary(tr("Синхронизировать","Sync now"),enabled=!vm.busy) {vm.closeSheet();vm.sync(true)}
                                } else Primary(tr("Выйти","Sign out"),enabled=!vm.busy && !vm.switching,remove=true){vm.logout()}
                            }
                            Sheet.EXTERNAL -> {
                                val context=LocalContext.current
                                Text(vm.external,Modifier.fillMaxWidth(),color=Ink,fontSize=15.sp)
                                Primary(tr("Открыть","Open")) {
                                    try {
                                        context.startActivity(Intent(Intent.ACTION_VIEW,Uri.parse(vm.external))
                                            .addCategory(Intent.CATEGORY_BROWSABLE))
                                    } catch (_:Exception) { vm.alert=tr("Нет браузера для этой ссылки.","No browser available for this link.") }
                                    vm.closeSheet()
                                }
                            }
                        }
                        vm.sheetError?.let { Caption(it,Danger) }
                    }
                }
            }
        }
    }
}

@Composable
private fun NameInput(vm:SageModel,create:Boolean) {
    val doc=vm.note
    val original=doc?.path.orEmpty()
    val folder=if (create) vm.newFolder else original.folder()
    var name by remember { mutableStateOf(if(create) "" else original.substringAfterLast('/').substringBeforeLast('.')) }
    var dir by remember { mutableStateOf(folder) }
    val focus=remember { FocusRequester() }
    val ext=if(!create && original.note()) "."+original.substringAfterLast('.') else ".md"
    val raw=dir.trim().trim('/').let { if(it.isNotBlank()) "$it/" else "" }+name.trim()
    val full=if(raw.note()) raw else raw+ext
    val ok=!vm.switching && name.isNotBlank() && !name.trim().endsWith('/') &&
        (create || full!=original) && noteName(full)!=null
    val commit={ if (ok) vm.changeName(full,create) }
    Input(name,tr("Название","Name"),tr("Новая заметка","New note"),Modifier.focusRequester(focus),done=commit) { name=it }
    Input(dir,tr("Папка","Folder"),tr("Корень библиотеки","Root folder"),done=commit) {dir=it}
    Caption(tr("Для вложенных папок используй / между названиями.","Use / between folder names to create a nested path."))
    Primary(if(create)tr("Создать","Create") else tr("Сохранить","Save"),enabled=ok,onClick=commit)
    LaunchedEffect(Unit){ focus.requestFocus() }
}

@Composable
private fun ReplaceToken(vm:SageModel) {
    var token by remember { mutableStateOf("") }
    val confirm={ if(!vm.busy && token.isNotBlank()) vm.login(vm.repo,token) }
    Caption(vm.repo,Ink)
    Input(token,tr("Токен GitHub","GitHub token"),tr("Вставь новый токен","Paste your new token"),secret=true,enabled=!vm.busy,done=confirm){token=it}
    Caption(tr("Для редактирования нужен доступ к Contents на чтение и запись. Старый токен заменится после успешной проверки.","Editing requires read and write access to Contents. Sage replaces the old token after a successful check."))
    if (vm.busy) {
        Caption(vm.status,Mint)
        TextButton(onClick=vm::cancelLogin){Text(tr("Отменить","Cancel"))}
    } else Primary(tr("Подключить","Connect"),token.isNotBlank(),onClick=confirm)
}

@Composable
private fun ResolveChanges(vm:SageModel) {
    val conflicts=vm.paths.conflicts
    val path=conflicts.firstOrNull() ?: run { Caption(tr("Все версии проверены.","All conflicts resolved."),Mint);return }
    val entry=vm.paths.entries.getValue(path)
    Text(path,color=Ink,fontSize=16.sp,fontWeight=FontWeight.SemiBold)
    Caption(tr("Изменения есть и здесь, и в GitHub. Осталось проверить ${conflicts.size}.","Changes were made here and on GitHub. Still to review · ${conflicts.size}"))
    @Composable fun Preview(label:String,v:Version?) {
        val content by produceState(tr("Загружаю…","Loading…"),v) {
            value=if(v==null) tr("Удалена","Deleted") else withContext(Dispatchers.IO) {
                runCatching { vm.vault?.content(v)?.trim()?.take(800)?.ifEmpty {tr("Пустая заметка","Empty note")} }.getOrNull()
                    ?: tr("Не удалось открыть текст","Could not open the text")
            }
        }
        Column(Modifier.fillMaxWidth().background(Side,RoundedCornerShape(12.dp)).padding(12.dp),
            verticalArrangement=Arrangement.spacedBy(6.dp)) {
            Caption(label,Mint)
            Text(content,color=Ink,fontSize=14.sp,lineHeight=20.sp,maxLines=8,overflow=TextOverflow.Ellipsis)
        }
    }
    Preview(tr("На этом устройстве","On this device"),entry.local)
    Preview(tr("В GitHub","On GitHub"),entry.base)
    val ok=!vm.switching && !vm.busy
    if(entry.local!=null && entry.base!=null)
        Primary(tr("Сохранить обе","Keep both"),ok){vm.resolve(path,entry,Resolution.BOTH)}
    TextButton(onClick={vm.resolve(path,entry,Resolution.LOCAL)},enabled=ok) {
        Text(if(entry.local==null)tr("Подтвердить удаление","Confirm deletion") else tr("Оставить версию с устройства","Keep device version"))
    }
    TextButton(onClick={vm.resolve(path,entry,Resolution.REMOTE)},enabled=ok) {
        Text(if(entry.base==null)tr("Принять удаление в GitHub","Accept deletion on GitHub") else tr("Оставить версию из GitHub","Keep GitHub version"))
    }
}

@Composable
private fun LinkInput(vm:SageModel) {
    var text by remember { mutableStateOf("") }
    var label by remember { mutableStateOf(vm.linkText) }
    val focus=remember { FocusRequester() }
    val url=text.trim()
    val link=remember(url) { runCatching { URI(url) }.getOrNull()?.takeIf {
        it.scheme?.lowercase() in listOf("https","http") && !it.host.isNullOrBlank() && it.userInfo==null
    } }
    fun insert(fallback:String,path:String) {
        vm.closeSheet()
        vm.editor.insert(label.trim().ifBlank {fallback},path)
    }
    Input(text,tr("Адрес или заметка","URL or note"),tr("https:// или название","https:// or a note name"),Modifier.focusRequester(focus),
        done={link?.let {insert(it.host,url)}}){text=it}
    if(vm.linkText.isBlank()) Input(label,tr("Текст ссылки","Link text"),tr("Как она будет выглядеть","Text to display")){ label=it }
    if(link!=null) Primary(tr("Вставить ссылку","Insert link")) {insert(link.host,url)}
    else {
        val options=remember(vm.paths,url) {vm.paths.notes.asSequence()
            .filter {it!=vm.note?.path && it.contains(url,true)}.take(12).toList()}
        if (options.isEmpty()) Caption(tr("Совпадений нет","No matches"))
        for (path in options) {
            Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).clickable {
                val relative=java.io.File("/"+path).relativeTo(java.io.File("/"+vm.note?.path.orEmpty().folder())).path
                insert(path.title(),relative.replace("%","%25").replace("#","%23").replace("?","%3F")
                    .replace("<","%3C").replace(">","%3E").replace("(","%28").replace(")","%29"))
            }.padding(vertical=6.dp),verticalAlignment=Alignment.CenterVertically,
                horizontalArrangement=Arrangement.spacedBy(10.dp)) {
                Mark(Glyph.NOTE)
                Column(Modifier.weight(1f)) {
                    Text(path.title(),maxLines=1,overflow=TextOverflow.Ellipsis,color=Ink)
                    if(path.folder().isNotBlank()) Caption(path.folder())
                }
            }
        }
    }
    LaunchedEffect(Unit){focus.requestFocus()}
}
