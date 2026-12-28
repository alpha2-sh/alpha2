package sh.alpha2

import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.FloatBuffer

/**
 * The buckets of channel [index] in time order, each its `min`, `max` and `rms`. The buffer reads
 * [WaveformLevel.channels] in place.
 *
 * @throws IndexOutOfBoundsException when the level has no such channel.
 */
fun WaveformLevel.channel(index: Int): FloatBuffer = floats(ByteBuffer.wrap(channels[index]))

/**
 * The samples of channel [index] in time order. The buffer reads [ExtractAudioBlock.samples] in
 * place.
 *
 * @throws IndexOutOfBoundsException when the block has no such channel.
 */
fun ExtractAudioBlock.channel(index: Int): FloatBuffer {
    val size = frames.toInt() * Float.SIZE_BYTES
    return floats(ByteBuffer.wrap(samples, index * size, size))
}

private fun floats(bytes: ByteBuffer): FloatBuffer = bytes.order(ByteOrder.LITTLE_ENDIAN).asFloatBuffer()
