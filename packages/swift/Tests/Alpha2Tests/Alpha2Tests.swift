import Foundation
import QuartzCore
import XCTest

@testable import Alpha2

/// The library through its Swift API, on the renderer the session picks.
final class Alpha2Tests: XCTestCase {
    private func fixture(_ name: String) throws -> URL {
        try XCTUnwrap(Bundle.module.url(forResource: name, withExtension: nil, subdirectory: "Fixtures"))
    }

    private func engine() -> Alpha2 {
        Alpha2(config: EngineConfig(renderer: .auto, videoDecode: .auto, videoFrames: .auto))
    }

    func testCapabilitiesNameTheApplePlatform() throws {
        let report = try JSONSerialization.jsonObject(with: Data(engine().capabilities().utf8)) as? [String: Any]
        let media = try XCTUnwrap(report?["media"] as? [String: Any])
        XCTAssertEqual(media["platform"] as? String, "ios")
    }

    func testAProjectThatDoesNotLoadIsRefusedWithItsProblems() {
        XCTAssertThrowsError(try engine().stills(request: StillsRequest(
            projectJson: "{}", assets: [:], frames: [:], resources: [:],
            stills: [StillEntry(timeTicks: 0, outputPath: NSTemporaryDirectory() + "x.png")],
            alpha: false, overwrite: true
        ))) { error in
            guard case Alpha2Error.InvalidInput = error else { return XCTFail("\(error)") }
        }
    }

