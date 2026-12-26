#!/bin/sh
set -eu
cd "$(dirname "$0")"
plutil -lint AutomationRunner.xcodeproj/project.pbxproj
xmllint --noout AutomationRunner.xcodeproj/xcshareddata/xcschemes/AutomationRunner.xcscheme
xcodebuild -quiet -project AutomationRunner.xcodeproj -scheme AutomationRunner \
    -destination 'generic/platform=iOS' -derivedDataPath "$PWD/.build/ios" \
    -onlyUsePackageVersionsFromResolvedFile \
    CODE_SIGNING_ALLOWED=NO build-for-testing
