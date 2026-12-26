#!/bin/sh
set -eu
cd "$(dirname "$0")"
swift build --force-resolved-versions --product protoc-gen-swift
swift build --force-resolved-versions --product protoc-gen-grpc-swift-2
export PATH="$(swift build --force-resolved-versions --show-bin-path):$PATH"
mkdir -p Sources/RunnerCore/Generated
"${PROTOC:-protoc}" -I ../../protocol/proto \
    --swift_out=Visibility=Public:Sources/RunnerCore/Generated \
    --grpc-swift-2_out=Sources/RunnerCore/Generated \
    ../../protocol/proto/runner.proto
