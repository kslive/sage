package io.kslive.sage

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.*
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.CancellationException
import java.time.*
import java.time.format.DateTimeFormatter

private enum class Pane { GIT, GENERAL, LOOKS, UPDATES, ABOUT;
    fun label()=when(this) {
        GIT -> "GitHub"
        GENERAL -> tr("Общие","General")
        LOOKS -> tr("Вид","Appearance")
        UPDATES -> tr("Обновления","Updates")
        ABOUT -> tr("О Sage","About")
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SettingsPanel(vm:SageModel) {
    val panes=Pane.entries.filter { vm.loggedIn || it!=Pane.GIT }
    var selected by rememberSaveable(vm.loggedIn) { mutableStateOf(panes.first()) }
    val close=vm::closeSheet
    Dialog(onDismissRequest=close,properties=DialogProperties(usePlatformDefaultWidth=false)) {
        BoxWithConstraints(Modifier.fillMaxSize().background(Color.Black.copy(.35f))
            .safeDrawingPadding().imePadding(),contentAlignment=Alignment.Center) {
            val compact=maxWidth<540.dp || maxHeight<490.dp
            val hPad=if(compact) 16.dp else 26.dp
            val radius=RoundedCornerShape(if(compact) 0.dp else 22.dp)
            if (!compact) Box(Modifier.matchParentSize().clickable(interactionSource=null,indication=null,onClick=close))
            val size=if(compact) Modifier.fillMaxSize() else Modifier.padding(22.dp)
                .widthIn(max=666.dp).heightIn(max=666.dp).fillMaxSize()
            Column(size.clip(radius).background(Side).then(if(compact) Modifier else Modifier.border(1.dp,Rule,radius))) {
                Row(Modifier.fillMaxWidth().padding(start=hPad,end=hPad-10.dp,top=if(compact) 4.dp else 13.dp,bottom=4.dp),
                    verticalAlignment=Alignment.CenterVertically) {
                    Text(tr("Настройки","Settings"),Modifier.weight(1f),fontSize=22.sp,letterSpacing=(-.45).sp,
                        fontWeight=FontWeight.Bold,color=Ink)
                    Tool(tr("Закрыть","Close"),click=close) {
                        Icon(Icons.Default.Close,null,Modifier.size(21.dp),tint=Muted)
                    }
                }
                FlowRow(Modifier.fillMaxWidth().selectableGroup()
                    .padding(horizontal=if(compact) 8.dp else hPad-4.dp,vertical=5.dp),
                    horizontalArrangement=Arrangement.spacedBy(2.dp)) {
                    for(tab in panes) {
                        val on=selected==tab
                        Box(Modifier.clip(RoundedCornerShape(10.dp))
                            .background(if(on) Field else Color.Transparent)
                            .selectable(on,role=Role.Tab) {selected=tab}
                            .padding(horizontal=if(compact) 6.dp else 15.dp).heightIn(min=42.dp),
                            contentAlignment=Alignment.Center) {
                            Text(if(compact && tab==Pane.LOOKS) tr("Вид","Theme") else tab.label(),
                                fontSize=if(compact) 13.sp else 14.sp,maxLines=1,fontWeight=if(on) FontWeight.SemiBold else FontWeight.Medium,
                                color=if(on) Ink else Muted)
                        }
                    }
                }
                Spacer(Modifier.height(6.dp))
                Line()
                key(selected) {
                    Column(Modifier.fillMaxWidth().weight(1f).verticalScroll(rememberScrollState())
                        .padding(horizontal=hPad,vertical=20.dp),
                        verticalArrangement=Arrangement.spacedBy(15.dp)) {
                        when(selected) {
                            Pane.GIT -> GitSettings(vm)
                            Pane.GENERAL -> GeneralSettings(vm)
                            Pane.LOOKS -> LooksSettings(vm.options)
                            Pane.UPDATES -> {
                                Group { io.kslive.updates.UpdateRow() }
                                Caption(tr("Sage проверяет версии для Android в GitHub Releases. Установку нужно подтвердить.",
                                    "Sage checks GitHub Releases for Android updates. You confirm each installation."))
                            }
                            Pane.ABOUT -> AboutSettings()
                        }
                        vm.sheetError?.let {Caption(it,Danger)}
                    }
                }
            }
        }
    }
}

@Composable
private fun Group(content:@Composable ColumnScope.()->Unit) {
    val shape=RoundedCornerShape(16.dp)
    Column(Modifier.fillMaxWidth().clip(shape).background(Raised).border(1.dp,Rule,shape)
        .padding(horizontal=17.dp,vertical=15.dp),verticalArrangement=Arrangement.spacedBy(13.dp),content=content)
}
@Composable
private fun Heading(label:String) {
    Text(label,fontSize=15.sp,color=Ink,fontWeight=FontWeight.SemiBold)
}
@Composable
private fun Toggle(title:String,subtitle:String,on:Boolean,change:(Boolean)->Unit) {
    Row(Modifier.fillMaxWidth().toggleable(on,role=Role.Switch,onValueChange=change),
        verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(14.dp)) {
        Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(4.dp)) {
            Heading(title)
            Caption(subtitle)
        }
        Switch(on,null,colors=SwitchDefaults.colors(
            checkedThumbColor=Paper,checkedTrackColor=Mint,uncheckedThumbColor=Muted,
            uncheckedBorderColor=Rule,uncheckedTrackColor=Field))
    }
}
@Composable
private fun Choices(labels:List<String>,choice:Int,set:(Int)->Unit) {
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val columns=if(labels.size<=2 || maxWidth/LocalDensity.current.fontScale>=445.dp) labels.size else 2
        Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Side)
            .border(1.dp,Rule,RoundedCornerShape(12.dp)).padding(4.dp).selectableGroup(),
            verticalArrangement=Arrangement.spacedBy(3.dp)) {
            labels.indices.toList().chunked(columns).forEach { row ->
                Row(horizontalArrangement=Arrangement.spacedBy(3.dp)) {
                    row.forEach { index ->
                        val on=index==choice
                        Box(Modifier.weight(1f).clip(RoundedCornerShape(9.dp))
                            .background(if(on) Selected else Color.Transparent)
                            .selectable(on,role=Role.RadioButton) {set(index)}
                            .heightIn(min=43.dp).padding(horizontal=4.dp,vertical=6.dp),
                            contentAlignment=Alignment.Center) {
                            Text(labels[index],fontSize=13.sp,lineHeight=17.sp,fontWeight=FontWeight.SemiBold,
                                color=if(on) Mint else Muted,textAlign=androidx.compose.ui.text.style.TextAlign.Center)
                        }
                    }
                }
            }
        }
    }
}

