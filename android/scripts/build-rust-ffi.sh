set -eu

HOST_ONLY="${TYPICA_FFI_HOST_ONLY:-0}"
for arg in "$@"; do
  case "$arg" in
    --host-only)
      HOST_ONLY="1"
      ;;
    *)
      echo "usage: $0 [--host-only]" >&2
      exit 2
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ANDROID_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$ANDROID_DIR/.." && pwd)"
CORE_DIR="$REPO_ROOT/core"
KOTLIN_OUT_DIR="$ANDROID_DIR/core-ffi/src/main/kotlin"
HOST_NATIVE_DIR="$ANDROID_DIR/core-ffi/build/host-native"
JNI_LIBS_DIR="$ANDROID_DIR/core-ffi/src/main/jniLibs"
BINDGEN_MANIFEST="$ANDROID_DIR/tools/typica-kotlin-bindgen/Cargo.toml"
BINDGEN_CONFIG="$ANDROID_DIR/tools/typica-kotlin-bindgen/uniffi.toml"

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
  "$BINDGEN_BIN" "$HOST_LIB" "$KOTLIN_OUT_DIR" "$BINDGEN_CONFIG"
)

cp "$HOST_LIB" "$HOST_NATIVE_DIR/$HOST_DYLIB"

if [ "$HOST_ONLY" = "1" ] || [ "$HOST_ONLY" = "true" ]; then
  exit 0
fi

if ! command -v cargo-ndk >/dev/null 2>&1; then
  echo "error: cargo-ndk is required to build Android jniLibs (pass --host-only or set TYPICA_FFI_HOST_ONLY=1 for host-only JVM tests)" >&2
  exit 1
fi

NDK_DIR="${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}"
if [ -z "$NDK_DIR" ] || [ ! -d "$NDK_DIR" ]; then
  echo "error: ANDROID_NDK_HOME or ANDROID_NDK_ROOT must point to an installed Android NDK (pass --host-only or set TYPICA_FFI_HOST_ONLY=1 for host-only JVM tests)" >&2
  exit 1
fi

rm -rf "$JNI_LIBS_DIR"
mkdir -p "$JNI_LIBS_DIR"
cargo ndk \
  -t arm64-v8a \
  -t armeabi-v7a \
  -t x86_64 \
  -o "$JNI_LIBS_DIR" \
  build --manifest-path "$CORE_DIR/Cargo.toml" -p typica-ffi $CARGO_PROFILE_FLAG

for abi in arm64-v8a armeabi-v7a x86_64; do
  if [ ! -s "$JNI_LIBS_DIR/$abi/libtypica_ffi.so" ]; then
    echo "error: missing Android native library $JNI_LIBS_DIR/$abi/libtypica_ffi.so" >&2
    exit 1
  fi
done
