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
import androidx.compose.ui.text.font.FontStyle

@Composable
internal fun Editor(vm:SageModel,wide:Boolean,modifier:Modifier) {
    val note=vm.note
    Column(modifier.background(Paper)) {
        if(note==null) {
            if(vm.hideFiles) Tool(tr("Показать заметки","Show notes"),modifier=Modifier.padding(10.dp),click=vm::back){Mark(Glyph.SIDE)}
            Box(Modifier.weight(1f).fillMaxWidth(),contentAlignment=Alignment.Center) {
                Column(Modifier.widthIn(max=320.dp).fillMaxWidth().padding(24.dp),horizontalAlignment=Alignment.CenterHorizontally,
                    verticalArrangement=Arrangement.spacedBy(14.dp)) {
                    Logo(58.dp)
                    Text(if(vm.paths.notes.isEmpty()) tr("Первая заметка","First note") else tr("Выбери заметку","Choose a note"),
                        fontSize=22.sp,fontWeight=FontWeight.Bold,color=Ink)
                    Primary(tr("Новая заметка","New note")){vm.show(Sheet.NEW)}
                }
            }
            return@Column
        }
        EditorHeader(vm,wide,note)
        Line()
        val conflict=vm.paths.entries[note.path]?.conflict==true
        val error=vm.saveError
        if(error!=null || conflict || vm.readOnly && vm.paths.changes.isNotEmpty()) {
            Row(Modifier.fillMaxWidth().background(Amber.copy(.09f)).padding(horizontal=14.dp,vertical=5.dp),
                verticalAlignment=Alignment.CenterVertically) {
                Caption(error ?: if(conflict)tr("Две версии заметки. Обе сохранены.","Two versions of this note are saved.") else tr("Правки пока только на устройстве.","Your edits are only on this device."),
                    Amber,Modifier.weight(1f))
                TextButton(onClick={
                    if(error!=null)vm.retrySave()
                    else vm.show(if(conflict)Sheet.CONFLICT else Sheet.TOKEN)
                }) { Text(if(error!=null)tr("Повторить","Retry") else if(conflict)tr("Сравнить","Compare") else tr("Токен","Token"),color=Amber) }
            }
        }
        MarkdownEditor(vm,note,Modifier.weight(1f).fillMaxWidth())
        if (!vm.editor.plain) {
            Line()
            FormatBar(vm)
        }
    }
}