private fun date(time:Long?):String {
    if (time==null || time<=0L) return "—"
    val t=Instant.ofEpochMilli(time).atZone(ZoneId.systemDefault())
    val clock=t.format(DateTimeFormatter.ofPattern("HH:mm"))
    return if (t.toLocalDate()==LocalDate.now()) tr("Сегодня, $clock","Today, $clock")
        else t.format(DateTimeFormatter.ofPattern("dd.MM.yyyy · HH:mm"))
}

@Composable
private fun GitSettings(vm:SageModel) {
    val index=vm.paths
    val opts=vm.options
    val canSync=!vm.busy && !vm.switching
    val changes=index.changes
    val conflict=index.conflicts.isNotEmpty()
    val failure=vm.saveError ?: vm.error
    val state=when {
        failure!=null -> Danger
        conflict || vm.readOnly || changes.isNotEmpty() -> Amber
        else -> Mint
    }
    Group {
        Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)) {
            Box(Modifier.size(42.dp).background(Selected,RoundedCornerShape(12.dp)),contentAlignment=Alignment.Center) {
                Mark(Glyph.GIT,Mint,23.dp)
            }
            Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(3.dp)) {
                Text(vm.repo,fontSize=16.sp,fontWeight=FontWeight.SemiBold,color=Ink,
                    maxLines=2,overflow=TextOverflow.Ellipsis)
                Caption(index.branch+"  ·  "+tr("Заметок — ${index.notes.size}","Notes — ${index.notes.size}"))
            }
        }
        Line()
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val stacked=maxWidth/LocalDensity.current.fontScale<338.dp
            @Composable fun Status(modifier:Modifier) {
                Row(modifier,verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(9.dp)) {
                    if (vm.busy) CircularProgressIndicator(Modifier.size(15.dp),color=Mint,strokeWidth=2.dp)
                    else Dot(state)
                    Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(3.dp)) {
                        Text(vm.header,color=state,fontSize=14.sp,fontWeight=FontWeight.Medium)
                        if (vm.lastSuccess>0L) Caption(date(vm.lastSuccess))
                    }
                }
            }
            @Composable fun SyncButton(modifier:Modifier) {
                val save=vm.saveError!=null
                val label=when {
                    save -> tr("Сохранить","Save")
                    conflict -> tr("Сравнить версии","Compare")
                    else -> tr("Синхронизировать","Sync now")
                }
                FilledTonalButton(onClick={
                    when {
                        save -> vm.retrySave()
                        conflict -> vm.show(Sheet.CONFLICT)
                        else -> vm.sync(true)
                    }
                },modifier=modifier,enabled=canSync,
                    shape=RoundedCornerShape(11.dp),contentPadding=PaddingValues(horizontal=14.dp,vertical=10.dp)) {
                    Text(label,fontSize=13.sp,fontWeight=FontWeight.SemiBold)
                }
            }
            if (stacked) Column(verticalArrangement=Arrangement.spacedBy(8.dp)) {
                Status(Modifier.fillMaxWidth())
                SyncButton(Modifier.fillMaxWidth())
            } else Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)) {
                Status(Modifier.weight(1f))
                SyncButton(Modifier)
            }
        }
        failure?.let { Caption(it,Danger) }
        if(changes.isNotEmpty()) {
            Line()
            var page by remember(changes) { mutableIntStateOf(-1) }
            Heading(tr("Очередь синхронизации · ${changes.size}","Sync queue · ${changes.size}"))
            val rows=remember(changes) { changes.entries.sortedByDescending { it.value.edited } }
            val perPage=8
            val start=page.coerceAtLeast(0)*perPage
            val stop=minOf(rows.size,start+if(page<0) 4 else perPage)
            for((path,entry) in rows.subList(start,stop)) {
                val kind=when {
                    entry.conflict -> tr("Конфликт","Conflict")
                    entry.local==null -> tr("Удаление","Deleted")
                    entry.base==null -> tr("Новая","Added")
                    else -> tr("Правка","Edited")
                }
                Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(10.dp),
                    verticalAlignment=Alignment.CenterVertically) {
                    Text(path,Modifier.weight(1f),color=Ink,fontSize=13.sp,maxLines=2,overflow=TextOverflow.Ellipsis)
                    Caption(kind,if(entry.conflict) Danger else Muted)
                }
            }
            if (rows.size>4) {
                if(page<0) TextButton(onClick={page=0}) {Text(tr("Посмотреть очередь","View queue"))}
                else Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(4.dp),
                    verticalAlignment=Alignment.CenterVertically) {
                    TextButton(onClick={page=-1}) { Text(tr("Свернуть","Collapse")) }
                    Spacer(Modifier.weight(1f))
                    if (rows.size>perPage) {
                        Tool(tr("Назад","Previous"),enabled=page>0,click={page--}) {
                            Icon(Icons.Default.KeyboardArrowLeft,null,tint=if(page>0) Mint else Soft)
                        }
                        Caption("${page+1} / ${(rows.size+perPage-1)/perPage}")
                        Tool(tr("Дальше","Next"),enabled=stop<rows.size,click={page++}) {
                            Icon(Icons.Default.KeyboardArrowRight,null,tint=if(stop<rows.size) Mint else Soft)
                        }
                    }
                }
            }
        }
    }
    Group {
        val hint=when(opts.rate) {
            SyncRate.EDIT -> tr("Отправлять правки через пару секунд после ввода.","Sync a few seconds after you stop typing.")
            SyncRate.FIVE_MINUTES, SyncRate.HOURLY -> tr("Пока Sage открыт. Если срок прошёл, проверим при возвращении.",
                "While Sage is open. If a sync is due, it runs when you return.")
            SyncRate.MANUAL -> tr("Правки хранятся на устройстве до нажатия «Синхронизировать».",
                "Changes stay on this device until you tap Sync now.")
        }
        Toggle(tr("Автосинхронизация","Auto-sync"),hint,opts.enabled,vm::setAuto)
        Line()
        Heading(tr("Частота синхронизации","Sync frequency"))
        Choices(listOf(tr("При изменениях","On change"),tr("5 минут","5 minutes"),
            tr("Каждый час","Hourly"),tr("Вручную","Manual")),opts.rate.ordinal) {
            vm.setRate(SyncRate.entries[it])
        }
    }
    Group {
        var open by rememberSaveable { mutableStateOf(false) }
        Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(7.dp)).clickable { open=!open }.heightIn(min=35.dp),
            verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(11.dp)) {
            Mark(Glyph.CLOCK)
            Text(tr("История коммитов","Commit history"),Modifier.weight(1f),fontSize=15.sp,color=Ink,fontWeight=FontWeight.Medium)
            if (index.head.isNotBlank()) Text(index.head.take(7),fontFamily=FontFamily.Monospace,color=Muted,fontSize=12.sp)
            Icon(if(open) Icons.Default.KeyboardArrowUp else Icons.Default.KeyboardArrowDown,null,tint=Muted)
        }
        if (open) Revisions(vm,index.head)
    }
    Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.SpaceBetween) {
        TextButton(onClick={vm.show(Sheet.TOKEN)},enabled=canSync) { Text(tr("Сменить токен","Change token")) }
        TextButton(onClick={vm.show(Sheet.LOGOUT)},enabled=canSync) { Text(tr("Выйти из Sage","Sign out"),color=Danger) }
    }
}

