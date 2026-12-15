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
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.input.*
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.KeyboardActions

private data class Palette(
    val dark:Boolean, val paper:Color, val side:Color, val raised:Color, val field:Color, val rule:Color,
    val ink:Color, val muted:Color, val soft:Color, val mint:Color, val danger:Color, val amber:Color
)
private fun palette(dark:Boolean, accent:Accent):Palette = if (dark) Palette(
    true, Color(0xFF08090A), Color(0xFF0D0E10), Color(0xFF151719), Color(0xFF1D1F22),
    Color(0xFF2A2C30), Color(0xFFF7F8F8), Color(0xFFA3A8AF), Color(0xFF9298A1),
    Color(accent.dark), Color(0xFFFF827A), Color(0xFFEAB464)
) else Palette(
    false, Color.White, Color(0xFFF7F8F9), Color(0xFFFEFEFF), Color(0xFFEEF0F2),
    Color(0xFFDDDFE3), Color(0xFF17191D), Color(0xFF505660), Color(0xFF646971),
    Color(accent.light), Color(0xFFB32E36), Color(0xFF92580C)
)
private val LocalPalette=staticCompositionLocalOf { palette(true,Accent.GREEN) }
internal val Dark @Composable get()=LocalPalette.current.dark
internal val Paper @Composable get()=LocalPalette.current.paper
internal val Side @Composable get()=LocalPalette.current.side
internal val Raised @Composable get()=LocalPalette.current.raised
internal val Field @Composable get()=LocalPalette.current.field
internal val Rule @Composable get()=LocalPalette.current.rule
internal val Ink @Composable get()=LocalPalette.current.ink
internal val Muted @Composable get()=LocalPalette.current.muted
internal val Soft @Composable get()=LocalPalette.current.soft
internal val Mint @Composable get()=LocalPalette.current.mint
internal val Selected @Composable get()=Mint.copy(alpha=if(Dark).14f else .10f)
internal val Danger @Composable get()=LocalPalette.current.danger
internal val Amber @Composable get()=LocalPalette.current.amber

@Composable
internal fun SageTheme(options:Options,content:@Composable ()->Unit) {
    val dark=when(options.appearance) {
        Appearance.SYSTEM -> isSystemInDarkTheme()
        Appearance.LIGHT -> false
        Appearance.DARK -> true
    }
    val colors=remember(dark,options.accent) { palette(dark,options.accent) }
    CompositionLocalProvider(LocalPalette provides colors) {
        val scheme=remember(colors) {
            with(colors) {
                val base=if (dark) darkColorScheme() else lightColorScheme()
                base.copy(primary=mint,onPrimary=paper,background=paper,onBackground=ink,surface=raised,
                    onSurface=ink,surfaceVariant=field,onSurfaceVariant=muted,
                    primaryContainer=mint.copy(alpha=.18f).compositeOver(raised),onPrimaryContainer=mint,
                    error=danger,outline=rule,surfaceContainer=raised,surfaceContainerHigh=field,
                    surfaceTint=mint,secondary=mint,secondaryContainer=field,onSecondaryContainer=ink)
            }
        }
        MaterialTheme(colorScheme=scheme,content=content)
    }
}

// Monoline icons matching the editor's drawing weight.
internal enum class Glyph(val path:String) {
    NOTE("M14 3H6Q4 3 4 5V19Q4 21 6 21H18Q20 21 20 19V9L14 3ZM14 3V9H20M8 13H16M8 17H13"),
    FOLDER("M4 5H10L12 7H20Q22 7 22 9V18Q22 20 20 20H4Q2 20 2 18V7Q2 5 4 5Z"),
    OPEN("M3 19V7Q3 5 5 5H10L12 7H19Q21 7 21 9M3 19L6 11H22L19 19H3Z"),
    SIDE("M5 4H19Q21 4 21 6V18Q21 20 19 20H5Q3 20 3 18V6Q3 4 5 4ZM9 4V20"),
    UNDO("M9 5L3 11L9 17M3 11H14Q21 11 21 19"),
    REDO("M15 5L21 11L15 17M21 11H10Q3 11 3 19"),
    CHECK("M19 11V19Q19 21 17 21H5Q3 21 3 19V7Q3 5 5 5H13M8 11L12 15L21 4"),
    LIST("M8 6H21M8 12H21M8 18H21M3 6H3.5M3 12H3.5M3 18H3.5"),
    CODE("M7 6L1.5 12L7 18M17 6L22.5 12L17 18M14 4L10 20"),
    LINK("M9 15L15 9M10 7L13 4Q17 0 21 4Q24 8 20 12L17 15M14 17L11 20Q7 24 3 20Q0 16 4 12L7 9"),
    SYNC("M3 5V10H8M3 10C5 1 17 1 20 8M21 19V14H16M21 14C19 23 7 23 4 16"),
    PASTE("M8 5H5Q3 5 3 7V19Q3 21 5 21H19Q21 21 21 19V7Q21 5 19 5H16M8 3H16V7H8ZM8 12H16M8 16H13"),
    COPY("M9 8H19Q21 8 21 10V19Q21 21 19 21H10Q8 21 8 19V10Q8 8 9 8ZM15 5V4Q15 3 13 3H5Q3 3 3 5V13Q3 15 5 15"),
    GIT("M6 3V15M18 9Q18 15 12 15H11M9 18A3 3 0 1 1 3 18A3 3 0 1 1 9 18M21 6A3 3 0 1 1 15 6A3 3 0 1 1 21 6"),
    NEW("M13 4H6Q4 4 4 6V18Q4 20 6 20H18Q20 20 20 18V12M10 11L18 3L21 6L13 14L9 15L10 11Z"),
    CLOCK("M21 12A9 9 0 1 1 3 12A9 9 0 1 1 21 12M12 7V12L15 14")
}

