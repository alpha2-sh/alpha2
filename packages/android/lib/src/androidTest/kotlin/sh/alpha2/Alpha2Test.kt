package sh.alpha2

import android.graphics.PixelFormat
import android.hardware.HardwareBuffer
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.FloatBuffer
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.takeWhile
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Assume.assumeFalse
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.json.JSONArray
import org.json.JSONObject

/** The library through its Kotlin API in an app process, where audio output and windows exist. */
@RunWith(AndroidJUnit4::class)
class Alpha2Test {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    @Before
    fun init() {
        Alpha2Android.init(instrumentation.targetContext)
    }

    /** A test asset copied to the app's cache, as an app would hand over a file it owns. */
    private fun asset(name: String): String {
        val file = File(instrumentation.targetContext.cacheDir, name)
        instrumentation.context.assets.open(name).use { input ->
            file.outputStream().use { output -> input.copyTo(output) }
        }
        return file.absolutePath
    }

    private fun text(name: String) =
        instrumentation.context.assets.open(name).bufferedReader().use { it.readText() }

    private fun engine() = Alpha2(EngineConfig(RendererMode.AUTO, VideoDecodeMode.AUTO, VideoFrameMode.AUTO))

    private val audioAssets
        get() = mapOf(
            "image-source" to asset("cross_topology_parity.png"),
            "audio-source" to asset("audio-only-aac-priming.m4a"),
        )

    private fun plain(value: Any?): Any? = when (value) {
        is JSONObject -> value.keys().asSequence().associateWith { plain(value.get(it)) }
        is JSONArray -> (0 until value.length()).map { plain(value.get(it)) }
        is Number -> value.toDouble()
        JSONObject.NULL -> null
        else -> value
    }

    @Test
    fun eachSurfaceCaseIsAnsweredWithTheEnginesReport() {
        val cases = JSONArray(text("diagnose-surface-cases.json"))
        assertTrue(cases.length() > 0)
        for (index in 0 until cases.length()) {
            val case = cases.getJSONObject(index)
            val document = case.getString("text")
            val options = case.getJSONObject("options").toString()
            val answer = when (case.getString("document")) {
                "project" -> diagnoseProject(document, options)
                "spec" -> diagnoseSpec(document, options, emptyList())
                "template" -> diagnoseTemplate(document, options)
                else -> continue
            }
            assertEquals(case.getString("name"), plain(case.getJSONObject("report")), plain(JSONObject(answer)))
        }
        assertTrue(validateProject(text("host-parity-project.json")).isEmpty())
        assertTrue(validateProject("{}").all { it.startsWith("project") })
    }

    @Test
    fun anEffectTimePastWhatTicksHoldIsAnswered() {
        val delay = """{"type":"delay","time_ms":1e18,"feedback":{"mode":"constant","value":0.4},"mix":{"mode":"constant","value":0.25}}"""
        val settings = """{"width":64,"height":36,"frame_rate":{"num":30,"den":1},"sample_rate":48000}"""
        val project = """{"schema_version":1,"id":"p","name":"P","settings":$settings,"sources":[],"timeline":{"tracks":[]},"audio":{"effects":[$delay,$delay]}}"""
        assertTrue(validateProject(project).isNotEmpty())
    }

    @Test
    fun capabilitiesNameTheAndroidMediaBackend() {
        engine().use { engine ->
            val media = JSONObject(engine.capabilities()).getJSONObject("media")
            assertEquals("android", media.getString("platform"))
        }
    }

    @Test
    fun aProjectWithAudioExportsToMp4(): Unit = runBlocking {
        engine().use { engine ->
            val output = File(instrumentation.targetContext.cacheDir, "audio-export.mp4")
            val request = ExportRequest(
                projectJson = text("host-audio-export-project.json"),
                assets = audioAssets,
                frames = emptyMap(),
                resources = emptyMap(),
                outputPath = output.absolutePath,
                overwrite = true,
                container = null,
                videoCodec = null,
                audioCodec = null,
                includeAudio = true,
                startTicks = null,
                endTicks = null,
            )
            val progress = object : ExportProgress {
                override fun onProgress(event: ExportProgressEvent) {}
            }
            val outcome = engine.export(request, progress).use { it.outcome() }
            val report = JSONObject(outcome.reportJson)
            assertEquals("aac", report.getString("audioCodec"))
            assertTrue(output.length() > 0)
        }
    }