@Composable
private fun Revisions(vm:SageModel,head:String) {
    var refresh by remember { mutableIntStateOf(0) }
    var revisions by remember(head,refresh) { mutableStateOf<List<Revision>?>(null) }
    var failed by remember(head,refresh) { mutableStateOf(false) }
    LaunchedEffect(head,refresh) {
        try { revisions=vm.revisions(head) }
        catch (e:CancellationException) { throw e }
        catch (_:Exception) { failed=true }
    }
    when {
        failed -> TextButton(onClick={refresh++}) {Text(tr("Не удалось загрузить. Повторить","Could not load. Retry"))}
        revisions==null -> LinearProgressIndicator(Modifier.fillMaxWidth(),color=Mint)
        revisions.isNullOrEmpty() -> Caption(tr("Коммитов нет","No commits"))
        else -> for(item in revisions.orEmpty()) {
            Line()
            Row(horizontalArrangement=Arrangement.spacedBy(11.dp)) {
                Text(item.sha.take(7),fontFamily=FontFamily.Monospace,fontSize=13.sp,color=Mint)
                Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(4.dp)) {
                    Text(item.subject,color=Ink,fontSize=14.sp,maxLines=2,overflow=TextOverflow.Ellipsis)
                    Caption(date(item.time))
                }
            }
        }
    }
}

