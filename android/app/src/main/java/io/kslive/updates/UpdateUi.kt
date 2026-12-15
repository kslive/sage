package io.kslive.updates

import io.kslive.sage.tr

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
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.delay

val LocalUpdates = staticCompositionLocalOf<Updates> { error("Missing update channel") }

@Composable
fun UpdateHost(updates: Updates, content: @Composable () -> Unit) {
    val context=LocalContext.current
    val owner=LocalLifecycleOwner.current
    var started by remember { mutableStateOf(false) }
    DisposableEffect(owner) {
        val observer=LifecycleEventObserver { _, e ->
            if(e==Lifecycle.Event.ON_START) started=true
            if(e==Lifecycle.Event.ON_STOP) started=false
        }
        owner.lifecycle.addObserver(observer)
        onDispose { owner.lifecycle.removeObserver(observer) }
    }
    LaunchedEffect(started,updates.automatic) {
        if (started && updates.automatic) { delay(3000); updates.check(manual=false) }
    }
    CompositionLocalProvider(LocalUpdates provides updates) { content() }
    val requestPermission=rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) {
        if (!updates.needsPermission) updates.install { intent-> context.startActivity(intent) }
        else updates.status=UpdateMessage("Разрешение не выдано. Установку можно повторить позже.","Permission was not granted. You can retry installation later.")
    }
    val release=updates.available
    if (updates.dialog && release!=null) Dialog(onDismissRequest=updates::later) {
        Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(22.dp))
            .background(MaterialTheme.colorScheme.surface).verticalScroll(rememberScrollState()).padding(22.dp),
            verticalArrangement=Arrangement.spacedBy(14.dp)) {
            Text(tr("Обновление $PRODUCT","Update $PRODUCT"),fontWeight=FontWeight.Bold,fontSize=21.sp,
                color=MaterialTheme.colorScheme.onSurface)
            Text("${updates.version}  →  ${release.version}   ·   "+android.text.format.Formatter.formatShortFileSize(context,release.size),
                color=MaterialTheme.colorScheme.primary,fontSize=14.sp)
            if (release.notes.isNotBlank()) Text(release.notes,fontSize=14.sp,lineHeight=21.sp,
                color=MaterialTheme.colorScheme.onSurface)
            Text(tr("Установку подтвердит Android. Открытое приложение перезапустится.","Android will ask you to confirm. The app will restart."),
                fontSize=13.sp,lineHeight=18.sp,color=MaterialTheme.colorScheme.onSurfaceVariant)
            if (updates.percent>=0) LinearProgressIndicator({updates.percent/100f},Modifier.fillMaxWidth())
            updates.status?.text?.let { Text(it,fontSize=13.sp,color=MaterialTheme.colorScheme.onSurfaceVariant) }
            Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.End, verticalAlignment=Alignment.CenterVertically) {
                TextButton(onClick=updates::later) { Text(tr("Позже","Later")) }
                Spacer(Modifier.width(6.dp))
                Button(onClick={
                    when {
                        !updates.ready -> updates.download()
                        updates.needsPermission -> try { requestPermission.launch(updates.permissionIntent) }
                            catch (_:Exception){ updates.status=UpdateMessage("Открой в настройках Android разрешение на установку приложений для $PRODUCT.","Allow $PRODUCT to install apps in Android settings.") }
                        else -> updates.install { context.startActivity(it) }
                    }
                },enabled=!updates.busy,shape=RoundedCornerShape(11.dp)) {
                    Text(when {
                        updates.percent>=0 -> "${updates.percent}%"
                        updates.ready -> tr("Установить","Install")
                        else -> tr("Скачать","Download")
                    })
                }
            }
        }
    }
}

@Composable
fun UpdateRow() {
    val updates=LocalUpdates.current
    val colors=MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth(),verticalArrangement=Arrangement.spacedBy(5.dp)) {
        Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(tr("Обновления","Updates"),fontSize=15.sp,color=colors.onSurface,fontWeight=FontWeight.SemiBold)
                Text("$PRODUCT ${updates.version} · Android",color=colors.onSurfaceVariant,fontSize=13.sp)
            }
            TextButton(onClick={
                if (updates.available!=null) updates.dialog=true else updates.check(manual=true)
            },enabled=!updates.checking) {
                Text(when {
                    updates.checking -> tr("Проверяю…","Checking…")
                    updates.percent>=0 -> "${updates.percent}%"
                    updates.available!=null -> tr("Обновить","Update")
                    else -> tr("Проверить","Check now")
                })
            }
        }
        Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically) {
            Text(tr("Проверять раз в день","Check once a day"),fontSize=14.sp,color=colors.onSurfaceVariant,modifier=Modifier.weight(1f))
            Switch(updates.automatic,updates::changeAutomatic)
        }
        if (updates.available==null) updates.status?.text?.let {
            Text(it,fontSize=13.sp,color=colors.onSurfaceVariant)
        }
    }
}

