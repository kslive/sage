package io.kslive.sage

import android.graphics.Bitmap
import android.os.Build
import android.os.SystemClock
import android.view.View
import android.view.MotionEvent
import android.view.ViewGroup
import android.webkit.WebView
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

class EditorTest {
    private val inst=InstrumentationRegistry.getInstrumentation()
    private fun web(v:View):WebView? {
        if (v is WebView) return v
        if(v is ViewGroup) for(i in 0 until v.childCount) web(v.getChildAt(i))?.let{return it}
        return null
    }
    private lateinit var screen:ActivityScenario<MainActivity>
    private fun main(job:(SageModel)->Unit) { screen.onActivity{job(it.model)} }
    private fun until(label:String,ready:(SageModel)->Boolean) {
        var success=false
        val start=SystemClock.uptimeMillis()
        while(!success && SystemClock.uptimeMillis()-start<14000L) {
            main { success=ready(it) }
            if (!success) SystemClock.sleep(80)
        }
        var state=""
        main { state="busy=${it.busy}, saving=${it.saving}, plain=${it.editor.plain}, switching=${it.switching}, error=${it.error ?: it.sheetError ?: it.saveError}" }
        assertTrue("$label $state",success)
    }
    private fun js(code:String):String? {
        val result=AtomicReference<String>()
        val complete=CountDownLatch(1)
        screen.onActivity {
            val view=web(it.window.decorView)
            if (view==null) complete.countDown()
            else view.evaluateJavascript(code) { value->result.set(value);complete.countDown() }
        }
        assertTrue(complete.await(4,TimeUnit.SECONDS))
        return result.get()
    }
    private fun content(wanted:String) {
        var result:String?=null
        for(i in 1..90) {
            result=js("document.querySelector('.cm-content')?.innerText || ''")
            if (result?.contains(wanted)==true) return
            SystemClock.sleep(100)
        }
        var plain=false
        main { plain=it.editor.plain }
        fail("Editor missing '$wanted', plain=$plain, DOM=${result?.take(180)}")
    }
    private fun tapEditor(selector:String) {
        js("""document.querySelector('$selector')?.scrollIntoView({block:'center'})""")
        SystemClock.sleep(270)
        val rect=org.json.JSONArray(js("""(()=>{
            const b=document.querySelector('$selector').getBoundingClientRect()
            return [(b.left+b.width/2)/innerWidth,(b.top+b.height/2)/innerHeight]
        })()"""))
        var x=0f
        var y=0f
        screen.onActivity { activity ->
            val w=checkNotNull(web(activity.window.decorView))
            val p=IntArray(2)
            w.getLocationOnScreen(p)
            x=p[0]+rect.getDouble(0).toFloat()*w.width
            y=p[1]+rect.getDouble(1).toFloat()*w.height
        }
        val start=SystemClock.uptimeMillis()
        for (action in intArrayOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP)) {
            val ev=MotionEvent.obtain(start,SystemClock.uptimeMillis(),action,x,y,0)
            ev.source=android.view.InputDevice.SOURCE_TOUCHSCREEN
            try { assertTrue(inst.uiAutomation.injectInputEvent(ev,true)) } finally { ev.recycle() }
            SystemClock.sleep(75)
        }
    }
    private fun typeAndReturn(path:String) {
        tapEditor(".cm-checkbox:not(.cm-checkbox-on)")
        until("touch checkbox"){it.note?.body?.contains("[x] Проверить адаптивную")==true && !it.saving}
        tapEditor(".tok-link")
        until("touch relative link"){it.note?.path=="Проекты/Заметки к релизу.md" && !it.switching}
        content("на этой неделе")
        tapEditor(".cm-line:nth-child(3)")
        until("focus editable body"){it.editor.focused}
        inst.sendStringSync("test275")
        until("keyboard"){it.note?.body?.contains("test275")==true && !it.saving}
        main { it.back() }
        until("save on back"){!it.viewing && !it.switching}
        main { it.open("Проекты/Заметки к релизу.md") }
        until("reselect on phone"){it.viewing}
        content("test275")
        main { it.open(path) }
        until("return"){it.note?.path==path && !it.switching}
        content("прототипа")
    }
    private fun snap(label:String) {
        SystemClock.sleep(500)
        val shot=checkNotNull(inst.uiAutomation.takeScreenshot())
        inst.targetContext.cacheDir.resolve("$label.png").outputStream().use {
            shot.compress(Bitmap.CompressFormat.PNG,100,it)
        }
        if (label=="editor-preview" || label=="editor-source") {
            val pos=IntArray(2)
            var w=0
            var h=0
            screen.onActivity { activity ->
                val view=checkNotNull(web(activity.window.decorView))
                view.getLocationOnScreen(pos)
                w=view.width
                h=view.height * 2 / 5
            }
            // DOM assertions alone pass even when WebView skips drawing the lines.
            val pixels=IntArray(w*h)
            shot.getPixels(pixels,0,w,pos[0],pos[1],w,h)
            val ink=pixels.count { pixel -> (pixel ushr 16 and 255)>165 &&
                (pixel ushr 8 and 255)>165 && (pixel and 255)>165 }
            assertTrue("$label: only $ink bright text pixels on screen",ink>200)
        }
        shot.recycle()
    }
    private fun press(label:String) {
        val ui=inst.uiAutomation
        fun find(node:android.view.accessibility.AccessibilityNodeInfo?):android.view.accessibility.AccessibilityNodeInfo? {
            node ?: return null
            if (node.text?.toString()==label || node.contentDescription?.toString()==label) return node
            for(i in 0 until node.childCount) find(node.getChild(i))?.let { return it }
            return null
        }
        for(i in 1..36) {
            val node=find(ui.rootInActiveWindow)
            if (node!=null) {
                val box=android.graphics.Rect()
                node.getBoundsInScreen(box)
                if(!box.isEmpty) {
                    val start=SystemClock.uptimeMillis()
                    for(action in intArrayOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP)) {
                        val ev=MotionEvent.obtain(start,SystemClock.uptimeMillis(),action,box.exactCenterX(),box.exactCenterY(),0)
                        ev.source=android.view.InputDevice.SOURCE_TOUCHSCREEN
                        try { assertTrue(ui.injectInputEvent(ev,true)) } finally { ev.recycle() }
                        SystemClock.sleep(70)
                    }
                    SystemClock.sleep(200)
                    return
                }
            }
            SystemClock.sleep(90)
        }
        fail("No control: $label")
    }

    @Test fun periodicSyncAfterRestart() {
        assumeTrue(Build.HARDWARE.contains("ranchu") &&
            InstrumentationRegistry.getArguments().getString("sage")=="qa")
        val app=inst.targetContext.applicationContext as TestApp
        val server=app.upstream
        val auth=Accounts(app)
        assumeTrue(auth.load()==null)
        ActivityScenario.launch(MainActivity::class.java).use { a ->
            screen=a
            until("first launch"){it.started}
            main { it.discover("local-qa-example") }
            until("login"){it.loggedIn && !it.busy}
            main { it.setRate(SyncRate.HOURLY) }
        }
        val count=server.reads
        val account=checkNotNull(auth.load())
        // Model a six-minute absence. A five-minute timer is due, an hourly timer is not.
        auth.synced(account,System.currentTimeMillis()-360_000L)
        ActivityScenario.launch(MainActivity::class.java).use { a ->
            screen=a
            until("restored"){it.started && !it.busy && it.loggedIn}
            main { assertEquals(SyncRate.HOURLY,it.options.rate) }
            SystemClock.sleep(650)
            assertEquals(count,server.reads)
            main { it.setRate(SyncRate.FIVE_MINUTES) }
        }
        ActivityScenario.launch(MainActivity::class.java).use { a ->
            screen=a
            until("overdue timer"){it.started && !it.busy && it.loggedIn && server.reads>count}
            main { assertEquals(SyncRate.FIVE_MINUTES,it.options.rate) }
            assertEquals(count+1,server.reads)
            until("success recorded"){ it.lastSuccess>System.currentTimeMillis()-5_000L }
            main { it.setRate(SyncRate.EDIT);it.logout() }
            until("signed out"){!it.loggedIn}
        }
    }

    @Test fun settingsAndManualMode() {
        assumeTrue(Build.HARDWARE.contains("ranchu") &&
            InstrumentationRegistry.getArguments().getString("sage")=="qa")
        val app=inst.targetContext.applicationContext as TestApp
        val server=app.upstream
        val auth=Accounts(app)
        assumeTrue(auth.load()==null)
        val baseline=server.writes
        val project=server.project
        ActivityScenario.launch(MainActivity::class.java).use { a ->
            screen=a
            until("first launch"){it.started}
            main { it.discover("local-qa-example") }
            until("login"){it.loggedIn && !it.busy}
            main { it.open(project) }
            until("opened"){it.viewing && it.note?.path==project && !it.switching}
            content("прототипа")
            main { it.show(Sheet.SETTINGS) }
            snap("git-tab")
            press("Вручную")
            until("manual"){ it.options.rate==SyncRate.MANUAL && !it.options.enabled }
            press("Общие")
            snap("general-tab")
            press("Проверка орфографии")
            until("spell switched"){ !it.options.spell }
            press("Вид")
            press("Светлая")
            press("Фиолетовый")
            until("appearance"){it.options.appearance==Appearance.LIGHT && it.options.accent==Accent.PURPLE}
            snap("looks-tab")
            press("Общие")
            val result=io.kslive.updates.UpdateMessage("Нет обновлений","Up to date")
            main { assertEquals("Нет обновлений",result.text) }
            press("English")
            until("language"){it.options.english}
            main { assertEquals("Up to date",result.text) }
            snap("english-tab")
            press("Updates")
            snap("update-tab")
            press("About")
            snap("about-tab")
            press("Close")
            until("dialog closed"){it.sheet==null}
            content("прототипа")
            assertEquals("\"light\"",js("document.documentElement.dataset.theme"))
            assertEquals("\"en\"",js("document.documentElement.lang"))
            assertEquals("\"#7c3fb0\"",js("document.documentElement.style.getPropertyValue('--ac')"))
            assertEquals("\"false\"",js("document.querySelector('.cm-content').getAttribute('spellcheck')"))
            snap("light-editor")
            main { it.editor.insert("Private edit","../example.md") }
            until("offline edit"){ !it.saving && it.paths.changes.containsKey(project) }
            main { it.show(Sheet.SETTINGS) }
            snap("sync-queue")
            main { it.closeSheet() }
        }
        val count=server.reads
        ActivityScenario.launch(MainActivity::class.java).use { a ->
            screen=a
            until("restored"){it.started && !it.busy && it.loggedIn}
            main {
                assertTrue(it.options.english && !it.options.spell)
                assertEquals(Accent.PURPLE,it.options.accent)
                assertEquals(Appearance.LIGHT,it.options.appearance)
                assertEquals(SyncRate.MANUAL,it.options.rate)
                assertTrue(it.paths.changes.containsKey(project))
                assertTrue(it.lastSuccess>0L)
            }
            SystemClock.sleep(2900)
            assertEquals(count,server.reads)
            assertEquals(baseline,server.writes)
            main { it.sync(true) }
            until("manual success"){it.paths.changes.isEmpty() && !it.busy && server.writes==baseline+1}
            assertTrue(server.text(project)!!.contains("Private edit"))
            main {
                it.setRate(SyncRate.HOURLY)
                it.setAuto(false)
                it.setAuto(true)
                assertEquals(SyncRate.HOURLY,it.options.rate)
                it.setRate(SyncRate.EDIT)
                it.options.english=false
                it.options.appearance=Appearance.DARK
                it.options.accent=Accent.GREEN
                it.options.spell=true
                it.open(project)
            }
            until("active"){it.viewing && it.note?.path==project && !it.switching}
            content("прототипа")
            main { it.editor.insert("Another edit","../example.md") }
            until("saved"){ !it.saving && it.paths.changes.containsKey(project) }
            main { it.setAuto(false) }
            SystemClock.sleep(5300)
            assertEquals(baseline+1,server.writes)
            main { it.setAuto(true) }
            until("auto send"){ !it.busy && it.paths.changes.isEmpty() && server.writes==baseline+2 }
            main { it.logout() }
            until("clear"){!it.loggedIn}
        }
    }

    @Test fun loginEditSyncAndReturn() {
        assumeTrue(Build.HARDWARE.contains("ranchu") &&
            InstrumentationRegistry.getArguments().getString("sage")=="qa")
        val app=inst.targetContext.applicationContext as TestApp
        val server=app.upstream
        val auth=Accounts(app)
        assumeTrue(auth.load()==null)
        val path=server.project
        val alt="Черновики/Список.md"
        ActivityScenario.launch(MainActivity::class.java).use { a->
            screen=a
            until("first launch"){it.started}
            app.offerMultiple=true
            main { assertTrue(it.repo.isEmpty());it.discover("local-qa-example") }
            until("choose repository"){it.choices?.size==3 && !it.busy}
            assertNull(auth.load())
            main { assertFalse(it.loggedIn);it.resetChoice();assertNull(it.choices) }
            app.offerMultiple=false
            main {assertTrue(it.repo.isEmpty());it.discover("local-qa-example")}
            until("login"){it.loggedIn && !it.busy && it.paths.notes.size==10}
            assertEquals(0,server.writes)
            assertEquals("qa/demo",auth.load()?.repo)
            assertFalse(app.getSharedPreferences("sage.session",0).all.toString().contains("local-qa-example"))
            main { it.open(path) }
            until("open"){it.note?.path==path && it.viewing && !it.switching}
            content("прототипа")
            snap("editor-preview")
            typeAndReturn(path)
            main { it.changeMode(true) }
            content("**первого прототипа**")
            snap("editor-source")
            main { it.changeMode(false); it.editor.insert("Ссылка","../Идеи.md");it.open("Идеи.md") }
            until("switch and flush"){it.note?.path=="Идеи.md" && !it.switching &&
                it.paths.changes[path]?.local!=null}
            content("новой версии")
            assertFalse(js("window.sageSnapshot().text")!!.contains("Ссылка"))
            main {it.editor.command("undo")}
            content("новой версии")
            main {it.search("прототипа")}
            until("full text search"){it.hits.firstOrNull()?.path==path && !it.searching}
            main {it.search(""); it.open(path)}
            until("restore edit"){it.note?.path==path && it.note!!.body.contains("[Ссылка](../Идеи.md)")}
            content("прототипа")
            main { it.sync(true) }
            until("published"){server.writes==1 && it.paths.changes.isEmpty() && !it.busy}
            assertTrue(server.text(path)!!.contains("[Ссылка](../Идеи.md)"))
            main {it.show(Sheet.SETTINGS)}
            snap("editor-settings")
            main {it.closeSheet();it.show(Sheet.NEW);it.changeName(alt,true)}
            until("create"){it.note?.path==alt && !it.switching}
            main {it.editor.insert("Список","https://example.test/")}
            a.moveToState(Lifecycle.State.CREATED)
            a.moveToState(Lifecycle.State.RESUMED)
            until("background save"){it.note?.body?.contains("Список")==true && !it.saving}
            main {it.sync(true)}
            until("sync note"){!it.busy && it.paths.changes.isEmpty() && server.text(alt)?.contains("Список")==true}
            main {it.editor.insert("Android","../Идеи.md")}
            until("new edit"){it.paths.changes[alt]!=null && !it.saving}
            server.replace(alt,"Правка с Mac")
            main {it.sync(true)}
            until("server conflict"){it.paths.conflicts==listOf(alt) && !it.busy}
            main {it.show(Sheet.CONFLICT)}
            snap("editor-conflict")
            main {it.resolve(alt,it.paths.entries.getValue(alt),Resolution.BOTH)}
            until("both kept"){it.paths.conflicts.isEmpty() && it.paths.notes.size==12 && !it.switching}
            main {it.sync(true)}
            until("conflict synced"){!it.busy && it.paths.changes.isEmpty()}
            assertEquals("Правка с Mac",server.text(alt))
            assertTrue(server.text("Черновики/Список (Android).md")!!.contains("Android"))
            a.recreate()
            until("activity restored"){it.loggedIn && !it.busy}
            main {it.logout()}
            until("logout"){!it.loggedIn}
            assertNull(auth.load())
        }
    }
}