    @Test
    fun aSurfaceAttachedTwiceInARowKeepsItsWindow() {
        val reader = ImageReader.newInstance(
            64,
            48,
            PixelFormat.RGBA_8888,
            4,
            HardwareBuffer.USAGE_GPU_COLOR_OUTPUT or HardwareBuffer.USAGE_CPU_READ_OFTEN,
        )
        engine().use { engine ->
            val request = PlayerRequest(
                projectJson = text("host-audio-export-project.json"),
                assets = audioAssets,
                frames = emptyMap(),
                resources = emptyMap(),
            )
            Player(engine, request).use { player ->
                Alpha2Android.attach(player, reader.surface, 64u, 48u)
                Alpha2Android.attach(player, reader.surface, 64u, 48u)
            }
            // Each attach took a reference of its own and the closed player released both, so
            // the surface's window is still there to attach.
            Player(engine, request).use { player ->
                Alpha2Android.attach(player, reader.surface, 64u, 48u)
            }
        }
        reader.close()
    }

    @Test
    fun aPlayerTakesAProjectInParts() {
        val complete = JSONObject(text("host-audio-export-project.json"))
        val skeleton = JSONObject(complete.toString()).put("sources", JSONArray())
        val sources = complete.getJSONArray("sources")
        val parts = (0 until sources.length()).map {
            ProjectPart(key = (it + 1).toULong(), json = sources.getJSONObject(it).toString())
        }
        val leftOut = parts.indices.joinToString(",", "[", "]") {
            """{"place":"/sources","index":$it,"key":${it + 1}}"""
        }
        val request = PlayerRequest(
            projectJson = complete.toString(),
            assets = audioAssets,
            frames = emptyMap(),
            resources = emptyMap(),
        )
        val inParts = request.copy(projectJson = skeleton.toString())
        engine().use { engine ->
            Player(engine, request).use { player ->
                val layers = player.layersAt(0)
                assertThrows(Alpha2Exception.InvalidInput::class.java) {
                    player.updateParts(inParts, leftOut, emptyList())
                }
                player.updateParts(inParts, leftOut, parts)
                assertEquals(layers, player.layersAt(0))
                player.updateParts(inParts, leftOut, emptyList())
                assertEquals(layers, player.layersAt(0))
                player.update(request)
                assertThrows(Alpha2Exception.InvalidInput::class.java) {
                    player.updateParts(inParts, leftOut, emptyList())
                }
            }
        }
    }

    @Test
    fun aThrowingProgressCallbackFailsTheExportAndLeavesNoFile(): Unit = runBlocking {
        engine().use { engine ->
            val output = File(instrumentation.targetContext.cacheDir, "throwing-progress.mp4")
            output.delete()
            val request = ExportRequest(
                projectJson = text("host-audio-export-project.json"),
                assets = audioAssets,
                frames = emptyMap(),
                resources = emptyMap(),
                outputPath = output.absolutePath,
                overwrite = true,
                container = null,
                videoCodec = null,
                audioCodec = null,
                includeAudio = false,
                startTicks = null,
                endTicks = null,
            )
            val progress = object : ExportProgress {
                override fun onProgress(event: ExportProgressEvent) {
                    throw IllegalStateException("the app broke")
                }
            }
            val failure = withTimeout(60_000) {
                engine.export(request, progress).use { runCatching { it.outcome() }.exceptionOrNull() }
            }
            assertTrue("$failure", failure is Alpha2Exception.Failed)
            val failed = failure as Alpha2Exception.Failed
            assertEquals("PROGRESS_CALLBACK_FAILED", failed.code)
            assertTrue(failed.reason, failed.reason.contains("the app broke"))
            assertFalse(output.exists())
        }
    }

