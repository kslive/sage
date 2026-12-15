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
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.foundation.text.KeyboardActions

@Composable
internal fun Library(vm:SageModel,modifier:Modifier,wide:Boolean) {
    val tree=remember(vm.paths.notes) { FolderTree(vm.paths.notes) }
    val rows=remember(tree,vm.expanded) { tree.visible(vm.expanded) }
    val state=rememberLazyListState()
    val searchState=rememberLazyListState()
    val focus=LocalFocusManager.current
    LaunchedEffect(vm.query) { if(vm.query.isNotBlank()) searchState.scrollToItem(0) }
    Column(modifier.background(Side)) {
        Row(Modifier.fillMaxWidth().padding(start=17.dp,end=9.dp,top=10.dp,bottom=11.dp),
            verticalAlignment=Alignment.CenterVertically) {
            Logo(36.dp)
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Text("Sage",fontSize=19.sp,fontWeight=FontWeight.Bold,color=Ink,letterSpacing=(-.4).sp)
                Text(vm.title,fontSize=12.sp,color=Muted,maxLines=1,overflow=TextOverflow.Ellipsis)
            }
            Tool(tr("Новая заметка","New note"),click={focus.clearFocus();vm.show(Sheet.NEW)}) {
                Mark(Glyph.NEW,Mint,22.dp)
            }
        }
        Row(Modifier.fillMaxWidth().padding(horizontal=13.dp).clip(RoundedCornerShape(11.dp))
            .background(Field.copy(alpha=.68f)).heightIn(min=44.dp),verticalAlignment=Alignment.CenterVertically) {
            Spacer(Modifier.width(11.dp))
            Icon(Icons.Default.Search,null,Modifier.size(21.dp),tint=Soft)
            BasicTextField(vm.query,vm::search,Modifier.weight(1f).padding(horizontal=9.dp,vertical=10.dp),
                singleLine=true,textStyle=TextStyle(color=Ink,fontSize=15.sp),cursorBrush=SolidColor(Mint),
                keyboardOptions=KeyboardOptions(imeAction=ImeAction.Search),keyboardActions=KeyboardActions(
                    onSearch={focus.clearFocus()}),
                decorationBox={inner->
                    if(vm.query.isEmpty()) Text(tr("Поиск по заметкам","Search notes"),fontSize=14.sp,maxLines=1,
                        overflow=TextOverflow.Ellipsis,color=Soft)
                    inner()
                })
            if(vm.query.isNotEmpty()) Tool(tr("Очистить поиск","Clear search"),click={vm.search("");focus.clearFocus()}) {
                Icon(Icons.Default.Close,null,Modifier.size(17.dp),tint=Muted)
            }
        }
        val select:(String)->Unit = { path -> focus.clearFocus();vm.open(path) }
        val files=vm.paths
        if(vm.query.isNotBlank()) {
            LazyColumn(Modifier.weight(1f).fillMaxWidth(),state=searchState,
                contentPadding=PaddingValues(start=10.dp,end=10.dp,bottom=26.dp)) {
                item { SectionTitle(if(vm.searching)tr("Ищу…","Searching…") else tr("Найдено","Results"),if(vm.searching) null else vm.hits.size) }
                if(vm.hits.isEmpty() && !vm.searching) item {
                    Caption(tr("Совпадений нет. Попробуй другое слово.","No matches. Try a different word."),Muted,Modifier.padding(10.dp))
                }
                items(vm.hits,key={it.path}) { hit ->
                    FileItem(vm,hit.path,select,wide,description=hit.excerpt ?: hit.path.folder(),search=true)
                }
            }
        } else {
            LazyColumn(Modifier.fillMaxWidth().weight(1f),state=state,
                contentPadding=PaddingValues(start=10.dp,end=10.dp,bottom=26.dp)) {
                item("all") { SectionTitle(tr("Файлы","Files"),files.notes.size) }
                if (rows.isEmpty()) item {
                    Column(Modifier.padding(10.dp)) {
                        Caption(if(vm.busy) tr("Получаю файлы…","Fetching files…") else tr("В этом хранилище ещё нет заметок.","This repository has no notes yet."))
                        if(!vm.busy) TextButton(onClick={vm.show(Sheet.NEW)}) { Text(tr("Создать заметку","Create note")) }
                    }
                }
                items(rows,key={"tree/"+it.path}) { row ->
                    if(row.directory) Folder(vm,row)
                    else FileItem(vm,row.path,select,wide,depth=row.depth)
                }
            }
        }
        if(files.conflicts.isNotEmpty() || vm.error!=null) {
            Column(Modifier.fillMaxWidth().padding(11.dp).clip(RoundedCornerShape(10.dp))
                .background(Amber.copy(.09f)).clickable {
                    vm.show(if(files.conflicts.isEmpty())Sheet.SETTINGS else Sheet.CONFLICT)
                }.padding(12.dp)) {
                Caption(if(files.conflicts.isNotEmpty()) tr("Проверить разные версии · ${files.conflicts.size}","Review conflicts · ${files.conflicts.size}")
                    else vm.error.orEmpty(),Amber)
            }
        }
        Line()
        Row(Modifier.fillMaxWidth().padding(horizontal=8.dp,vertical=6.dp),verticalAlignment=Alignment.CenterVertically) {
            Tool(tr("Синхронизировать","Sync now"),enabled=!vm.busy,click={vm.sync(true)}) {
                if(vm.busy) CircularProgressIndicator(Modifier.size(18.dp),color=Mint,strokeWidth=2.dp)
                else Mark(Glyph.SYNC,if(vm.error!=null) Amber else Mint,20.dp)
            }
            Column(Modifier.weight(1f).clip(RoundedCornerShape(8.dp)).clickable {vm.show(Sheet.SETTINGS)}
                .padding(start=4.dp,top=4.dp,bottom=4.dp)) {
                Text("GitHub",color=Ink,fontSize=14.sp,fontWeight=FontWeight.Medium)
                Text(vm.header,color=if(vm.error!=null || files.conflicts.isNotEmpty()) Amber else Muted,
                    fontSize=12.sp,lineHeight=16.sp,maxLines=2,overflow=TextOverflow.Ellipsis)
            }
        }
        Row(Modifier.fillMaxWidth().padding(start=8.dp,end=8.dp,bottom=7.dp)
            .clip(RoundedCornerShape(10.dp)).clickable(role=Role.Button) {vm.show(Sheet.SETTINGS)}
            .heightIn(min=44.dp).padding(horizontal=12.dp),verticalAlignment=Alignment.CenterVertically,
            horizontalArrangement=Arrangement.spacedBy(16.dp)) {
            Icon(Icons.Default.Settings,null,Modifier.size(20.dp),tint=Muted)
            Text(tr("Настройки","Settings"),Modifier.weight(1f),fontSize=14.sp,fontWeight=FontWeight.Medium,color=Ink)
            Icon(Icons.Default.KeyboardArrowRight,null,Modifier.size(17.dp),tint=Soft)
        }
    }
}

