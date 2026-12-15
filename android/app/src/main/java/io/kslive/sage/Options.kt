package io.kslive.sage

import android.app.Application
import android.content.Context
import androidx.compose.runtime.*

internal enum class Appearance { SYSTEM, LIGHT, DARK }
internal enum class Accent(val dark: Long, val light: Long) {
    GREEN(0xFF4CC38A,0xFF16895A), BLUE(0xFF5B8DEF,0xFF2563C7),
    SAND(0xFFC9986A,0xFF9C6B3C), PURPLE(0xFFB06AD6,0xFF7C3FB0),
    CORAL(0xFFE0707A,0xFFC2434F)
}

private object LocaleState { var english by mutableStateOf(false) }
internal fun tr(ru: String, en: String) = if (LocaleState.english) en else ru

internal class Options(app: Application) {
    private val prefs = app.getSharedPreferences("sage.view",Context.MODE_PRIVATE)
    private fun <T:Enum<T>> choice(key:String, values:List<T>, fallback:T):T {
        val stored=prefs.getString(key,null)
        return values.firstOrNull { it.name==stored } ?: fallback
    }
    init { LocaleState.english=prefs.getBoolean("english",false) }
    var english:Boolean
        get()=LocaleState.english
        set(value) {
            prefs.edit().putBoolean("english",value).apply()
            LocaleState.english=value
        }
    private var mode by mutableStateOf(choice("appearance",Appearance.entries,Appearance.DARK))
    var appearance:Appearance
        get()=mode
        set(value) {
            prefs.edit().putString("appearance",value.name).apply()
            mode=value
        }
    private var color by mutableStateOf(choice("accent",Accent.entries,Accent.GREEN))
    var accent:Accent
        get()=color
        set(value) {
            prefs.edit().putString("accent",value.name).apply()
            color=value
        }
    private var spellOn by mutableStateOf(prefs.getBoolean("spell",true))
    var spell:Boolean
        get()=spellOn
        set(value) {
            prefs.edit().putBoolean("spell",value).apply()
            spellOn=value
        }
    var rate by mutableStateOf(choice("rate",SyncRate.entries,SyncRate.EDIT))
        private set
    val enabled get()=rate!=SyncRate.MANUAL
    val previousRate get()=choice("previousRate",SyncRate.entries.filter { it!=SyncRate.MANUAL },SyncRate.EDIT)
    fun setRateValue(value:SyncRate) {
        prefs.edit().apply {
            putString("rate",value.name)
            if (value!=SyncRate.MANUAL) putString("previousRate",value.name)
        }.apply()
        rate=value
    }
}
