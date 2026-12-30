#if canImport(Alpha2FFI.Plugins)
import CryptoKit
import Foundation
import XCTest

@testable import Alpha2

final class BundledPluginTests: XCTestCase {
    private static let emptySha256 =
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    private static let audioRate: UInt32 = 48_000

    #if targetEnvironment(simulator)
    private static let expectedTarget = "aarch64-apple-ios-sim"
    #else
    private static let expectedTarget = "aarch64-apple-ios"
    #endif

    private func engine() -> Alpha2 {
        Alpha2(config: EngineConfig(renderer: .auto, videoDecode: .auto, videoFrames: .auto))
    }

    private func fixture(_ name: String) throws -> URL {
        try XCTUnwrap(Bundle.module.url(forResource: name, withExtension: nil, subdirectory: "Fixtures"))
    }

    private func loadBundledPlugin(_ name: String) throws -> (Plugin, String) {
        let url = try XCTUnwrap(
            Bundle.module.url(
                forResource: "manifest",
                withExtension: "json",
                subdirectory: "Fixtures/plugins/\(name)"
            )
        )
        let bytes = try Data(contentsOf: url)
        let sha256 = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
        let plugin = try Plugin.loadBundled(
            manifestPath: url.path,
            sha256: sha256,
            nativeDir: nil,
            supplied: [:]
        )
        return (plugin, sha256)
    }

    private func writeClickWav(to url: URL, seconds: Int) throws {
        let rate = Self.audioRate
        let total = seconds * Int(rate)
        var samples = [Int16](repeating: 0, count: total)
        let step = Int(rate) / 2
        var state: UInt32 = 0x2545_f491
        var start = 0
        while start + 960 <= total {
            for offset in 0..<960 {
                state = state &* 1_664_525 &+ 1_013_904_223
                let noise = Int64(state >> 16) - 32_768
                let value = noise * 20_000 / 32_768 * Int64(960 - offset) / 960
                samples[start + offset] = Int16(value)
            }
            start += step
        }
        let dataBytes = UInt32(samples.count * 2)
        var wav = Data(capacity: 44 + Int(dataBytes))
        func appendLE<T: FixedWidthInteger>(_ v: T) {
            var le = v.littleEndian
            withUnsafeBytes(of: &le) { wav.append(contentsOf: $0) }
        }
        wav.append(contentsOf: "RIFF".utf8)
        appendLE(UInt32(36) + dataBytes)
        wav.append(contentsOf: "WAVEfmt ".utf8)
        appendLE(UInt32(16))
        appendLE(UInt16(1))
        appendLE(UInt16(1))
        appendLE(rate)
        appendLE(rate * 2)
        appendLE(UInt16(2))
        appendLE(UInt16(16))
        wav.append(contentsOf: "data".utf8)
        appendLE(dataBytes)
        for sample in samples {
            appendLE(sample)
        }
        try wav.write(to: url)
    }

    private final class ProgressRecorder: RunProgress, @unchecked Sendable {
        private let lock = NSLock()
        private var events: [RunProgressEvent] = []

        func onProgress(event: RunProgressEvent) throws {
            lock.lock()
            events.append(event)
            lock.unlock()
        }

        func snapshot() -> [RunProgressEvent] {
            lock.lock()
            defer { lock.unlock() }
            return events
        }
    }

