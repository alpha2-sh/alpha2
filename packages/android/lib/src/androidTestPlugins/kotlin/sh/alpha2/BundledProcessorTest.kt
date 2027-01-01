package sh.alpha2

import android.system.Os
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.MessageDigest
import java.util.Collections
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class BundledProcessorTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    @Before
    fun init() {
        Alpha2Android.init(instrumentation.targetContext)
    }

    private fun copyAsset(assetPath: String, destination: File): File {
        destination.parentFile?.mkdirs()
        instrumentation.context.assets.open(assetPath).use { input ->
            destination.outputStream().use { output -> input.copyTo(output) }
        }
        return destination
    }

    private fun asset(name: String): String =
        copyAsset(name, File(instrumentation.targetContext.cacheDir, name)).absolutePath

    private fun text(name: String): String =
        instrumentation.context.assets.open(name).bufferedReader().use { it.readText() }

    private fun sha256Hex(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val buffer = ByteArray(8192)
            while (true) {
                val read = input.read(buffer)
                if (read <= 0) break
                digest.update(buffer, 0, read)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }

    private fun stagePluginManifest(name: String, resources: List<String> = emptyList()): File {
        val dir = File(instrumentation.targetContext.cacheDir, "bundled-plugins/$name")
        dir.deleteRecursively()
        dir.mkdirs()
        val manifest = copyAsset("plugins/$name/manifest.json", File(dir, "manifest.json"))
        for (resource in resources) {
            copyAsset("plugins/$name/resources/$resource", File(dir, "resources/$resource"))
        }
        return manifest
    }

    private fun expectedAndroidTarget(nativeDir: String): String = when (File(nativeDir).name) {
        "arm64", "arm64-v8a", "aarch64" -> "aarch64-linux-android"
        "x86_64", "amd64" -> "x86_64-linux-android"
        else -> when (Os.uname().machine) {
            "aarch64", "arm64" -> "aarch64-linux-android"
            "x86_64", "amd64" -> "x86_64-linux-android"
            else -> error("unsupported Android ABI: nativeDir=$nativeDir machine=${Os.uname().machine}")
        }
    }

    private fun engine() = Alpha2(EngineConfig(RendererMode.AUTO, VideoDecodeMode.AUTO, VideoFrameMode.AUTO))

    private val mediaAssets
        get() = mapOf(
            "image-source" to asset("cross_topology_parity.png"),
            "audio-source" to asset("audio-only-aac-priming.m4a"),
        )

    @Test
    fun bundledDenoiseProcessorWritesFloatWav(): Unit = runBlocking {
        val nativeDir = instrumentation.targetContext.applicationInfo.nativeLibraryDir
        assertTrue(
            "expected extracted native plugin library under $nativeDir",
            File(nativeDir, "libalpha2_plugin_denoise.so").isFile,
        )
        val manifest = stagePluginManifest("denoise")
        val plugin = Plugin.loadBundled(
            manifestPath = manifest.absolutePath,
            sha256 = sha256Hex(manifest),
            nativeDir = nativeDir,
            supplied = emptyMap(),
        )
        plugin.use {
            assertEquals("alpha2.denoise", it.id())
            assertEquals("processor", it.kind())
            val selected = it.selectedArtifact()
            assertEquals("cdylib", selected.kind)
            assertEquals(expectedAndroidTarget(nativeDir), selected.target)

            val output = File(instrumentation.targetContext.cacheDir, "bundled-denoise.wav")
            output.delete()
            val stages = Collections.synchronizedList(mutableListOf<String>())
            val progress = object : RunProgress {
                override fun onProgress(event: RunProgressEvent) {
                    stages.add(event.stage)
                }
            }
            val requestJson = JSONObject()
                .put(
                    "input",
                    JSONObject()
                        .put("from", "source")
                        .put("source_id", "audio-source")
                        .put("range", JSONObject().put("start", 0).put("end", 48_000)),
                )
                .put("params", JSONObject().put("quality", "fast"))
                .toString()

            engine().use { engine ->
                val request = ProcessRequest(
                    projectJson = text("host-audio-export-project.json"),
                    requestJson = requestJson,
                    assets = mediaAssets,
                    outputs = mapOf("audio" to output.absolutePath),
                    overwrite = true,
                )
                val outcomeJson = engine.processPlugin(request, it, progress).use { handle ->
                    handle.outcome()
                }
                val outcome = JSONObject(outcomeJson)
                assertEquals("alpha2.denoise", outcome.getJSONObject("madeBy").getString("processor"))
                val audio = outcome.getJSONObject("outputs").getJSONObject("audio")
                assertEquals("audio", audio.getString("kind"))
                assertEquals(48_000, audio.getInt("sampleRate"))
                val channels = audio.getInt("channels")
                val frames = audio.getLong("frames")
                assertTrue(channels > 0)
                assertTrue(frames > 0)
                assertTrue(output.isFile)
                assertEquals(output.length(), audio.getLong("bytes"))
                assertEquals(sha256Hex(output), audio.getString("sha256"))
                assertTrue("stages: $stages", stages.contains("end"))

                val header = ByteArray(80)
                output.inputStream().use { input ->
                    assertEquals(80, input.read(header))
                }
                val wav = ByteBuffer.wrap(header).order(ByteOrder.LITTLE_ENDIAN)
                assertEquals("RIFF", String(header, 0, 4, Charsets.US_ASCII))
                assertEquals("WAVE", String(header, 8, 4, Charsets.US_ASCII))
                assertEquals("fmt ", String(header, 12, 4, Charsets.US_ASCII))
                assertEquals(40, wav.getInt(16))
                assertEquals(0xfffe, wav.getShort(20).toInt() and 0xffff)
                assertEquals(3, wav.getShort(44).toInt())
                assertEquals(channels, wav.getShort(22).toInt())
                assertEquals(48_000, wav.getInt(24))
                assertEquals(32, wav.getShort(34).toInt())
                assertEquals("data", String(header, 72, 4, Charsets.US_ASCII))
                val dataBytes = wav.getInt(76).toLong() and 0xffffffffL
                assertEquals(frames * channels * 4L, dataBytes)
                assertEquals(80L + dataBytes, output.length())
            }
        }
    }

    @Test
    fun bundledMatteProcessorWritesH264MatteMp4(): Unit = runBlocking {
        val nativeDir = instrumentation.targetContext.applicationInfo.nativeLibraryDir
        assertTrue(
            "expected extracted native plugin library under $nativeDir",
            File(nativeDir, "libalpha2_plugin_matte.so").isFile,
        )
        val manifest = stagePluginManifest(
            "matte",
            listOf("person_landscape.tflite", "person_square.tflite"),
        )
        val plugin = Plugin.loadBundled(
            manifestPath = manifest.absolutePath,
            sha256 = sha256Hex(manifest),
            nativeDir = nativeDir,
            supplied = emptyMap(),
        )
        plugin.use {
            assertEquals("alpha2.matte", it.id())
            assertEquals("processor", it.kind())
            val selected = it.selectedArtifact()
            assertEquals("cdylib", selected.kind)
            assertEquals(expectedAndroidTarget(nativeDir), selected.target)

            val output = File(instrumentation.targetContext.cacheDir, "bundled-matte.mp4")
            output.delete()
            val stages = Collections.synchronizedList(mutableListOf<String>())
            val progress = object : RunProgress {
                override fun onProgress(event: RunProgressEvent) {
                    stages.add(event.stage)
                }
            }
            val requestJson = JSONObject()
                .put(
                    "input",
                    JSONObject()
                        .put("from", "timeline")
                        .put("range", JSONObject().put("start", 0).put("end", 12_000)),
                )
                .put(
                    "params",
                    JSONObject()
                        .put("subject", "person")
                        .put("quality", "fast"),
                )
                .toString()

            engine().use { engine ->
                val request = ProcessRequest(
                    projectJson = text("host-audio-export-project.json"),
                    requestJson = requestJson,
                    assets = mediaAssets,
                    outputs = mapOf("matte" to output.absolutePath),
                    overwrite = true,
                )
                val outcomeJson = engine.processPlugin(request, it, progress).use { handle ->
                    handle.outcome()
                }
                val outcome = JSONObject(outcomeJson)
                assertEquals("alpha2.matte", outcome.getJSONObject("madeBy").getString("processor"))
                val matte = outcome.getJSONObject("outputs").getJSONObject("matte")
                assertEquals("video_matte", matte.getString("kind"))
                assertEquals("h264", matte.getString("codec"))
                val width = matte.getInt("width")
                val height = matte.getInt("height")
                assertTrue(width > 0 && width % 2 == 0)
                assertTrue(height > 0 && height % 2 == 0)
                assertTrue(matte.getLong("frames") > 0)
                assertTrue(output.isFile)
                assertEquals(output.length(), matte.getLong("bytes"))
                assertEquals(sha256Hex(output), matte.getString("sha256"))
                assertTrue("stages: $stages", stages.contains("end"))

                val header = ByteArray(12)
                output.inputStream().use { input ->
                    assertEquals(12, input.read(header))
                }
                assertEquals("ftyp", String(header, 4, 4, Charsets.US_ASCII))

                val probeJson = engine.probe(ProbeRequest(listOf(output.absolutePath), false)).use { handle ->
                    handle.outcome()
                }
                val file = JSONObject(probeJson).getJSONArray("files").getJSONObject(0)
                assertEquals("video", file.getString("kind"))
                val track = file.getJSONArray("tracks").getJSONObject(0)
                assertEquals("video", track.getString("kind"))
                assertEquals("h264", track.getString("codec"))
                val video = track.getJSONObject("video")
                assertEquals(width, video.getInt("codedWidth"))
                assertEquals(height, video.getInt("codedHeight"))
            }
        }
    }
}
