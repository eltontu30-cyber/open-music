#!/usr/bin/env bash
set -euo pipefail

# Build Open Music's Rust core (`ffi-bridge`) as iOS static libraries and copy
# them where `app/ios/Flutter/OpenMusicRust.xcconfig` expects them.
#
# Usage:
#   bash scripts/build_ios_rust.sh [--device-only | --sim-only] [--youtube] [--debug]

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_BASE="${ROOT_DIR}/app/ios/Frameworks"

BUILD_DEVICE=1
BUILD_SIM=1
PROFILE="release"
CARGO_PROFILE_FLAG="--release"
FEATURE_FLAGS=()

for arg in "$@"; do
  case "$arg" in
    --device-only)
      BUILD_DEVICE=1
      BUILD_SIM=0
      ;;
    --sim-only)
      BUILD_DEVICE=0
      BUILD_SIM=1
      ;;
    --youtube)
      FEATURE_FLAGS+=(--features youtube-source)
      ;;
    --debug)
      PROFILE="debug"
      CARGO_PROFILE_FLAG=""
      ;;
    *)
      echo "Unknown option: $arg" >&2
      echo "Usage: $0 [--device-only | --sim-only] [--youtube] [--debug]" >&2
      exit 2
      ;;
  esac
done

export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"

cd "${ROOT_DIR}"

if [[ "${BUILD_DEVICE}" -eq 1 ]]; then
  echo "==> Installing Rust target aarch64-apple-ios"
  rustup target add aarch64-apple-ios

  echo "==> Building ffi-bridge for iOS device (aarch64-apple-ios, ${PROFILE})"
  # shellcheck disable=SC2086
  cargo build -p ffi-bridge --target aarch64-apple-ios ${CARGO_PROFILE_FLAG} "${FEATURE_FLAGS[@]}"

  mkdir -p "${OUT_BASE}/iphoneos"
  cp "${ROOT_DIR}/target/aarch64-apple-ios/${PROFILE}/libffi_bridge.a" \
     "${OUT_BASE}/iphoneos/libffi_bridge.a"
  echo "    Wrote ${OUT_BASE}/iphoneos/libffi_bridge.a"
fi

if [[ "${BUILD_SIM}" -eq 1 ]]; then
  echo "==> Installing Rust simulator targets (aarch64-apple-ios-sim, x86_64-apple-ios)"
  rustup target add aarch64-apple-ios-sim x86_64-apple-ios

  echo "==> Building ffi-bridge for Apple Silicon iOS Simulator (${PROFILE})"
  # shellcheck disable=SC2086
  cargo build -p ffi-bridge --target aarch64-apple-ios-sim ${CARGO_PROFILE_FLAG} "${FEATURE_FLAGS[@]}"

  echo "==> Building ffi-bridge for Intel iOS Simulator (${PROFILE})"
  # shellcheck disable=SC2086
  cargo build -p ffi-bridge --target x86_64-apple-ios ${CARGO_PROFILE_FLAG} "${FEATURE_FLAGS[@]}"

  mkdir -p "${OUT_BASE}/iphonesimulator"
  lipo -create \
    "${ROOT_DIR}/target/aarch64-apple-ios-sim/${PROFILE}/libffi_bridge.a" \
    "${ROOT_DIR}/target/x86_64-apple-ios/${PROFILE}/libffi_bridge.a" \
    -output "${OUT_BASE}/iphonesimulator/libffi_bridge.a"
  echo "    Wrote universal simulator ${OUT_BASE}/iphonesimulator/libffi_bridge.a"
fi

echo "==> iOS Rust static libraries ready."
