import GRPCCore
import GRPCNIOTransportHTTP2

let maxRequest = 64 * 1024
let maxResponse = 32 * 1024 * 1024

@MainActor
func makeServer(_ session: Session, port: UInt16) -> GRPCServer<HTTP2ServerTransport.Posix> {
    var config = HTTP2ServerTransport.Posix.Config.defaults
    config.rpc.maxRequestPayloadSize = maxRequest
    let server = GRPCServer(
        transport: .http2NIOPosix(
            address: .ipv4(host: "127.0.0.1", port: Int(port)),
            transportSecurity: .plaintext,
            config: config
        ),
        services: [session]
    )
    session.shutdown = { [weak server] in server?.beginGracefulShutdown() }
    return server
}

@MainActor
public func serve(_ target: Target, settings: Settings) async throws {
    try await makeServer(Session(target, settings: settings), port: settings.port).serve()
}