@Composable
private fun SectionTitle(text:String,count:Int?=null) {
    Row(Modifier.padding(start=9.dp,end=10.dp,top=22.dp,bottom=7.dp),verticalAlignment=Alignment.CenterVertically) {
        Text(text.uppercase(),fontSize=11.sp,fontWeight=FontWeight.SemiBold,letterSpacing=1.2.sp,color=Soft,
            modifier=Modifier.weight(1f))
        count?.let { Text("$it",fontSize=12.sp,color=Soft) }
    }
}

@Composable
private fun Folder(vm:SageModel,row:RowFile) {
    val opened=row.path in vm.expanded
    Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(9.dp)).clickable{vm.folder(row.path)}
        .heightIn(min=44.dp).padding(start=(3+row.depth.coerceAtMost(5)*14).dp),
        verticalAlignment=Alignment.CenterVertically) {
        Icon(if(opened) Icons.Default.KeyboardArrowDown else Icons.Default.KeyboardArrowRight,null,
            Modifier.size(19.dp),tint=Soft)
        Mark(if(opened)Glyph.OPEN else Glyph.FOLDER,if(opened)Mint else Muted,18.dp)
        Text(row.path.leaf(),Modifier.weight(1f).padding(horizontal=9.dp),color=Ink,
            fontWeight=FontWeight.Medium,maxLines=1,overflow=TextOverflow.Ellipsis,fontSize=14.sp)
        if(opened) Tool(tr("Создать в папке ","Create in folder ")+row.path,click={vm.show(Sheet.NEW,row.path)}) {
            Icon(Icons.Default.Add,null,tint=Soft,modifier=Modifier.size(19.dp))
        } else Text(row.count.toString(),Modifier.padding(end=12.dp),fontSize=12.sp,color=Soft)
    }
}

@Composable
private fun FileItem(vm:SageModel,path:String,click:(String)->Unit,wide:Boolean,depth:Int=0,
                     description:String?=null,search:Boolean=false) {
    val active=wide && vm.note?.path==path
    val item=vm.paths.entries[path]
    Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(9.dp))
        .background(if(active) Selected else Color.Transparent)
        .semantics{ selected=active;contentDescription=path }.clickable {click(path)}
        .heightIn(min=if(wide) 43.dp else 48.dp)
        .padding(start=(if (search) 9 else 22+14*depth.coerceAtMost(5)).dp,end=12.dp,top=8.dp,bottom=8.dp),
        verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(9.dp)) {
        Mark(Glyph.NOTE,if(active) Mint else Soft,18.dp)
        Column(Modifier.weight(1f)) {
            Text(path.title(),fontSize=if(wide)14.sp else 15.sp,maxLines=if(search)2 else 1,
                fontWeight=if(active) FontWeight.SemiBold else FontWeight.Normal,overflow=TextOverflow.Ellipsis,
                color=if(active) Mint else Ink.copy(.9f))
            if(!description.isNullOrBlank()) Text(description,color=Muted,fontSize=12.sp,
                lineHeight=17.sp,maxLines=2,overflow=TextOverflow.Ellipsis,modifier=Modifier.padding(top=3.dp))
        }
        if(item?.changed==true) Dot(if(item.conflict) Amber else Mint,6.dp)
    }
}