    @Test
    fun aPreviewPlaysWithSoundIntoASurface() {
        val drawing = HandlerThread("alpha2-test-compositor").apply { start() }
        // An image reader's surface stands in for a view's; its images are taken as they come,
        // as a compositor would.
        val reader = ImageReader.newInstance(
            64,
            48,
            PixelFormat.RGBA_8888,
            4,
            HardwareBuffer.USAGE_GPU_COLOR_OUTPUT or HardwareBuffer.USAGE_CPU_READ_OFTEN,
        )
        reader.setOnImageAvailableListener({ it.acquireLatestImage()?.close() }, Handler(drawing.looper))
        engine().use { engine ->
            val request = PlayerRequest(
                projectJson = text("host-audio-export-project.json"),
                assets = audioAssets,
                frames = emptyMap(),
                resources = emptyMap(),
            )
            Player(engine, request).use { player ->
                Alpha2Android.attach(player, reader.surface, 64u, 48u)
                // A GPU that refuses the window (GL-only emulator images) skips, as the Rust
                // preview tests do; any other failure fails.
                val until = System.currentTimeMillis() + 10_000
                while (player.framesPresented() == 0uL && player.lastError() == null &&
                    System.currentTimeMillis() < until) {
                    Thread.sleep(5)
                }
                val refused = player.lastError()
                assumeFalse(
                    "skipped: $refused",
                    refused?.startsWith("the GPU cannot present to this window") == true,
                )
                assertNull(refused)
                val (presented, dropped) = player.framesPresented() to player.framesDropped()
                player.play()
                var sounding = false
                val playing = System.currentTimeMillis() + 10_000
                while (System.currentTimeMillis() < playing) {
                    sounding = sounding || player.isSounding()
                    if (sounding && !player.isPlaying()) break
                    Thread.sleep(5)
                }
                assertTrue("the project's audio played", sounding)
                assertTrue(!player.isPlaying())
                // Each of the project's 12 frames is drawn or, on a device too slow for the
                // rate, counted as dropped.
                val drawn = player.framesPresented() - presented
                val skipped = player.framesDropped() - dropped
                assertEquals("$drawn drawn, $skipped dropped", 12uL, drawn + skipped)
                assertNull(player.lastError())
                player.detachWindow()
            }
        }
        reader.close()
        drawing.quitSafely()
    }

    @Test
    fun aPausedSessionSilencesItsPreviewAndPlaysOnWhenResumed() {
        val drawing = HandlerThread("alpha2-test-compositor").apply { start() }
        val reader = ImageReader.newInstance(
            64,
            48,
            PixelFormat.RGBA_8888,
            4,
            HardwareBuffer.USAGE_GPU_COLOR_OUTPUT or HardwareBuffer.USAGE_CPU_READ_OFTEN,
        )
        reader.setOnImageAvailableListener({ it.acquireLatestImage()?.close() }, Handler(drawing.looper))
        // Five seconds, so the preview is still playing when the session pauses.
        val project = JSONObject(text("host-audio-export-project.json"))
        val tracks = project.getJSONObject("timeline").getJSONArray("tracks")
        for (track in 0 until tracks.length()) {
            val clips = tracks.getJSONObject(track).getJSONArray("clips")
            for (clip in 0 until clips.length()) {
                clips.getJSONObject(clip).getJSONObject("timeline_range").put("end", 600_000)
                clips.getJSONObject(clip).getJSONObject("source_range").put("end", 600_000)
            }
        }
        fun waitFor(millis: Long, done: () -> Boolean): Boolean {
            val until = System.currentTimeMillis() + millis
            while (!done() && System.currentTimeMillis() < until) Thread.sleep(5)
            return done()
        }
        engine().use { engine ->
            val request = PlayerRequest(
                projectJson = project.toString(),
                assets = audioAssets,
                frames = emptyMap(),
                resources = emptyMap(),
            )
            Player(engine, request).use { player ->
                Alpha2Android.attach(player, reader.surface, 64u, 48u)
                waitFor(10_000) { player.framesPresented() > 0uL || player.lastError() != null }
                val refused = player.lastError()
                assumeFalse(
                    "skipped: $refused",
                    refused?.startsWith("the GPU cannot present to this window") == true,
                )
                assertNull(refused)
                player.play()
                assertTrue("sounding", waitFor(5_000) { player.isSounding() })
                engine.pause()
                assertTrue("silent while paused", waitFor(2_000) { !player.isSounding() })
                assertTrue(player.isPlaying())
                val held = player.positionTicks()
                Thread.sleep(300)
                assertEquals(held, player.positionTicks())
                engine.resume()
                assertTrue("sounding again", waitFor(5_000) { player.isSounding() })
                assertTrue("moving again", waitFor(5_000) { player.positionTicks() > held })
                assertNull(player.lastError())
                player.pause()
                player.detachWindow()
            }
        }
        reader.close()
        drawing.quitSafely()
    }

