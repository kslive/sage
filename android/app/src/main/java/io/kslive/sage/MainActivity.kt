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
import android.os.Bundle
import androidx.activity.*
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.compose.ui.platform.LocalFocusManager
import android.view.WindowManager
import io.kslive.updates.*

class MainActivity:ComponentActivity() {
    internal val model by viewModels<SageModel>()
    internal var loginSecret by mutableStateOf(false)
    private val updates by viewModels<Updates>()
    override fun onCreate(savedInstanceState:Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(statusBarStyle=SystemBarStyle.dark(android.graphics.Color.TRANSPARENT),
            navigationBarStyle=SystemBarStyle.dark(android.graphics.Color.TRANSPARENT))
        setContent {
            SageTheme(model.options) {
                val dark=Dark
                SideEffect {
                    androidx.core.view.WindowCompat.getInsetsController(window,window.decorView).apply {
                        isAppearanceLightStatusBars=!dark
                        isAppearanceLightNavigationBars=!dark
                    }
                }
                val secure=model.sheet==Sheet.TOKEN || loginSecret
                DisposableEffect(secure) {
                    if(secure) window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
                    else window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
                    onDispose {}
                }
                UpdateHost(updates) { SageApp(model) }
            }
        }
    }
    override fun onPause() { model.pause();super.onPause() }
    override fun onStart() { super.onStart();model.resume() }
    override fun onStop() { model.background();super.onStop() }
}

@Composable
private fun SageApp(vm:SageModel) {
    val snack=remember { SnackbarHostState() }
    LaunchedEffect(vm.alert) {
        vm.alert?.let {
            snack.showSnackbar(it,duration=SnackbarDuration.Short)
            vm.alert=null
        }
    }
    BoxWithConstraints(Modifier.fillMaxSize().background(Paper).safeDrawingPadding().imePadding()) {
        val wide=maxWidth>=720.dp
        val columnWidth=(maxWidth*.27f).coerceIn(260.dp,322.dp)
        when {
            !vm.started -> Box(Modifier.fillMaxSize(),contentAlignment=Alignment.Center) { Logo(62.dp) }
            !vm.loggedIn -> Login(vm)
            else -> {
                val showDoc=wide || vm.viewing && vm.note!=null
                val showLibrary=if(wide) !vm.hideFiles else !showDoc
                BackHandler(vm.sheet==null && (!wide && showDoc || vm.hideFiles || vm.query.isNotEmpty())) {
                    if((!wide && showDoc) || vm.hideFiles) vm.back() else vm.search("")
                }
                Row(Modifier.fillMaxSize()) {
                    if(showLibrary) {
                        val width=if (wide) Modifier.width(columnWidth) else Modifier.fillMaxWidth()
                        Library(vm,width.fillMaxHeight(),wide)
                        if (wide) VerticalDivider(color=Rule)
                    }
                    if(showDoc) Editor(vm,wide,Modifier.weight(1f).fillMaxHeight())
                }
            }
        }
        SnackbarHost(snack,Modifier.align(Alignment.BottomCenter).padding(12.dp)) {
            Snackbar(containerColor=Field,contentColor=Ink,shape=RoundedCornerShape(14.dp)) { Text(it.visuals.message) }
        }
        vm.sheet?.let { Sheets(vm,it) }
    }
}