    func testBundledExtractorRunsViaStaticlib() async throws {
        let (plugin, sha256) = try loadBundledPlugin("beats")
        XCTAssertEqual(plugin.id(), "alpha2.beats")
        XCTAssertEqual(plugin.kind(), "extractor")
        XCTAssertEqual(
            plugin.selectedArtifact(),
            SelectedArtifact(target: Self.expectedTarget, kind: "staticlib")
        )

        let wavURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("alpha2-beats-\(UUID().uuidString).wav")
        defer { try? FileManager.default.removeItem(at: wavURL) }
        try writeClickWav(to: wavURL, seconds: 2)

        let endTicks = 240_000
        let projectJson = """
        {
          "id": "swift-beats",
          "name": "Swift Beats",
          "schema_version": 1,
          "settings": {
            "frame_rate": { "num": 30, "den": 1 },
            "width": 320,
            "height": 180,
            "sample_rate": \(Self.audioRate)
          },
          "sources": [{ "id": "a", "kind": "audio", "locator": "clicks.wav" }],
          "timeline": {
            "tracks": [{
              "id": "t",
              "kind": "audio",
              "name": "Audio",
              "clips": [{
                "id": "c",
                "source_id": "a",
                "timeline_range": { "start": 0, "end": \(endTicks) },
                "source_range": { "start": 0, "end": \(endTicks) }
              }]
            }]
          }
        }
        """
        let requestJson = """
        {
          "version": 1,
          "extractor": "alpha2.beats",
          "input": { "from": "timeline", "range": { "start": 0, "end": \(endTicks) } },
          "outputs": { "beats": "beats", "onsets": "onsets", "envelope": "envelope" },
          "params": {}
        }
        """

        let progress = ProgressRecorder()
        let handle = try engine().extractPlugin(
            request: ExtractRequest(
                projectJson: projectJson,
                requestJson: requestJson,
                assets: ["a": wavURL.path],
                madeFromJson: nil
            ),
            plugin: plugin,
            progress: progress
        )
        let setsJson = try await handle.outcome()
        let events = progress.snapshot()
        XCTAssertEqual(events.first?.stage, "begin")
        XCTAssertEqual(events.last?.stage, "end")
        XCTAssertEqual(events.last?.covered, events.last?.span)
        let sets = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(setsJson.utf8)) as? [[String: Any]]
        )
        XCTAssertEqual(sets.count, 3)
        for set in sets {
            let madeBy = try XCTUnwrap(set["made_by"] as? [String: Any])
            let madeByPlugin = try XCTUnwrap(madeBy["plugin"] as? [String: Any])
            XCTAssertEqual(madeByPlugin["manifest_sha256"] as? String, sha256)
            XCTAssertEqual(madeByPlugin["artifact_sha256"] as? String, Self.emptySha256)
        }
    }

    func testBundledMatteProcessorWritesH264MatteMp4ViaStaticlib() async throws {
        let (plugin, sha256) = try loadBundledPlugin("matte")
        XCTAssertEqual(plugin.id(), "alpha2.matte")
        XCTAssertEqual(plugin.kind(), "processor")
        XCTAssertEqual(
            plugin.selectedArtifact(),
            SelectedArtifact(target: Self.expectedTarget, kind: "staticlib")
        )

        let imageURL = try fixture("cross_topology_parity.png")
        let outputURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("alpha2-matte-\(UUID().uuidString).mp4")
        defer { try? FileManager.default.removeItem(at: outputURL) }

        let endTicks = 15_000
        let projectJson = """
        {
          "id": "swift-matte",
          "name": "Swift Matte",
          "schema_version": 1,
          "settings": {
            "frame_rate": { "num": 24, "den": 1 },
            "width": 160,
            "height": 120,
            "sample_rate": 48000
          },
          "sources": [{ "id": "img", "kind": "image", "locator": "image.png" }],
          "timeline": {
            "tracks": [{
              "id": "v",
              "kind": "video",
              "name": "Video",
              "clips": [{
                "id": "c",
                "source_id": "img",
                "timeline_range": { "start": 0, "end": \(endTicks) },
                "source_range": { "start": 0, "end": \(endTicks) }
              }]
            }]
          }
        }
        """
        let requestJson = """
        {
          "input": { "from": "timeline", "range": { "start": 0, "end": \(endTicks) } },
          "params": { "quality": "fast" }
        }
        """

        let recorder = ProgressRecorder()
        let handle = try engine().processPlugin(
            request: ProcessRequest(
                projectJson: projectJson,
                requestJson: requestJson,
                assets: ["img": imageURL.path],
                outputs: ["matte": outputURL.path],
                overwrite: true
            ),
            plugin: plugin,
            progress: recorder
        )
        let resultJson = try await handle.outcome()
        let result = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(resultJson.utf8)) as? [String: Any]
        )
        let madeBy = try XCTUnwrap(result["madeBy"] as? [String: Any])
        XCTAssertEqual(madeBy["processor"] as? String, "alpha2.matte")
        let madeByPlugin = try XCTUnwrap(madeBy["plugin"] as? [String: Any])
        XCTAssertEqual(madeByPlugin["manifest_sha256"] as? String, sha256)
        XCTAssertEqual(madeByPlugin["artifact_sha256"] as? String, Self.emptySha256)

        let outputs = try XCTUnwrap(result["outputs"] as? [String: Any])
        let matte = try XCTUnwrap(outputs["matte"] as? [String: Any])
        XCTAssertEqual(matte["kind"] as? String, "video_matte")
        XCTAssertEqual(matte["codec"] as? String, "h264")
        let frames = try XCTUnwrap(matte["frames"] as? Int)
        let width = try XCTUnwrap(matte["width"] as? Int)
        let height = try XCTUnwrap(matte["height"] as? Int)
        XCTAssertGreaterThan(frames, 0)
        XCTAssertGreaterThan(width, 0)
        XCTAssertGreaterThan(height, 0)
        XCTAssertEqual(width % 2, 0)
        XCTAssertEqual(height % 2, 0)

        let mp4 = try Data(contentsOf: outputURL)
        XCTAssertGreaterThan(mp4.count, 16)
        XCTAssertEqual(String(decoding: mp4[4..<8], as: UTF8.self), "ftyp")
        XCTAssertFalse(recorder.snapshot().isEmpty)

        let refuseHandle = try engine().processPlugin(
            request: ProcessRequest(
                projectJson: projectJson,
                requestJson: requestJson,
                assets: ["img": imageURL.path],
                outputs: ["matte": outputURL.path],
                overwrite: false
            ),
            plugin: plugin,
            progress: nil
        )
        do {
            _ = try await refuseHandle.outcome()
            XCTFail("expected overwrite: false to refuse an existing output")
        } catch Alpha2Error.Failed(let code, _, _) {
            XCTAssertEqual(code, "IO_ERROR")
        }
    }
}
#endif
