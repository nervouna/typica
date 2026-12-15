set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ANDROID_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$ANDROID_DIR/.." && pwd)"
CORE_DIR="$REPO_ROOT/core"
KOTLIN_OUT_DIR="$ANDROID_DIR/core-ffi/src/main/kotlin"
HOST_NATIVE_DIR="$ANDROID_DIR/core-ffi/build/host-native"
JNI_LIBS_DIR="$ANDROID_DIR/core-ffi/src/main/jniLibs"
BINDGEN_MANIFEST="$ANDROID_DIR/tools/typica-kotlin-bindgen/Cargo.toml"

PROFILE="${TYPICA_FFI_PROFILE:-release}"
CARGO_PROFILE_FLAG="--release"
TARGET_SUBDIR="release"
if [ "$PROFILE" = "debug" ]; then
  CARGO_PROFILE_FLAG=""
  TARGET_SUBDIR="debug"
fi

case "$(uname -s)" in
  Darwin) HOST_DYLIB="libtypica_ffi.dylib" ;;
  MINGW*|MSYS*|CYGWIN*) HOST_DYLIB="typica_ffi.dll" ;;
  *) HOST_DYLIB="libtypica_ffi.so" ;;
esac

cargo build --manifest-path "$CORE_DIR/Cargo.toml" -p typica-ffi $CARGO_PROFILE_FLAG
cargo build --manifest-path "$BINDGEN_MANIFEST" --target-dir "$CORE_DIR/target" --release --locked

HOST_LIB="$CORE_DIR/target/$TARGET_SUBDIR/$HOST_DYLIB"
BINDGEN_BIN="$CORE_DIR/target/release/typica-kotlin-bindgen"

rm -rf "$KOTLIN_OUT_DIR/uniffi" "$HOST_NATIVE_DIR"
mkdir -p "$KOTLIN_OUT_DIR" "$HOST_NATIVE_DIR"

(
  cd "$CORE_DIR"
  "$BINDGEN_BIN" "$HOST_LIB" "$KOTLIN_OUT_DIR"
)

cp "$HOST_LIB" "$HOST_NATIVE_DIR/$HOST_DYLIB"

if command -v cargo-ndk >/dev/null 2>&1 && [ -n "${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}" ]; then
  rm -rf "$JNI_LIBS_DIR"
  mkdir -p "$JNI_LIBS_DIR"
  cargo ndk \
    -t arm64-v8a \
    -t armeabi-v7a \
    -t x86_64 \
    -o "$JNI_LIBS_DIR" \
    build --manifest-path "$CORE_DIR/Cargo.toml" -p typica-ffi $CARGO_PROFILE_FLAG
fi
