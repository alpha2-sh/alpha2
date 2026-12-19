package sh.alpha2

import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.buffer
import kotlinx.coroutines.flow.callbackFlow

/**
 * The player's events in order, as [Player.setListener] delivers them. Collecting replaces any
 * listener set before and completes that listener's flow; when the collection ends, its own
 * listener is cleared, and the flow completes when the player ends.
 */
fun Player.events(): Flow<PlayerEvent> =
    callbackFlow {
        val token =
            setListener(
                object : PlayerListener {
                    override fun onEvent(event: PlayerEvent) {
                        trySend(event)
                    }

                    override fun onEnd() {
                        close()
                    }
                },
            )
        awaitClose { clearListener(token) }
    }.buffer(Channel.UNLIMITED)