    func testEachSurfaceCaseIsAnsweredWithTheEnginesReport() throws {
        let data = try Data(contentsOf: fixture("diagnose-surface-cases.json"))
        let cases = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [[String: Any]])
        XCTAssertFalse(cases.isEmpty)
        for entry in cases {
            let name = try XCTUnwrap(entry["name"] as? String)
            let text = try XCTUnwrap(entry["text"] as? String)
            let options = String(decoding: try JSONSerialization.data(withJSONObject: entry["options"] ?? [:]), as: UTF8.self)
            let answer: String
            switch entry["document"] as? String {
            case "project": answer = try diagnoseProject(projectJson: text, optionsJson: options)
            case "spec": answer = try diagnoseSpec(specJson: text, optionsJson: options, fonts: [])
            case "template": answer = try diagnoseTemplate(templateJson: text, optionsJson: options)
            default: continue
            }
            let report = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(answer.utf8)) as? NSDictionary)
            XCTAssertEqual(report, try XCTUnwrap(entry["report"] as? NSDictionary), name)
        }
        XCTAssertTrue(validateProject(projectJson: try String(contentsOf: fixture("host-parity-project.json"), encoding: .utf8)).isEmpty)
        XCTAssertTrue(validateProject(projectJson: "{}").allSatisfy { $0.hasPrefix("project") })
    }

    func testAnEffectTimePastWhatTicksHoldIsAnswered() {
        let delay = #"{"type":"delay","time_ms":1e18,"feedback":{"mode":"constant","value":0.4},"mix":{"mode":"constant","value":0.25}}"#
        let settings = #"{"width":64,"height":36,"frame_rate":{"num":30,"den":1},"sample_rate":48000}"#
        let project = #"{"schema_version":1,"id":"p","name":"P","settings":\#(settings),"sources":[],"timeline":{"tracks":[]},"audio":{"effects":[\#(delay),\#(delay)]}}"#
        XCTAssertFalse(validateProject(projectJson: project).isEmpty)
    }

    private final class ThrowingProgress: ExportProgress {
        func onProgress(event: ExportProgressEvent) throws {
            throw ProgressFailure.Failed(reason: "the app broke")
        }
    }

    func testAThrowingProgressCallbackFailsTheExportAndLeavesNoFile() async throws {
        let project = try String(contentsOf: fixture("host-parity-project.json"), encoding: .utf8)
        let output = NSTemporaryDirectory() + "alpha2-throwing-progress.mp4"
        try? FileManager.default.removeItem(atPath: output)
        let handle = try engine().export(request: ExportRequest(
            projectJson: project,
            assets: ["image-source": try fixture("cross_topology_parity.png").path],
            frames: [:], resources: [:], outputPath: output, overwrite: true,
            container: nil, videoCodec: nil, audioCodec: nil, includeAudio: false,
            startTicks: nil, endTicks: nil
        ), progress: ThrowingProgress())
        let settled = expectation(description: "the outcome settles")
        Task {
            do {
                _ = try await handle.outcome()
                XCTFail("the export finished")
            } catch Alpha2Error.Failed(let code, let reason, _) {
                XCTAssertEqual(code, "PROGRESS_CALLBACK_FAILED")
                XCTAssertTrue(reason.contains("the app broke"), reason)
            } catch {
                XCTFail("\(error)")
            }
            settled.fulfill()
        }
        await fulfillment(of: [settled], timeout: 60)
        XCTAssertFalse(FileManager.default.fileExists(atPath: output))
    }

    func testStillsArePngFiles() throws {
        let project = try String(contentsOf: fixture("host-parity-project.json"), encoding: .utf8)
        let output = NSTemporaryDirectory() + "alpha2-still.png"
        let result = try engine().stills(request: StillsRequest(
            projectJson: project,
            assets: ["image-source": try fixture("cross_topology_parity.png").path],
            frames: [:], resources: [:],
            stills: [StillEntry(timeTicks: 0, outputPath: output)],
            alpha: false, overwrite: true
        ))
        XCTAssertTrue(result.contains("\"width\":64"), result)
        XCTAssertTrue(FileManager.default.fileExists(atPath: output))
    }

    private final class Lines: DiagnosticListener {
        private let lock = NSLock()
        private var lines: [String] = []

        func onDiagnostic(line: String) throws {
            lock.lock()
            lines.append(line)
            lock.unlock()
        }

        func contains(_ text: String) -> Bool {
            lock.lock()
            defer { lock.unlock() }
            return lines.contains { $0.contains(text) }
        }
    }

    func testADiagnosticListenerReceivesThePreviewsLines() throws {
        let lines = Lines()
        setDiagnosticListener(listener: lines)
        defer { setDiagnosticListener(listener: nil) }
        // The audio source has no file, so the preview opens no audio and says so.
        let player = try Player(engine: engine(), request: PlayerRequest(
            projectJson: try String(contentsOf: fixture("host-audio-export-project.json"), encoding: .utf8),
            assets: ["image-source": try fixture("cross_topology_parity.png").path],
            frames: [:], resources: [:]
        ))
        player.play()
        let expected = "alpha2 preview: the preview plays without sound: audio source audio-source has no asset path"
        let deadline = Date().addingTimeInterval(20)
        while !lines.contains(expected), Date() < deadline {
            Thread.sleep(forTimeInterval: 0.05)
        }
        player.end()
        XCTAssertTrue(lines.contains(expected))
    }

    func testAPlayerTakesAProjectInParts() throws {
        let complete = try Data(contentsOf: fixture("host-parity-project.json"))
        var skeleton = try XCTUnwrap(JSONSerialization.jsonObject(with: complete) as? [String: Any])
        let sources = try XCTUnwrap(skeleton["sources"] as? [Any])
        skeleton["sources"] = [Any]()
        func text(_ json: Any) throws -> String {
            String(decoding: try JSONSerialization.data(withJSONObject: json), as: UTF8.self)
        }
        let parts = try sources.enumerated().map { index, source in
            ProjectPart(key: UInt64(index + 1), json: try text(source))
        }
        let leftOut = try text(sources.indices.map { index -> [String: Any] in
            ["place": "/sources", "index": index, "key": index + 1]
        })
        var request = PlayerRequest(
            projectJson: String(decoding: complete, as: UTF8.self),
            assets: ["image-source": try fixture("cross_topology_parity.png").path],
            frames: [:], resources: [:]
        )
        let whole = request
        request.projectJson = try text(skeleton)
        let player = try Player(engine: engine(), request: whole)
        let layers = try player.layersAt(ticks: 0)
        XCTAssertThrowsError(try player.updateParts(request: request, leftOut: leftOut, parts: []))
        try player.updateParts(request: request, leftOut: leftOut, parts: parts)
        XCTAssertEqual(try player.layersAt(ticks: 0), layers)
        try player.updateParts(request: request, leftOut: leftOut, parts: [])
        XCTAssertEqual(try player.layersAt(ticks: 0), layers)
        try player.update(request: whole)
        XCTAssertThrowsError(try player.updateParts(request: request, leftOut: leftOut, parts: []))
        player.end()
    }

    func testThePlayersEventsStreamReportsPlayingAndPaused() async throws {
        let player = try Player(engine: engine(), request: PlayerRequest(
            projectJson: try String(contentsOf: fixture("host-parity-project.json"), encoding: .utf8),
            assets: ["image-source": try fixture("cross_topology_parity.png").path],
            frames: [:], resources: [:]
        ))
        let events = player.events()
        player.setAudioLevels(enabled: true)
        try player.setPreviewScale(scale: 1.0)
        player.play()
        player.pause()
        var seen: [PlayerEvent] = []
        for await event in events {
            seen.append(event)
            if case .paused = event { break }
        }
        player.end()
        guard case .playing = seen.first else { return XCTFail("\(seen)") }
    }

    func testEndingAnOlderEventsStreamKeepsTheNewerOneListening() async throws {
        let player = try Player(engine: engine(), request: PlayerRequest(
            projectJson: try String(contentsOf: fixture("host-parity-project.json"), encoding: .utf8),
            assets: ["image-source": try fixture("cross_topology_parity.png").path],
            frames: [:], resources: [:]
        ))
        let older = player.events()
        let olderTask = Task { for await _ in older {} }
        let newer = player.events()
        olderTask.cancel()
        await olderTask.value
        let heard = Task { () -> Bool in
            for await event in newer {
                if case .paused = event { return true }
            }
            return false
        }
        player.play()
        player.pause()
        let deadline = Task {
            try await Task.sleep(nanoseconds: 5_000_000_000)
            heard.cancel()
        }
        let paused = await heard.value
        deadline.cancel()
        player.end()
        XCTAssertTrue(paused, "the newer stream heard nothing after the older one ended")
    }

    func testSamplesAndWaveformsReadAsFloats() async throws {
        func little<T: FixedWidthInteger>(_ value: T) -> Data {
            withUnsafeBytes(of: value.littleEndian) { Data($0) }
        }
        let frames = 1_000
        let header: [Data] = [
            Data("RIFF".utf8), little(UInt32(36 + frames * 4)), Data("WAVEfmt ".utf8), little(UInt32(16)),
            little(UInt16(1)), little(UInt16(2)), little(UInt32(8_000)), little(UInt32(32_000)),
            little(UInt16(4)), little(UInt16(16)), Data("data".utf8), little(UInt32(frames * 4)),
        ]
        var wav = header.reduce(into: Data()) { $0.append($1) }
        for _ in 0..<frames {
            wav.append(little(Int16(16_384)))
            wav.append(little(Int16(-8_192)))
        }
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("levels.wav")
        try wav.write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let waveform = try await engine().waveform(request: WaveformRequest(
            path: url.path, stream: nil, baseBucket: 500, levels: 1
        )).outcome()
        let level = try XCTUnwrap(waveform.levels.first)
        XCTAssertEqual(level.channels.count, 2)
        XCTAssertEqual(level.channel(0), [0.5, 0.5, 0.5, 0.5, 0.5, 0.5])
        XCTAssertEqual(level.channel(1), [-0.25, -0.25, 0.25, -0.25, -0.25, 0.25])

        let samples: [Float] = [0.5, -1, 0.25, 3]
        let block = ExtractAudioBlock(
            start: 0, startSample: 0, frames: 2, rate: 48_000, channels: 2,
            samples: samples.reduce(into: Data()) { $0.append(little($1.bitPattern)) }
        )
        XCTAssertEqual(block.channel(0), [0.5, -1])
        XCTAssertEqual(block.channel(1), [0.25, 3])
    }

    private actor SlowReader {
        private(set) var behindTicks = Int64.max

        func heard(_ event: PlayerEvent, at position: Int64) {
            if case let .frame(positionTicks, _, _) = event { behindTicks = position - positionTicks }
        }
    }

    func testASlowReaderOfTheEventsStreamGetsTheLatestFrame() async throws {
        let project = """
            {"schema_version": 1, "id": "slow-reader", "name": "Slow reader",
             "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1},
                          "sample_rate": 48000},
             "sources": [{"id": "image-source", "locator": "fixture://picture", "kind": "image"}],
             "timeline": {"tracks": [{"id": "video", "name": "Video", "kind": "video", "clips": [
                {"id": "image-clip", "source_id": "image-source",
                 "timeline_range": {"start": 0, "end": 2400000},
                 "source_range": {"start": 0, "end": 2400000}}]}]}}
            """
        let player = try Player(engine: engine(), request: PlayerRequest(
            projectJson: project,
            assets: ["image-source": try fixture("cross_topology_parity.png").path],
            frames: [:], resources: [:]
        ))
        let layer = CAMetalLayer()
        try player.attach(layer: layer, width: 64, height: 48)
        let attached = Date().addingTimeInterval(10)
        while player.framesPresented() == 0, player.lastError() == nil, Date() < attached {
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        try XCTSkipIf(player.lastError() != nil, player.lastError() ?? "")
        let reader = SlowReader()
        let events = player.events()
        let reading = Task { () -> Bool in
            for await event in events {
                await reader.heard(event, at: player.positionTicks())
                if case .paused = event { return true }
                try? await Task.sleep(nanoseconds: 50_000_000)
            }
            return false
        }
        player.play()
        try await Task.sleep(nanoseconds: 10_000_000_000)
        let behind = await reader.behindTicks / 120
        player.pause()
        let asked = Date()
        let paused = await reading.value
        let late = Int(Date().timeIntervalSince(asked) * 1000)
        player.end()
        XCTAssertTrue(paused)
        XCTAssertTrue(behind <= 200 && late <= 500, "\(behind) ms behind, paused after \(late) ms")
    }
}
