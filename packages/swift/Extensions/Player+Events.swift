extension Player {
    /// The player's events in order, as `eventReader()` reads them: a slow loop gets the latest
    /// frame, levels and failure, and every other event. Making the stream replaces any listener
    /// set before and finishes the stream made before; it finishes when the player ends.
    public func events() -> AsyncStream<PlayerEvent> {
        let reader = eventReader()
        return AsyncStream(unfolding: { await reader.next() }, onCancel: { reader.end() })
    }
}
