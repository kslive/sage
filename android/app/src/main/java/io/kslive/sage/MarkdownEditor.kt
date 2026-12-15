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
import android.annotation.SuppressLint
import android.net.Uri
import android.view.View
import android.webkit.*
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.viewinterop.AndroidView
import androidx.webkit.WebViewAssetLoader
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import java.io.ByteArrayInputStream
import org.json.JSONObject

internal class Document(val path:String, val epoch:Long, var version:Version, initial:String) {
    var body = initial
    var seq = 0L
    var unsaved = false
    var heading: String? = null
}

private const val HOST = "appassets.androidplatform.net"
private const val ORIGIN = "https://$HOST"
private const val PAGE = "$ORIGIN/assets/editor/index.html"
private fun quote(s:String) = JSONObject.quote(s)
    .replace("\u2028","\\u2028").replace("\u2029","\\u2029")

// The editor never sees the PAT, a GitHub URL for an attachment, or a filesystem path.
internal class EditorHandle {
    private var web: WebView? = null
    private var ready = false
    private var rendered = -1L
    private var current: Document? = null
    private var markdown: Boolean? = null
    var plain by mutableStateOf(false)
    var focused by mutableStateOf(false)
    var failure: (() -> Unit)? = null
    var incoming: ((JSONObject) -> Unit)? = null
    private var config:String?=null
    fun configure(dark:Boolean,accent:Int,spell:Boolean,english:Boolean) {
        val hex=String.format(java.util.Locale.ROOT,"#%06x",accent and 0xffffff)
        val script="window.sageConfigure($dark,'$hex',$spell,$english)"
        if (config==script) return
        config=script
        exec(script)
    }
    fun attach(view: WebView) {
        web=view
        ready=false
        rendered=-1
        markdown=null
        view.postDelayed({ if (web===view && !ready) { detach(view);plain=true } },8000L)
    }
    fun detach(view:WebView) {
        if (web!==view) return
        ready=false
        web=null
        current=null
        focused=false
        rendered=-1
    }
    fun delivery(view:WebView, data:String) {
        if (view!==web || data.length>NOTE_LIMIT*6+256) return
        val msg=runCatching { JSONObject(data) }.getOrNull() ?: return
        if (msg.optString("type")=="ready") {
            ready=true
            config?.let(::exec)
            update(current,markdown ?: false)
        } else if (msg.optLong("epoch",-2L)==rendered) incoming?.invoke(msg)
    }
    fun update(doc:Document?, raw:Boolean) {
        val changeMode = markdown != raw
        current = doc
        if (!ready) { markdown=raw; return }
        if (doc==null) return
        val changed = rendered!=doc.epoch
        if (changed) {
            rendered = doc.epoch
            val note = quote(doc.body)
            val dir = quote(doc.path.folder())
            exec("window.sageSetDoc($note,${doc.epoch},$dir,${doc.seq})")
            doc.heading?.let(::scroll)
            doc.heading=null
        }
        if (changeMode || changed) exec("window.sageSetMode(" + quote(if (raw) "markdown" else "preview") + ")")
        markdown = raw
    }
    private fun exec(script:String) { if (ready) web?.evaluateJavascript(script,null) }
    fun command(name:String) {
        web?.requestFocus()
        exec("window.sageCommand(${quote(name)})")
    }
    fun insert(label:String, destination:String) {
        web?.requestFocus()
        exec("window.sageInsertLink(${quote(label)},${quote(destination)})")
    }
    fun scroll(heading:String) = exec("window.sageScrollToHeading(${quote(heading)})")
    fun snapshot(blur:Boolean=false, done:()->Unit) {
        val view=web
        if (view==null || !ready || rendered<0 || plain) { done(); return }
        val stamp=rendered
        if (blur) view.clearFocus()
        view.evaluateJavascript("window.sageSnapshot()") { wire ->
            if (web!==view || stamp!=rendered) return@evaluateJavascript
            val data=runCatching { JSONObject(wire) }.getOrNull()
            if (data==null || data.optLong("epoch")!=stamp) {
                failure?.invoke()
            } else {
                incoming?.invoke(data.put("type","doc"))
                done()
            }
        }
    }
}