@Composable
private fun EditorHeader(vm:SageModel,wide:Boolean,note:Document) {
    var menu by remember(note.epoch) { mutableStateOf(false) }
    val path=note.path
    val context=LocalContext.current
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val roomy=maxWidth>=580.dp
        Row(Modifier.fillMaxWidth().heightIn(min=if(roomy)65.dp else 58.dp)
            .padding(start=if(wide)12.dp else 4.dp,end=if(wide)14.dp else 4.dp),
            verticalAlignment=Alignment.CenterVertically) {
            if(wide) {
                Tool(if(vm.hideFiles)tr("Показать заметки","Show notes") else tr("Скрыть папки","Hide folders"),click={
                    vm.hideFiles=!vm.hideFiles
                }){ Mark(Glyph.SIDE,Muted,20.dp) }
            } else Tool(tr("К списку заметок","Back to notes"),click=vm::back) {
                Icon(Icons.Default.ArrowBack,null,tint=Ink,modifier=Modifier.size(21.dp))
            }
            Column(Modifier.weight(1f).padding(horizontal=6.dp).clip(RoundedCornerShape(6.dp))
                .clickable { vm.show(Sheet.RENAME) }.padding(vertical=6.dp)) {
                if(path.folder().isNotBlank()) Text(path.folder().replace("/","  /  "),color=Soft,fontSize=12.sp,
                    maxLines=1,overflow=TextOverflow.Ellipsis)
                Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)) {
                    Text(path.title(),Modifier.weight(1f,false),maxLines=1,overflow=TextOverflow.Ellipsis,
                        fontSize=if(roomy)16.sp else 15.sp,fontWeight=FontWeight.SemiBold,color=Ink)
                    if(vm.saving || path in vm.paths.changes) Dot(if(vm.saving) Soft else Amber,6.dp)
                }
            }
            if (!vm.editor.plain) {
                if(roomy) Row(Modifier.clip(RoundedCornerShape(10.dp)).background(Raised).padding(3.dp)) {
                    listOf(tr("Превью","Preview"),"Markdown").forEachIndexed { index,name ->
                        val active=(index==1)==vm.raw
                        Box(Modifier.clip(RoundedCornerShape(8.dp))
                            .background(if(active) Field else Color.Transparent)
                            .semantics{selected=active}.clickable(role=Role.Tab){ vm.changeMode(index==1) }
                            .padding(horizontal=14.dp,vertical=9.dp)) {
                            Text(name,color=if(active) Ink else Muted,fontWeight=FontWeight.SemiBold,fontSize=13.sp)
                        }
                    }
                } else Tool(if(vm.raw)tr("Превью","Preview") else tr("Показать Markdown","Show Markdown"),click={vm.changeMode(!vm.raw)}) {
                    Mark(if(vm.raw)Glyph.NOTE else Glyph.CODE,if(vm.raw)Mint else Muted,20.dp)
                }
            }
            Box {
                Tool(tr("Действия с заметкой","Note actions"),click={menu=true}) {
                    Icon(Icons.Default.MoreVert,null,Modifier.size(23.dp),tint=Muted)
                }
                DropdownMenu(menu,onDismissRequest={menu=false},containerColor=Raised,shape=RoundedCornerShape(15.dp)) {
                    @Composable fun item(title:String,icon:Glyph?=null,remove:Boolean=false,action:()->Unit) {
                        DropdownMenuItem(text={Text(title,color=if(remove) Danger else Ink,fontSize=15.sp)},
                            leadingIcon={ if(icon!=null) Mark(icon) else Icon(Icons.Default.Delete,null,Modifier.size(19.dp),tint=Danger) },
                            onClick={menu=false;action()})
                    }
                    item(tr("Новая заметка","New note"),Glyph.NEW){vm.show(Sheet.NEW,path.folder())}
                    item(tr("Переименовать или перенести","Rename or move"),Glyph.NOTE){vm.show(Sheet.RENAME)}
                    item(tr("Скопировать Markdown","Copy Markdown"),Glyph.COPY) {
                        vm.copyText { text ->
                            context.getSystemService(android.content.ClipboardManager::class.java)
                                .setPrimaryClip(android.content.ClipData.newPlainText(path.title(),text))
                        }
                    }
                    if(!roomy && !vm.editor.plain) item(if(vm.raw)tr("Превью","Preview") else tr("Показать Markdown","Show Markdown"),Glyph.CODE) {
                        vm.changeMode(!vm.raw)
                    }
                    HorizontalDivider(color=Rule)
                    item(tr("Синхронизировать","Sync now"),Glyph.SYNC){vm.sync(true)}
                    DropdownMenuItem(text={Text(tr("Настройки","Settings"),color=Ink,fontSize=15.sp)},
                        leadingIcon={Icon(Icons.Default.Settings,null,Modifier.size(19.dp),tint=Muted)},
                        onClick={menu=false;vm.show(Sheet.SETTINGS)})
                    item(tr("Удалить заметку","Delete note"),remove=true){vm.show(Sheet.DELETE)}
                }
            }
        }
    }
}

@Composable
private fun FormatBar(vm:SageModel) {
    BoxWithConstraints(Modifier.fillMaxWidth().background(Side),contentAlignment=Alignment.Center) {
        val room=maxWidth>715.dp
        Row(Modifier.horizontalScroll(rememberScrollState()).padding(horizontal=6.dp,vertical=2.dp),
            verticalAlignment=Alignment.CenterVertically) {
            @Composable fun control(key:String,desc:String,glyph:Glyph?=null,letter:String=""){
                Tool(desc,click={vm.editor.command(key)}) {
                    if(glyph!=null) Mark(glyph,Muted,19.dp)
                    else Text(letter,fontWeight=if(key=="bold")FontWeight.ExtraBold else FontWeight.Medium,
                        fontStyle=if(key=="italic")FontStyle.Italic else FontStyle.Normal,
                        fontSize=if(letter.length>1)15.sp else 18.sp,
                        fontFamily=if(key=="italic")FontFamily.Serif else FontFamily.SansSerif,
                        color=if(key=="slash") Mint else Ink)
                }
            }
            control("undo",tr("Отменить ввод","Undo"),Glyph.UNDO)
            control("redo",tr("Вернуть ввод","Redo"),Glyph.REDO)
            VerticalDivider(Modifier.padding(horizontal=5.dp).height(19.dp),color=Rule)
            control("bold",tr("Жирный","Bold"),letter="B")
            control("italic",tr("Курсив","Italic"),letter="I")
            control("blkH1",tr("Заголовок","Heading"),letter="H1")
            control("blkCheck",tr("Чек-лист","Checklist"),Glyph.CHECK)
            control("blkBullet",tr("Список","List"),Glyph.LIST)
            control("link",tr("Вставить ссылку","Insert link"),Glyph.LINK)
            control("code",tr("Фрагмент кода","Inline code"),Glyph.CODE)
            VerticalDivider(Modifier.padding(horizontal=5.dp).height(19.dp),color=Rule)
            control("slash",tr("Все блоки","All blocks"),letter="/")
            if(room) {
                Text(tr("Блоки","Blocks"),fontSize=13.sp,color=Mint,modifier=Modifier.clip(RoundedCornerShape(6.dp))
                    .clickable{vm.editor.command("slash")}.padding(end=12.dp,top=10.dp,bottom=10.dp))
            }
        }
    }
}

