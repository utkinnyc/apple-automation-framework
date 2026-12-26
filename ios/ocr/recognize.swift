import Foundation
import ImageIO
import Vision

// Input stays local. Never include recognized text in diagnostics.
let data = FileHandle.standardInput.readDataToEndOfFile()
guard let source = CGImageSourceCreateWithData(data as CFData, nil),
      CGImageSourceGetCount(source) == 1,
      CGImageSourceGetStatus(source) == .statusComplete,
      let image = CGImageSourceCreateImageAtIndex(source, 0, nil),
      image.width > 1, image.height > 1
else { exit(1) }

struct Line: Encodable {
    let text: String
    let confidence: Float
    let centerX: CGFloat
    let centerY: CGFloat
}

struct Recognition: Encodable {
    let width: Int
    let height: Int
    let lines: [Line]
}

let request = VNRecognizeTextRequest()
request.recognitionLevel = .accurate
request.usesLanguageCorrection = false
do {
    try VNImageRequestHandler(cgImage: image).perform([request])
    let lines = (request.results ?? []).compactMap { observation -> Line? in
        guard let candidate = observation.topCandidates(1).first else { return nil }
        return Line(text: candidate.string, confidence: candidate.confidence,
                    centerX: observation.boundingBox.midX,
                    centerY: 1 - observation.boundingBox.midY)
    }
    let result = Recognition(width: image.width, height: image.height, lines: lines)
    FileHandle.standardOutput.write(try JSONEncoder().encode(result))
} catch {
    exit(1)
}
