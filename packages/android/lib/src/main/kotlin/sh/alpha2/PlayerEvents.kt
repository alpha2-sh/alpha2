package sh.alpha2

import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.buffer
import kotlinx.coroutines.flow.callbackFlow

/**
 * The player's events in order, as [Player.setListener] delivers them. Collecting replaces any
 * listener set before; when the collection ends, the player's listener is cleared.
 */
fun Player.events(): Flow<PlayerEvent> =
    callbackFlow {
        setListener(
            object : PlayerListener {
                override fun onEvent(event: PlayerEvent) {
                    trySend(event)
                }
            },
        )
        awaitClose { setListener(null) }
    }.buffer(Channel.UNLIMITED)