@Composable
private fun GeneralSettings(vm:SageModel) {
    val opts=vm.options
    Group {
        Heading(tr("Язык интерфейса","Interface language"))
        Choices(listOf("Русский","English"),if(opts.english)1 else 0) { opts.english=it==1 }
        Line()
        Toggle(tr("Проверка орфографии","Spell check"),
            tr("Использовать проверку Android в редакторе.","Use Android spell checking in the editor."),
            opts.spell) { opts.spell=it }
    }
    Group {
        Heading(tr("Хранилище заметок","Notes repository"))
        if(vm.loggedIn) {
            Text(vm.repo,color=Ink,fontSize=15.sp)
            Caption(tr("Чтобы подключить другой репозиторий, синхронизируй правки и выйди из текущего.",
                "Sync your edits and sign out before connecting a different repository."))
            OutlinedButton(onClick={ vm.show(Sheet.LOGOUT) },enabled=!vm.busy && !vm.switching,
                shape=RoundedCornerShape(11.dp)) {Text(tr("Выйти и сменить хранилище","Sign out and change repository"))}
        } else {
            Caption(tr("Вставь токен GitHub на экране входа, чтобы открыть репозиторий.",
                "Paste your GitHub token on the sign-in screen to open a repository."))
            OutlinedButton(onClick=vm::closeSheet,shape=RoundedCornerShape(11.dp)) {
                Text(tr("К подключению","Go to sign in"))
            }
        }
    }
}