    @Test
    fun aDiagnosticListenerReceivesThePreviewsLines() {
        val lines = LinkedBlockingQueue<String>()
        setDiagnosticListener(
            object : DiagnosticListener {
                override fun onDiagnostic(line: String) {
                    lines.add(line)
                }
            },
        )
        try {
            engine().use { engine ->
                // The audio source has no file, so the preview opens no audio and says so.
                val request = PlayerRequest(
                    projectJson = text("host-audio-export-project.json"),
                    assets = mapOf("image-source" to asset("cross_topology_parity.png")),
                    frames = emptyMap(),
                    resources = emptyMap(),
                )
                Player(engine, request).use { player ->
                    player.play()
                    val deadline = System.currentTimeMillis() + 20_000
                    var found = false
                    while (!found && System.currentTimeMillis() < deadline) {
                        val line = lines.poll(100, TimeUnit.MILLISECONDS) ?: continue
                        found = line.contains("alpha2 preview: the preview plays without sound: audio source audio-source has no asset path")
                    }
                    assertTrue("lines: $lines", found)
                }
            }
        } finally {
            setDiagnosticListener(null)
        }
    }

    @Test
    fun thePlayersEventsFlowReportsPlayingAndPaused(): Unit = runBlocking {
        engine().use { engine ->
            val request = PlayerRequest(
                projectJson = text("host-audio-export-project.json"),
                assets = audioAssets,
                frames = emptyMap(),
                resources = emptyMap(),
            )
            Player(engine, request).use { player ->
                val events = async { player.events().takeWhile { it !is PlayerEvent.Paused }.toList() }
                yield()
                player.setAudioLevels(true)
                player.setPreviewScale(1.0f)
                player.play()
                player.pause()
                val seen = withTimeout(20_000) { events.await() }
                assertTrue("$seen", seen.firstOrNull() is PlayerEvent.Playing)
            }
        }
    }

    private suspend fun pausedWithin(heard: Channel<PlayerEvent>, millis: Long) =
        withTimeoutOrNull(millis) {
            while (heard.receive() !is PlayerEvent.Paused) {}
            true
        } == true

    private suspend fun listening(player: Player, heard: Channel<PlayerEvent>) {
        repeat(40) {
            player.play()
            player.pause()
            if (pausedWithin(heard, 250)) return
        }
        fail("the flow heard no event")
    }

    @Test
    fun endingAnOlderEventsFlowKeepsTheNewerOneListening(): Unit = runBlocking {
        engine().use { engine ->
            val request = PlayerRequest(
                projectJson = text("host-audio-export-project.json"),
                assets = audioAssets,
                frames = emptyMap(),
                resources = emptyMap(),
            )
            Player(engine, request).use { player ->
                val olderHeard = Channel<PlayerEvent>(Channel.UNLIMITED)
                val older = launch { player.events().collect { olderHeard.send(it) } }
                listening(player, olderHeard)
                val newerHeard = Channel<PlayerEvent>(Channel.UNLIMITED)
                val newer = launch { player.events().collect { newerHeard.send(it) } }
                listening(player, newerHeard)
                older.cancelAndJoin()
                player.play()
                player.pause()
                val heard = pausedWithin(newerHeard, 5_000)
                newer.cancelAndJoin()
                assertTrue("the newer flow heard nothing after the older one ended", heard)
            }
        }
    }

