extension Player {
    /// The player's events in order, as `setListener(listener:)` delivers them. Making the
    /// stream replaces any listener set before; ending it clears the player's listener.
    public func events() -> AsyncStream<PlayerEvent> {
        AsyncStream { continuation in
            setListener(listener: StreamListener(continuation))
            continuation.onTermination = { [weak self] _ in
                self?.setListener(listener: nil)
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
}
