import Foundation

extension WaveformLevel {
    /// The buckets of channel `index` in time order, each its `min`, `max` and `rms`. The level
    /// must have that channel.
    public func channel(_ index: Int) -> [Float] {
        floats(channels[index])
    }
}

extension ExtractAudioBlock {
    /// The samples of channel `index` in time order. The block must have that channel.
    public func channel(_ index: Int) -> [Float] {
        precondition(index >= 0 && index < Int(channels), "the block has no channel \(index)")
        let size = Int(frames) * MemoryLayout<Float>.stride
        return floats(samples.dropFirst(index * size).prefix(size))
    }
}

private func floats(_ bytes: Data) -> [Float] {
    [Float](unsafeUninitializedCapacity: bytes.count / MemoryLayout<Float>.stride) { floats, count in
        let target = UnsafeMutableRawBufferPointer(floats)
        bytes.withUnsafeBytes { target.copyMemory(from: UnsafeRawBufferPointer(rebasing: $0.prefix(target.count))) }
        count = floats.count
    }
}
