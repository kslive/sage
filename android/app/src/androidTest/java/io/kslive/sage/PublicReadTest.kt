package io.kslive.sage

import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test
import okhttp3.OkHttpClient
import java.util.concurrent.TimeUnit
import java.nio.file.Files

/** Opt in with -e publicRead true. Read the public source project anonymously.
 * No login, checkout or write to a user's repository. */
class PublicReadTest {
    @Test fun downloadAndOpen() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("publicRead")=="true")
        val dir=Files.createTempDirectory(InstrumentationRegistry.getInstrumentation()
            .targetContext.cacheDir.toPath(), "public-qa-").toFile()
        try {
            val client=OkHttpClient.Builder()
                .followRedirects(false).followSslRedirects(false)
                .retryOnConnectionFailure(false).readTimeout(45, TimeUnit.SECONDS)
                .callTimeout(180,TimeUnit.SECONDS).addInterceptor { chain ->
                    val r=chain.request()
                    check(r.method=="GET" && r.url.host in listOf("api.github.com","codeload.github.com"))
                    val req=r.newBuilder().removeHeader("Authorization").build()
                    chain.proceed(req).also {
                        android.util.Log.i("SageRead","${r.url.host} ${it.code}")
                    }
                }.build()
            val remote=GitHub(Account("kslive/sage","not-a-real-credential"),client=client)
            val vault=Vault(dir)
            val info=Sync(vault,remote).run(false) {}
            val commits=remote.history(info.head.sha)
            assertTrue(commits.size in 1..5)
            assertEquals(info.head.sha,commits.first().sha)
            assertTrue(vault.index.notes.contains("README.md"))
            assertTrue(vault.index.changes.isEmpty())
            val readme=vault.index.entries.getValue("README.md").local!!
            val body=vault.content(readme)
            assertTrue(body.contains("Sage",ignoreCase=true))
            val restored=Vault(dir)
            assertEquals(body,restored.content(readme))
            assertTrue(restored.search("Sage").any { it.path=="README.md" })
            val second=Vault(dir.resolve("other"))
            remote.fetch(info.head,mapOf("README.md" to RemoteFile(readme,vault.rawText(readme).toByteArray().size)),second) {}
            assertEquals(body,second.content(readme))
            android.util.Log.i("SageRead","files=${vault.index.entries.size}, notes=${vault.index.notes.size}")
        } finally { dir.deleteRecursively() }
    }
}