@Composable
private fun Login(vm:SageModel) {
    var repo by remember { mutableStateOf("") }
    var token by remember { mutableStateOf("") }
    var manual by remember { mutableStateOf(false) }
    val host=androidx.activity.compose.LocalActivity.current as MainActivity
    DisposableEffect(token.isNotEmpty()) {
        host.loginSecret=token.isNotEmpty()
        onDispose { host.loginSecret=false }
    }
    val focus=LocalFocusManager.current
    val enabled=token.isNotBlank() && (!manual || repo.isNotBlank()) && !vm.busy
    val submit={
        if(enabled) {
            focus.clearFocus()
            if (manual) vm.login(repo,token) else vm.discover(token)
        }
    }
    val choices=vm.choices?.takeIf { token.isNotBlank() }
    val previous={ vm.resetChoice();manual=false }
    BackHandler(vm.sheet==null && (choices!=null || manual || vm.busy)) {
        if(vm.busy) vm.cancelLogin() else previous()
    }
    Box(Modifier.fillMaxSize().background(Brush.verticalGradient(listOf(Mint.copy(alpha=.075f).compositeOver(Paper),Paper,Paper)))) {
        Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal=24.dp, vertical=44.dp),
            verticalArrangement=Arrangement.Center,horizontalAlignment=Alignment.CenterHorizontally) {
            Column(Modifier.widthIn(max=if(choices==null) 384.dp else 460.dp).fillMaxWidth()) {
                Row(verticalAlignment=Alignment.CenterVertically, horizontalArrangement=Arrangement.spacedBy(12.dp)) {
                    Logo(44.dp)
                    Text("Sage",fontWeight=FontWeight.Bold,color=Ink,fontSize=29.sp,letterSpacing=(-.9).sp)
                }
                Spacer(Modifier.height(32.dp))
                Text(if(choices==null) tr("Твои заметки","Your notes") else tr("Выбери хранилище","Choose a repository"),
                    fontWeight=FontWeight.Bold,color=Ink,fontSize=27.sp,letterSpacing=(-.6).sp)
                Spacer(Modifier.height(8.dp))
                if (choices==null) {
                    Caption(tr("Вставь токен GitHub, чтобы открыть хранилище.","Paste a GitHub token to open your notes."))
                    Spacer(Modifier.height(18.dp))
                    Input(token,tr("Токен GitHub","GitHub token"),tr("Вставить токен","Paste token"),secret=true,enabled=!vm.busy,done=submit) {
                        vm.resetChoice()
                        token=it.take(501)
                    }
                    Spacer(Modifier.height(10.dp))
                    if (manual) {
                        Input(repo,tr("Репозиторий","Repository"),tr("владелец/название","owner/repository"),enabled=!vm.busy,done=submit) {
                            repo=it.trim().removePrefix("https://github.com/").trimEnd('/').removeSuffix(".git").take(150)
                        }
                        Spacer(Modifier.height(10.dp))
                    }
                    Caption(tr("Для синхронизации нужен доступ Contents на чтение и запись.","Sync requires read and write access to Contents."),Muted)
                } else {
                    Caption(tr("Sage загрузит заметки только из выбранного репозитория.","Sage only downloads notes from the repository you choose."))
                    var filter by remember { mutableStateOf("") }
                    Spacer(Modifier.height(14.dp))
                    if(choices.size>5 || vm.nextPage!=0) {
                        Input(filter,tr("Поиск","Search"),tr("Название или владелец","Repository name or owner")) { filter=it.take(150) }
                        Spacer(Modifier.height(10.dp))
                    }
                    val found=remember(filter,choices) { choices.filter { it.name.contains(filter.trim(),true) } }
                    val listState=rememberLazyListState()
                    LaunchedEffect(filter) { listState.scrollToItem(0) }
                    LazyColumn(Modifier.fillMaxWidth().heightIn(max=312.dp)
                        .clip(RoundedCornerShape(14.dp)).background(Field),state=listState) {
                        items(found,key={it.name}) { row ->
                            Row(Modifier.fillMaxWidth().clickable(!vm.busy) { focus.clearFocus();vm.login(row.name,token) }
                                .padding(horizontal=15.dp,vertical=13.dp),verticalAlignment=Alignment.CenterVertically,
                                horizontalArrangement=Arrangement.spacedBy(12.dp)) {
                                Mark(Glyph.GIT,Mint,19.dp)
                                Column(Modifier.weight(1f)) {
                                    Text(row.name,color=Ink,fontWeight=FontWeight.Medium,fontSize=15.sp,
                                        lineHeight=20.sp,maxLines=2,overflow=TextOverflow.Ellipsis)
                                    Caption((if(row.privateRepo) tr("Приватный","Private") else tr("Публичный","Public"))+
                                        if(row.readOnly)tr(" · Только чтение"," · Read only") else "",Muted)
                                }
                                Icon(Icons.Default.KeyboardArrowRight,null,Modifier.size(19.dp),tint=Muted)
                            }
                            Line()
                        }
                        if (found.isEmpty()) item { Caption(tr("Нет совпадений","No matches"),Muted,Modifier.padding(16.dp)) }
                        if(vm.nextPage!=0) item {
                            TextButton(onClick={vm.discover(token,more=true)},enabled=!vm.busy,
                                modifier=Modifier.fillMaxWidth()) { Text(tr("Загрузить ещё","Load more")) }
                        }
                    }
                }
                vm.error?.let { Caption(it,Danger,Modifier.padding(top=12.dp)) }
                Spacer(Modifier.height(20.dp))
                if (vm.busy) {
                    LinearProgressIndicator(Modifier.fillMaxWidth(),color=Mint,trackColor=Field)
                    Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically) {
                        Caption(vm.status,Ink,Modifier.weight(1f))
                        TextButton(onClick=vm::cancelLogin) { Text(tr("Отмена","Cancel")) }
                    }
                } else {
                    if (choices==null) Primary(if(manual) tr("Открыть хранилище","Open repository") else tr("Продолжить","Continue"),enabled, onClick=submit)
                    Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,
                        horizontalArrangement=if(choices==null)Arrangement.Center else Arrangement.SpaceBetween) {
                        if(choices!=null) TextButton(onClick=previous) {Text(tr("Назад","Back"),color=Muted)}
                        TextButton(onClick={vm.resetChoice();manual=!manual}) {
                            Text(if(manual)tr("Найти по токену","Find with token") else tr("Указать репозиторий вручную","Enter repository manually"),color=Muted)
                        }
                    }
                }
            }
        }
        Tool(tr("Настройки","Settings"),modifier=Modifier.align(Alignment.TopEnd).padding(8.dp),click={ vm.show(Sheet.SETTINGS) }) {
            Icon(Icons.Default.Settings,null,tint=Muted,modifier=Modifier.size(21.dp))
        }
    }
}