    private fun wav(name: String, rate: Int, frames: Int, left: Short = 0, right: Short = 0): File {
        val file = File(instrumentation.targetContext.cacheDir, name)
        val bytes = frames * 4
        val header = ByteBuffer.allocate(44).order(ByteOrder.LITTLE_ENDIAN)
        header.put("RIFF".toByteArray()).putInt(36 + bytes).put("WAVEfmt ".toByteArray())
        header.putInt(16).putShort(1).putShort(2).putInt(rate).putInt(rate * 4).putShort(4).putShort(16)
        header.put("data".toByteArray()).putInt(bytes)
        RandomAccessFile(file, "rw").use { output ->
            output.setLength(0)
            output.write(header.array())
            if (left != 0.toShort() || right != 0.toShort()) {
                val samples = ByteBuffer.allocate(bytes).order(ByteOrder.LITTLE_ENDIAN)
                repeat(frames) { samples.putShort(left).putShort(right) }
                output.write(samples.array())
            }
            output.setLength(44L + bytes)
        }
        return file
    }

    private fun FloatBuffer.values() = List(remaining()) { get(it) }

    @Test
    fun samplesAndWaveformsReadAsFloats(): Unit = runBlocking {
        val file = wav("levels.wav", 8_000, 1_000, left = 16_384, right = -8_192)
        engine().use { engine ->
            engine.waveform(WaveformRequest(file.path, null, 500u, 1u)).use { handle ->
                val level = handle.outcome().levels.single()
                assertEquals(2, level.channels.size)
                assertEquals(listOf(0.5f, 0.5f, 0.5f, 0.5f, 0.5f, 0.5f), level.channel(0).values())
                assertEquals(listOf(-0.25f, -0.25f, 0.25f, -0.25f, -0.25f, 0.25f), level.channel(1).values())
            }
        }
        val samples = ByteBuffer.allocate(16).order(ByteOrder.LITTLE_ENDIAN)
        listOf(0.5f, -1f, 0.25f, 3f).forEach { samples.putFloat(it) }
        val block = ExtractAudioBlock(0L, 0L, 2u, 48_000u, 2u, samples.array())
        assertEquals(listOf(0.5f, -1f), block.channel(0).values())
        assertEquals(listOf(0.25f, 3f), block.channel(1).values())
        assertThrows(IndexOutOfBoundsException::class.java) { block.channel(2) }
        file.delete()
    }

    @Test
    fun aLongWaveformTakesLittleJavaHeap(): Unit = runBlocking {
        val file = wav("an-hour.wav", 8_000, 3_600 * 8_000)
        fun used(): Long {
            repeat(3) {
                Runtime.getRuntime().gc()
                Thread.sleep(100)
            }
            return Runtime.getRuntime().run { totalMemory() - freeMemory() }
        }
        engine().use { engine ->
            engine.waveform(WaveformRequest(file.path, null, 43u, 8u)).use { handle ->
                while (!handle.isFinished()) Thread.sleep(20)
                val before = used()
                val waveform = handle.outcome()
                val held = used() - before
                val values = waveform.levels.sumOf { level -> level.channels.sumOf { it.size / 4 } }
                assertEquals(5_358_084, values)
                assertTrue("$held bytes for $values values", held <= 25_000_000)
            }
        }
        file.delete()
    }