private class LocalAssets(private val loader:WebViewAssetLoader, private val vault:Vault,
                          private val broken:()->Unit): WebViewClient() {
    private fun empty() = WebResourceResponse("text/plain","utf-8",404,"Not Found",
        mapOf("Cache-Control" to "no-store"),ByteArrayInputStream(ByteArray(0)))

    override fun shouldOverrideUrlLoading(view:WebView,request:WebResourceRequest) = true
    override fun shouldInterceptRequest(view:WebView,request:WebResourceRequest):WebResourceResponse {
        val uri=request.url
        if (request.method!="GET" || uri.scheme!="https" || uri.authority!=HOST) return empty()
        return try {
            when {
                uri.path=="/media" -> {
                    val base=uri.getQueryParameter("base") ?: ""
                    val path=uri.getQueryParameter("path") ?: return empty()
                    val (mime,stream)=vault.media(base,path) ?: return empty()
                    WebResourceResponse(mime,null,200,"OK",mapOf("X-Content-Type-Options" to "nosniff",
                        "Cache-Control" to "no-store"),stream)
                }
                uri.path?.matches(Regex("/assets/editor/(index\\.html|editor\\.js|[A-Za-z-]+\\.otf)"))==true ->
                    loader.shouldInterceptRequest(uri) ?: empty()
                else -> empty()
            }
        } catch (_:Exception) { empty() }
    }
    override fun onReceivedError(view:WebView, request:WebResourceRequest,error:WebResourceError) {
        if (request.isForMainFrame || request.url.path=="/assets/editor/editor.js") broken()
    }
    override fun onRenderProcessGone(view:WebView,detail:RenderProcessGoneDetail):Boolean {
        broken()
        return true
    }
}

@SuppressLint("SetJavaScriptEnabled")
@Composable
internal fun MarkdownEditor(vm:SageModel, note:Document, modifier:Modifier) {
    val bridge=vm.editor
    val support=remember { runCatching { WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER) }.getOrDefault(false) }
    val vault=vm.vault ?: return
    if (!support || bridge.plain) {
        LaunchedEffect(bridge) { bridge.plain=true }
        Column(modifier.padding(horizontal=22.dp)) {
            Text(tr("Открыт обычный Markdown. Для предпросмотра обнови Android System WebView.","Plain Markdown is active. Update Android System WebView for live preview."),
                fontSize=13.sp,lineHeight=18.sp,color=Muted,modifier=Modifier.padding(vertical=12.dp))
            var value by remember(note.epoch) { mutableStateOf(note.body) }
            BasicTextField(value,{ value=it; vm.input(note.epoch,note.seq+1,it) },
                Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()).padding(bottom=86.dp),
                textStyle=TextStyle(color=Ink,fontSize=16.sp,lineHeight=25.sp,fontFamily=FontFamily.Monospace),
                keyboardOptions=androidx.compose.foundation.text.KeyboardOptions(autoCorrectEnabled=vm.options.spell),
                cursorBrush=SolidColor(Mint))
        }
        return
    }
    val background=Paper.toArgb()
    val accent=Mint.toArgb()
    val dark=Dark
    val spell=vm.options.spell
    val english=vm.options.english
    AndroidView(factory = { context ->
        val loader=WebViewAssetLoader.Builder().addPathHandler("/assets/",WebViewAssetLoader.AssetsPathHandler(context)).build()
        WebView(context).also { view ->
            bridge.attach(view)
            view.setBackgroundColor(background)
            view.importantForAutofill=View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
            view.isVerticalScrollBarEnabled=false
            view.settings.apply {
                allowFileAccess=false
                allowContentAccess=false
                javaScriptEnabled=true
                javaScriptCanOpenWindowsAutomatically=false
                domStorageEnabled=false
                mixedContentMode=WebSettings.MIXED_CONTENT_NEVER_ALLOW
                cacheMode=WebSettings.LOAD_NO_CACHE
                setSupportMultipleWindows(false)
                blockNetworkLoads=true
            }
            view.onFocusChangeListener=View.OnFocusChangeListener { _,focus -> bridge.focused=focus }
            view.webViewClient=LocalAssets(loader,vault) {
                bridge.detach(view)
                bridge.plain=true
            }
            WebViewCompat.addWebMessageListener(view,"SageAndroid",setOf(ORIGIN)) { target,message,origin,main,_ ->
                if(main && origin.scheme=="https" && origin.authority==HOST) {
                    message.data?.let { bridge.delivery(target,it) }
                }
            }
            view.loadUrl(PAGE)
        }
    },modifier=modifier,onRelease={ view ->
        bridge.detach(view)
        view.destroy()
    },update={ view ->
        view.setBackgroundColor(background)
        bridge.configure(dark,accent,spell,english)
        bridge.update(note,vm.raw)
    })
}