@Composable
private fun LooksSettings(opts:Options) {
    Group {
        Heading(tr("Тема","Theme"))
        Row(Modifier.fillMaxWidth().selectableGroup(),horizontalArrangement=Arrangement.spacedBy(10.dp)) {
            for (mode in Appearance.entries) {
                val on=opts.appearance==mode
                val label=when(mode) {
                    Appearance.DARK->tr("Тёмная","Dark")
                    Appearance.LIGHT->tr("Светлая","Light")
                    Appearance.SYSTEM->tr("Системная","System")
                }
                Column(Modifier.weight(1f).clip(RoundedCornerShape(12.dp))
                    .selectable(on,role=Role.RadioButton){opts.appearance=mode},
                    horizontalAlignment=Alignment.CenterHorizontally) {
                    val shape=RoundedCornerShape(12.dp)
                    Row(Modifier.fillMaxWidth().height(78.dp).clip(shape).border(if(on)2.dp else 1.dp,
                        if(on) Mint else Rule,shape).padding(4.dp).clip(RoundedCornerShape(9.dp))) {
                        for(light in when(mode) {
                            Appearance.SYSTEM -> listOf(true,false)
                            else -> listOf(mode==Appearance.LIGHT)
                        }) {
                            val bg=if(light) Color(0xFFF4F5F7) else Color(0xFF090A0C)
                            val fg=if(light) Color(0xFF30343A) else Color(0xFFE9E9ED)
                            Column(Modifier.weight(1f).fillMaxHeight().background(bg).padding(9.dp),
                                verticalArrangement=Arrangement.spacedBy(6.dp,Alignment.CenterVertically)) {
                                Box(Modifier.fillMaxWidth(.56f).height(5.dp).background(fg,RoundedCornerShape(4.dp)))
                                Box(Modifier.fillMaxWidth().height(4.dp).background(fg.copy(.24f),RoundedCornerShape(4.dp)))
                                Box(Modifier.fillMaxWidth(.73f).height(4.dp).background(fg.copy(.24f),RoundedCornerShape(4.dp)))
                                Box(Modifier.fillMaxWidth(.45f).height(5.dp).background(Color(if(light)opts.accent.light else opts.accent.dark),RoundedCornerShape(4.dp)))
                            }
                        }
                    }
                    Text(label,Modifier.padding(top=9.dp,bottom=3.dp),fontSize=13.sp,color=if(on) Mint else Muted,
                        textAlign=androidx.compose.ui.text.style.TextAlign.Center,fontWeight=FontWeight.Medium)
                }
            }
        }
        Line()
        Heading(tr("Цвет акцента","Accent color"))
        Row(Modifier.fillMaxWidth().selectableGroup(),horizontalArrangement=Arrangement.spacedBy(3.dp)) {
            for (value in Accent.entries) {
                val active=opts.accent==value
                val swatch=Color(if(Dark)value.dark else value.light)
                val label=when(value) {
                    Accent.GREEN -> tr("Зелёный","Green")
                    Accent.BLUE -> tr("Синий","Blue")
                    Accent.SAND -> tr("Песочный","Sand")
                    Accent.PURPLE -> tr("Фиолетовый","Purple")
                    Accent.CORAL -> tr("Коралловый","Coral")
                }
                Box(Modifier.weight(1f,false).widthIn(max=49.dp).fillMaxWidth().height(48.dp)
                    .semantics{ contentDescription=label }.clip(CircleShape)
                    .selectable(active,role=Role.RadioButton) {opts.accent=value},contentAlignment=Alignment.Center) {
                    Box(Modifier.size(38.dp).border(2.dp,if(active) Ink else Color.Transparent,CircleShape)
                        .padding(5.dp).background(swatch,CircleShape),contentAlignment=Alignment.Center) {
                        if(active) Icon(Icons.Default.Check,null,Modifier.size(18.dp),tint=Paper)
                    }
                }
            }
        }
    }
}

@Composable
private fun AboutSettings() {
    val context=LocalContext.current
    @Suppress("DEPRECATION")
    val version=remember { context.packageManager.getPackageInfo(context.packageName,0).versionName.orEmpty() }
    Column(Modifier.fillMaxWidth().padding(vertical=28.dp),horizontalAlignment=Alignment.CenterHorizontally,
        verticalArrangement=Arrangement.spacedBy(10.dp)) {
        Logo(72.dp)
        Text("Sage",fontSize=26.sp,fontWeight=FontWeight.Bold,color=Ink)
        Caption("Android · $version")
        Text(tr("Markdown-заметки с синхронизацией через GitHub.","Markdown notes with GitHub sync."),
            color=Muted,fontSize=14.sp,textAlign=androidx.compose.ui.text.style.TextAlign.Center)
    }
}