    private fun longRequest(seconds: Int, sound: Boolean): PlayerRequest {
        val project = JSONObject(text("host-audio-export-project.json"))
        val tracks = project.getJSONObject("timeline").getJSONArray("tracks")
        if (!sound) {
            tracks.remove(1)
            project.getJSONArray("sources").remove(1)
        }
        for (track in 0 until tracks.length()) {
            val clip = tracks.getJSONObject(track).getJSONArray("clips").getJSONObject(0)
            clip.getJSONObject("timeline_range").put("end", seconds * 120_000)
            clip.getJSONObject("source_range").put("end", seconds * 120_000)
        }
        return PlayerRequest(
            projectJson = project.toString(),
            assets = if (sound) audioAssets else audioAssets.filterKeys { it == "image-source" },
            frames = emptyMap(),
            resources = emptyMap(),
        )
    }

    private fun onSurface(request: PlayerRequest, test: (Player) -> Unit) {
        val drawing = HandlerThread("alpha2-test-compositor").apply { start() }
        val reader = ImageReader.newInstance(
            64,
            48,
            PixelFormat.RGBA_8888,
            4,
            HardwareBuffer.USAGE_GPU_COLOR_OUTPUT or HardwareBuffer.USAGE_CPU_READ_OFTEN,
        )
        reader.setOnImageAvailableListener({ it.acquireLatestImage()?.close() }, Handler(drawing.looper))
        try {
            engine().use { engine ->
                Player(engine, request).use { player ->
                    Alpha2Android.attach(player, reader.surface, 64u, 48u)
                    val until = System.currentTimeMillis() + 10_000
                    while (player.framesPresented() == 0uL && player.lastError() == null &&
                        System.currentTimeMillis() < until) {
                        Thread.sleep(5)
                    }
                    val refused = player.lastError()
                    assumeFalse(
                        "skipped: $refused",
                        refused?.startsWith("the GPU cannot present to this window") == true,
                    )
                    assertNull(refused)
                    test(player)
                    player.detachWindow()
                }
            }
        } finally {
            reader.close()
            drawing.quitSafely()
        }
    }

