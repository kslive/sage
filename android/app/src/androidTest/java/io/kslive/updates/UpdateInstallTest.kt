package io.kslive.updates

import android.content.pm.PackageManager
import android.os.Build
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test

class UpdateInstallTest {
    @Suppress("DEPRECATION")
    @Test fun checkRealArchives() {
        val ctx=InstrumentationRegistry.getInstrumentation().targetContext
        assumeTrue(Build.HARDWARE.contains("ranchu") && InstrumentationRegistry.getArguments().getString("ota")=="true")
        val pm=ctx.packageManager
        fun build(name:String):BuildIdentity {
            return identity(checkNotNull(pm.getPackageArchiveInfo(ctx.cacheDir.resolve(name).absolutePath,
                PackageManager.GET_SIGNING_CERTIFICATES)))
        }
        val old=build("old.apk")
        val current=build("current.apk")
        val other=build("other.apk")
        val version=checkNotNull(Version.parse(current.name))
        assertTrue(mayUpdate(old,current,version))
        assertFalse(mayUpdate(current,old,checkNotNull(Version.parse(old.name))))
        assertFalse(mayUpdate(old,other,version))
        assertNotEquals(current.signers,other.signers)
        assertEquals(current.id,other.id)
        assertEquals(current.name,other.name)
    }
}

