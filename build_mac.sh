#!/bin/bash
set -e

# Prioritize rustup's cargo over homebrew's cargo for cross-compilation targets
#export PATH="$HOME/.cargo/bin:$PATH"

BUILD_MODE=""
TARGET_DIR="debug"

BUILD_UNIVERSAL=false

for arg in "$@"; do
    if [ "$arg" == "--release" ]; then
        BUILD_MODE="--release"
        TARGET_DIR="release"
    elif [ "$arg" == "--universal" ]; then
        BUILD_UNIVERSAL=true
    fi
done

echo "📦 Bundling SysMonitor..."
cargo bundle $BUILD_MODE

if [ "$BUILD_UNIVERSAL" = true ]; then
    echo "🏗️ Building for x86_64 and aarch64..."
    cargo build $BUILD_MODE --target x86_64-apple-darwin
    cargo build $BUILD_MODE --target aarch64-apple-darwin
    
    echo "🔗 Creating Universal Binary with lipo..."
    lipo -create -output target/$TARGET_DIR/bundle/osx/SysMonitor.app/Contents/MacOS/monitor \
        target/x86_64-apple-darwin/$TARGET_DIR/monitor \
        target/aarch64-apple-darwin/$TARGET_DIR/monitor
fi

echo "🔐 Signing SysMonitor with entitlements..."
codesign --force --options runtime --entitlements assets/Entitlements.plist --sign "-" target/$TARGET_DIR/bundle/osx/SysMonitor.app

codesign --display --entitlements - target/$TARGET_DIR/bundle/osx/SysMonitor.app

echo "ℹ️  Universal Binary Info:"
lipo -info target/$TARGET_DIR/bundle/osx/SysMonitor.app/Contents/MacOS/monitor

echo "✅ Done! You can run the app with:"
echo "open target/$TARGET_DIR/bundle/osx/SysMonitor.app"
echo "or ./target/$TARGET_DIR/bundle/osx/SysMonitor.app/Contents/MacOS/monitor"
echo "Logging with: log stream --predicate 'subsystem == \"eu.aweirich.sysmonitor\"' --level debug | grep \":monitor\""