@Composable
internal fun Mark(glyph:Glyph,tint:Color=Muted,size:Dp=19.dp) {
    val path=remember(glyph) { PathParser().parsePathString(glyph.path).toPath() }
    Canvas(Modifier.size(size)) {
        scale(this.size.width/24f, pivot=Offset.Zero) {
            drawPath(path,tint,style=Stroke(width=1.8f,cap=StrokeCap.Round,join=StrokeJoin.Round))
        }
    }
}

@Composable
internal fun Logo(size:Dp) {
    Image(painterResource(R.drawable.sage),null,modifier=Modifier.size(size).clip(RoundedCornerShape(26)))
}

@Composable
internal fun Tool(label:String, enabled:Boolean=true, modifier:Modifier=Modifier,
                  click:()->Unit, content:@Composable ()->Unit) {
    Box(modifier.size(44.dp).clip(RoundedCornerShape(11.dp))
        .semantics { contentDescription=label }
        .clickable(enabled=enabled,role=Role.Button,onClick=click), contentAlignment=Alignment.Center) {
        content()
    }
}

@Composable
internal fun Primary(label:String,enabled:Boolean=true,remove:Boolean=false,onClick:()->Unit) {
    Button(onClick, Modifier.fillMaxWidth().heightIn(min=48.dp), enabled=enabled,
        colors=ButtonDefaults.buttonColors(containerColor=if(remove) Danger else Mint,
            contentColor=Paper,disabledContainerColor=Field,disabledContentColor=Soft),
        shape=RoundedCornerShape(12.dp)) {
        Text(label,fontSize=15.sp,fontWeight=FontWeight.SemiBold,textAlign=TextAlign.Center)
    }
}

@Composable
internal fun Input(value:String,label:String,placeholder:String,modifier:Modifier=Modifier,
                   secret:Boolean=false,enabled:Boolean=true,done:(()->Unit)?=null,change:(String)->Unit) {
    val context=LocalContext.current
    OutlinedTextField(value,change,modifier.fillMaxWidth(),enabled=enabled,
        singleLine=true,textStyle=TextStyle(color=Ink,fontSize=16.sp),
        label={Text(label)},placeholder={Text(placeholder,fontSize=15.sp,color=Soft,maxLines=1)},
        keyboardOptions=KeyboardOptions(imeAction=ImeAction.Done,autoCorrectEnabled=false,
            keyboardType=if(secret) KeyboardType.Password else KeyboardType.Text),
        keyboardActions=KeyboardActions(onDone={ done?.invoke() }),
        visualTransformation=if(secret) PasswordVisualTransformation() else VisualTransformation.None,
        colors=OutlinedTextFieldDefaults.colors(unfocusedBorderColor=if(Dark) Color(0xFF36393E) else Color(0xFFBEC4CA),
            focusedBorderColor=Mint,focusedContainerColor=Side,unfocusedContainerColor=Side,
            cursorColor=Mint,focusedLabelColor=Mint,unfocusedLabelColor=Muted),
        trailingIcon=if (secret) ({ Tool(tr("Вставить токен","Paste token"),enabled=enabled,click={
            val clipboard=context.getSystemService(android.content.ClipboardManager::class.java)
            val text=runCatching { clipboard?.primaryClip?.getItemAt(0)?.text?.toString()?.trim() }.getOrNull()
            if(!text.isNullOrEmpty()) change(text)
            else android.widget.Toast.makeText(context,tr("Скопируй токен в буфер обмена","Copy the token to your clipboard"),android.widget.Toast.LENGTH_SHORT).show()
        }) { Mark(Glyph.PASTE) } }) else null,
        shape=RoundedCornerShape(12.dp))
}

@Composable
internal fun Caption(text:String,tint:Color=Muted,modifier:Modifier=Modifier) {
    Text(text,modifier,color=tint,fontSize=13.sp,lineHeight=19.sp)
}

@Composable
internal fun Line()=HorizontalDivider(color=Rule, thickness=1.dp)

@Composable
internal fun Dot(tint:Color,size:Dp=7.dp) {
    Box(Modifier.size(size).background(tint,CircleShape))
}