    private fun toPolicyMix(audio: AudioManager): () -> Unit {
        fun type(name: String) = Class.forName("android.media.audiopolicy.$name")
        val media = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build()
        val rules = type("AudioMixingRule\$Builder").getConstructor().newInstance()
        val matchUsage = 1
        rules.javaClass.getMethod("addRule", AudioAttributes::class.java, Int::class.java)
            .invoke(rules, media, matchUsage)
        val rule = rules.javaClass.getMethod("build").invoke(rules)
        val mixes = type("AudioMix\$Builder").getConstructor(type("AudioMixingRule")).newInstance(rule)
        val format = AudioFormat.Builder().setSampleRate(48_000).setEncoding(AudioFormat.ENCODING_PCM_16BIT)
            .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO).build()
        mixes.javaClass.getMethod("setFormat", AudioFormat::class.java).invoke(mixes, format)
        val loopBack = 2
        mixes.javaClass.getMethod("setRouteFlags", Int::class.java).invoke(mixes, loopBack)
        val mix = mixes.javaClass.getMethod("build").invoke(mixes)
        val policies = type("AudioPolicy\$Builder").getConstructor(android.content.Context::class.java)
            .newInstance(instrumentation.targetContext)
        policies.javaClass.getMethod("addMix", type("AudioMix")).invoke(policies, mix)
        val policy = policies.javaClass.getMethod("build").invoke(policies)
        val manager = AudioManager::class.java
        val refused = manager.getMethod("registerAudioPolicy", type("AudioPolicy")).invoke(audio, policy)
        assumeTrue("skipped: the audio policy is refused ($refused)", refused == 0)
        // The system opens the mix's output only while something records it.
        val sink = policy.javaClass.getMethod("createAudioRecordSink", type("AudioMix")).invoke(policy, mix)
            as? AudioRecord
        assumeTrue("skipped: the policy's mix has no sink", sink?.state == AudioRecord.STATE_INITIALIZED)
        sink?.startRecording()
        return {
            sink?.stop()
            sink?.release()
            manager.getMethod("unregisterAudioPolicy", type("AudioPolicy")).invoke(audio, policy)
        }
    }

    @Test
    fun aPlayAtAnotherRateAfterASoundingOneStaysSilent() {
        onSurface(longRequest(60, sound = true)) { player ->
            player.play()
            Thread.sleep(1500)
            assumeTrue("skipped: no sound plays here", player.isSounding())
            for (rate in listOf(2.0, -1.0)) {
                player.playWith(PlayOptions(startTicks = 1_200_000, rate = rate))
                Thread.sleep(1500)
                assertTrue("plays at $rate", player.isPlaying())
                assertFalse("silent at $rate", player.isSounding())
                assertNull(player.lastError())
            }
        }
    }

    @Test
    fun aPlayAfterTheSoundMovedToAnotherOutputWhilePausedSounds() {
        val audio = instrumentation.targetContext.getSystemService(AudioManager::class.java)
        val automation = instrumentation.uiAutomation
        automation.adoptShellPermissionIdentity(
            "android.permission.MODIFY_AUDIO_ROUTING",
            "android.permission.CAPTURE_AUDIO_OUTPUT",
            "android.permission.RECORD_AUDIO",
        )
        var moveBack = {}
        try {
            onSurface(longRequest(60, sound = true)) { player ->
                fun sounds(): Boolean {
                    player.play()
                    Thread.sleep(1500)
                    return player.isSounding().also {
                        player.pause()
                        Thread.sleep(500)
                    }
                }
                assumeTrue("skipped: no sound plays here", sounds())
                moveBack = try {
                    toPolicyMix(audio)
                } catch (refused: ReflectiveOperationException) {
                    assumeTrue("skipped: the system refuses its own API: ${refused.cause ?: refused}", false)
                    throw refused
                }
                Thread.sleep(1000)
                assertTrue("the play after the move", sounds())
                assertTrue("the play after that", sounds())
            }
        } finally {
            moveBack()
            automation.dropShellPermissionIdentity()
        }
    }

    @Test
    fun aPlayShowsItsFirstFrameUntilItsSoundIsHeard() = onSurface(longRequest(60, sound = true)) { player ->
        var asked = System.nanoTime()
        player.play()
        val until = System.currentTimeMillis() + 5_000
        var silentAt: Long
        do {
            silentAt = asked
            Thread.sleep(1)
            asked = System.nanoTime()
        } while (!player.isSounding() && System.currentTimeMillis() < until)
        assumeTrue("skipped: no sound plays here", player.isSounding())
        while (player.positionTicks() == 0L && System.currentTimeMillis() < until) Thread.sleep(1)
        val millis = (System.nanoTime() - silentAt) / 1_000_000
        assertTrue("the first frame stayed for $millis ms", millis in 20..400)
        assertThrows(Alpha2Exception.InvalidInput::class.java) { player.setAudioOffset(2_001) }
        player.setAudioOffset(-2_000)
        player.pause()
    }

    @Test
    fun aSlowCollectorOfTheEventsFlowGetsTheLatestFrame() = onSurface(longRequest(20, sound = false)) { player ->
        val behindTicks = AtomicLong(Long.MAX_VALUE)
        val paused = CountDownLatch(1)
        runBlocking {
            val collector = launch(Dispatchers.Default) {
                player.events().collect { event ->
                    if (event is PlayerEvent.Frame) behindTicks.set(player.positionTicks() - event.positionTicks)
                    if (event is PlayerEvent.Paused) paused.countDown()
                    delay(50)
                }
            }
            delay(200)
            player.play()
            delay(10_000)
            player.pause()
            val asked = System.nanoTime()
            assertTrue("no Paused event in 60 s", paused.await(60, TimeUnit.SECONDS))
            val late = (System.nanoTime() - asked) / 1_000_000
            collector.cancelAndJoin()
            val behind = behindTicks.get() / 120
            assertTrue("$behind ms behind, Paused after $late ms", behind <= 200 && late <= 500)
        }
    }
}
