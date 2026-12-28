package sh.alpha2

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow

/**
 * The player's events in order, as [Player.eventReader] reads them: a slow collector gets the
 * latest frame, levels and failure, and every other event. Collecting replaces any listener set
 * before and completes the flow collected before; the flow completes when the player ends.
 */
fun Player.events(): Flow<PlayerEvent> =
    flow {
        eventReader().use { reader ->
            while (true) emit(reader.next() ?: break)
        }
    }
