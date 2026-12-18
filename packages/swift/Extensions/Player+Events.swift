extension Player {
    /// The player's events in order, as `setListener(listener:)` delivers them. Making the
    /// stream replaces any listener set before and finishes that listener's stream; ending it
    /// clears its own listener only, and the stream finishes when the player ends.
    public func events() -> AsyncStream<PlayerEvent> {
        AsyncStream { continuation in
            let token = setListener(listener: StreamListener(continuation))
            continuation.onTermination = { [weak self] _ in
                self?.clearListener(token: token)
            }
        }
    }
}

private final class StreamListener: PlayerListener, @unchecked Sendable {
    private let continuation: AsyncStream<PlayerEvent>.Continuation

    init(_ continuation: AsyncStream<PlayerEvent>.Continuation) {
        self.continuation = continuation
    }

    func onEvent(event: PlayerEvent) throws {
        continuation.yield(event)
    }

    func onEnd() throws {
        continuation.finish()
    }
}
