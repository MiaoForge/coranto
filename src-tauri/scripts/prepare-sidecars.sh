#!/usr/bin/env bash
set -euo pipefail

# Prepares target-triple-suffixed Tauri sidecar binaries under src-tauri/binaries/.
# Usage: src-tauri/scripts/prepare-sidecars.sh [target-triple] [profile]
#   target-triple: defaults to the host triple from `rustc -vV`
#   profile:       `release` (default) or `debug`

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TAURI_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
REPO_ROOT="$(cd "${TAURI_DIR}/.." && pwd)"
BIN_DIR="${TAURI_DIR}/binaries"

TARGET_TRIPLE="${1:-$(rustc -vV | sed -n 's/^host: //p')}"
PROFILE="${2:-release}"
EXT=""
if [[ "${TARGET_TRIPLE}" == *"windows"* ]]; then
  EXT=".exe"
fi

# Bash 3.2 on macOS treats empty arrays as unset under nounset.
case "${PROFILE}" in
  release) CARGO_PROFILE=release ;;
  debug) CARGO_PROFILE=dev ;;
  *) echo "Expected profile release or debug" >&2; exit 2 ;;
esac

mkdir -p "${BIN_DIR}"

# Reuse the native workspace build on macOS. Explicit targets still use
# Cargo's per-triple output directory for cross-compilation.
OUTPUT_DIR="${REPO_ROOT}/target/${TARGET_TRIPLE}/${PROFILE}"
if [[ -z "${1:-}" && "${TARGET_TRIPLE}" == *-apple-darwin ]]; then
  export CARGO_PROFILE_RELEASE_STRIP="${CARGO_PROFILE_RELEASE_STRIP:-none}"
  cargo build --locked --profile "${CARGO_PROFILE}" --workspace \
    --manifest-path "${REPO_ROOT}/Cargo.toml"
  OUTPUT_DIR="${REPO_ROOT}/target/${PROFILE}"
else
  cargo build --locked --profile "${CARGO_PROFILE}" \
    --manifest-path "${REPO_ROOT}/Cargo.toml" \
    --target "${TARGET_TRIPLE}" \
    -p corantod --bin corantod \
    -p coranto-mcp --bin coranto-mcp-stdio
fi

cp "${OUTPUT_DIR}/corantod${EXT}" \
   "${BIN_DIR}/corantod-${TARGET_TRIPLE}${EXT}"
cp "${OUTPUT_DIR}/coranto-mcp-stdio${EXT}" \
   "${BIN_DIR}/coranto-mcp-stdio-${TARGET_TRIPLE}${EXT}"

if [[ "${TARGET_TRIPLE}" == *"linux"* ]]; then
  cargo build --locked --profile "${CARGO_PROFILE}" \
    --manifest-path "${REPO_ROOT}/Cargo.toml" \
    --target "${TARGET_TRIPLE}" \
    -p coranto-sandbox --bin coranto-landlock-exec
  cp "${OUTPUT_DIR}/coranto-landlock-exec" \
     "${BIN_DIR}/coranto-landlock-exec-${TARGET_TRIPLE}"
fi

echo "Prepared sidecars for ${TARGET_TRIPLE} (${PROFILE}) in ${BIN_DIR}"
