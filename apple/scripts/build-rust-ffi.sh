set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
APPLE_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$APPLE_DIR/.." && pwd)"
CORE_DIR="$REPO_ROOT/core"
GENERATED_DIR="$APPLE_DIR/Generated"
SWIFT_OUT_DIR="$GENERATED_DIR/TypicaFFI"
HEADERS_OUT_DIR="$GENERATED_DIR/Headers"
XCFRAMEWORK_OUT="$GENERATED_DIR/TypicaFFI.xcframework"
BINDGEN_MANIFEST="$APPLE_DIR/tools/typica-bindgen/Cargo.toml"

PROFILE="${TYPICA_FFI_PROFILE:-release}"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-17.0}"
CARGO_PROFILE_FLAG="--release"
TARGET_SUBDIR="release"
if [ "$PROFILE" = "debug" ]; then
  CARGO_PROFILE_FLAG=""
  TARGET_SUBDIR="debug"
fi

cargo build --manifest-path "$CORE_DIR/Cargo.toml" -p typica-ffi $CARGO_PROFILE_FLAG
cargo build --manifest-path "$BINDGEN_MANIFEST" --target-dir "$CORE_DIR/target" --release --locked

HOST_LIB="$CORE_DIR/target/$TARGET_SUBDIR/libtypica_ffi.a"
BINDGEN_BIN="$CORE_DIR/target/release/typica-bindgen"

rm -rf "$SWIFT_OUT_DIR" "$HEADERS_OUT_DIR" "$XCFRAMEWORK_OUT"
mkdir -p "$SWIFT_OUT_DIR" "$HEADERS_OUT_DIR"

(
  cd "$CORE_DIR"
  "$BINDGEN_BIN" "$HOST_LIB" "$SWIFT_OUT_DIR" "$HEADERS_OUT_DIR"
)

INCLUDE_IOS="${TYPICA_FFI_INCLUDE_IOS:-0}"
INCLUDE_IOS_DEVICE="${TYPICA_FFI_INCLUDE_IOS_DEVICE:-$INCLUDE_IOS}"
INCLUDE_IOS_SIM="${TYPICA_FFI_INCLUDE_IOS_SIM:-$INCLUDE_IOS}"

set -- -library "$HOST_LIB" -headers "$HEADERS_OUT_DIR"

if [ "$INCLUDE_IOS_DEVICE" = "1" ]; then
  cargo build --manifest-path "$CORE_DIR/Cargo.toml" -p typica-ffi --target aarch64-apple-ios $CARGO_PROFILE_FLAG
  IOS_DEVICE_LIB="$CORE_DIR/target/aarch64-apple-ios/$TARGET_SUBDIR/libtypica_ffi.a"
  set -- "$@" -library "$IOS_DEVICE_LIB" -headers "$HEADERS_OUT_DIR"
fi

if [ "$INCLUDE_IOS_SIM" = "1" ]; then
  cargo build --manifest-path "$CORE_DIR/Cargo.toml" -p typica-ffi --target aarch64-apple-ios-sim $CARGO_PROFILE_FLAG
  IOS_SIM_LIB="$CORE_DIR/target/aarch64-apple-ios-sim/$TARGET_SUBDIR/libtypica_ffi.a"
  set -- "$@" -library "$IOS_SIM_LIB" -headers "$HEADERS_OUT_DIR"
fi

xcodebuild -create-xcframework "$@" -output "$XCFRAMEWORK_OUT" >/dev/null
