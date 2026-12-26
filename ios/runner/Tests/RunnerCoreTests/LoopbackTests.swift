import GRPCCore
import GRPCNIOTransportHTTP2
import XCTest
@testable import RunnerCore

func headers(_ id: String = UUID().uuidString) -> Metadata {
    var metadata = Metadata()
    metadata.addString("Bearer " + token, forKey: "authorization")
    metadata.addString("1", forKey: "x-runner-version")
    metadata.addString(id, forKey: "x-request-id")
    return metadata
}

@MainActor
func withRunner(_ stub: Stub, configuration: Settings = settings, _ test: (Automation_Runner_V1_Runner.Client<HTTP2ClientTransport.Posix>) async throws -> Void) async throws {
    let server = makeServer(Session(stub, settings: configuration), port: 0)
    try await withThrowingDiscardingTaskGroup { group in
        group.addTask { try await server.serve() }
        defer { server.beginGracefulShutdown() }
        let bound = try await server.listeningAddress
        let address = try XCTUnwrap(bound?.ipv4)
        XCTAssertEqual(address.host, "127.0.0.1")
        try await withGRPCClient(transport: .http2NIOPosix(
            target: .ipv4(address: address.host, port: address.port),
            transportSecurity: .plaintext
        )) { grpc in
            try await test(.init(wrapping: grpc))
        }
    }
}

@MainActor
func rejected<T>(_ code: String, uncertain: Bool = false, _ call: () async throws -> T) async throws {
    do {
        _ = try await call()
        XCTFail("Expected rejection")
    } catch let error as RPCError {
        XCTAssertEqual(error.code, uncertain ? .unknown : .failedPrecondition)
        XCTAssertEqual(Array(error.metadata[stringValues: "x-runner-code"]), [code])
        XCTAssertEqual(Array(error.metadata[stringValues: "x-dispatched"]), [uncertain ? "unknown" : "no"])
        XCTAssertFalse(error.metadata.contains { $0.key == "authorization" })
        XCTAssertFalse(error.message.contains("private"))
        XCTAssertFalse(error.message.contains(token))
    }
}

final class LoopbackTests: XCTestCase {
    @MainActor
    func testAuthenticateBeforeDispatchAndRejectAmbiguousMetadata() async throws {
        let stub = Stub()
        try await withRunner(stub) { client in
            for (key, value, code) in [("authorization", "Bearer bad", "UNAUTHORIZED"),
                                       ("x-runner-version", "2", "VERSION"),
                                       ("x-request-id", "bad id", "INVALID_REQUEST"),
                                       ("x-request-id", String(repeating: "a", count: 129), "INVALID_REQUEST")] {
                var metadata = headers()
                metadata.replaceOrAddString(value, forKey: key)
                try await rejected(code) { try await client.open(.init(), metadata: metadata) }
                var duplicate = headers()
                duplicate.addString(value, forKey: key)
                try await rejected(code) { try await client.open(.init(), metadata: duplicate) }
            }
            let close = try await client.close(.with { $0.keepOpen = true }, metadata: headers())
            XCTAssertTrue(close.completed)
        }
        XCTAssertTrue(stub.actions.isEmpty)
    }

    @MainActor
    func testRequestSizeLimit() async throws {
        let stub = Stub()
        try await withRunner(stub) { client in
            let body = Automation_Runner_V1_ClearRequest.with {
                $0.ref = "e1"
                $0.expected = String(repeating: "a", count: maxRequest)
            }
            do {
                _ = try await client.clear(body, metadata: headers())
                XCTFail("Oversized message accepted")
            } catch let error as RPCError {
                XCTAssertTrue(Array(error.metadata[stringValues: "x-runner-code"]).isEmpty)
            }
        }
        XCTAssertTrue(stub.actions.isEmpty)
    }
}
