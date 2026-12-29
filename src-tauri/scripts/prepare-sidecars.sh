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

if [[ "${PROFILE}" == "release" ]]; then
  PROFILE_FLAG=(--release)
else
  PROFILE_FLAG=()
fi

mkdir -p "${BIN_DIR}"

cargo build --locked "${PROFILE_FLAG[@]}" \
  --manifest-path "${REPO_ROOT}/Cargo.toml" \
  --target "${TARGET_TRIPLE}" \
  -p corantod --bin corantod \
  -p coranto-mcp --bin coranto-mcp-stdio

cp "${REPO_ROOT}/target/${TARGET_TRIPLE}/${PROFILE}/corantod${EXT}" \
   "${BIN_DIR}/corantod-${TARGET_TRIPLE}${EXT}"
cp "${REPO_ROOT}/target/${TARGET_TRIPLE}/${PROFILE}/coranto-mcp-stdio${EXT}" \
   "${BIN_DIR}/coranto-mcp-stdio-${TARGET_TRIPLE}${EXT}"

if [[ "${TARGET_TRIPLE}" == *"linux"* ]]; then
  cargo build --locked "${PROFILE_FLAG[@]}" \
    --manifest-path "${REPO_ROOT}/Cargo.toml" \
    --target "${TARGET_TRIPLE}" \
    -p coranto-sandbox --bin coranto-landlock-exec
  cp "${REPO_ROOT}/target/${TARGET_TRIPLE}/${PROFILE}/coranto-landlock-exec" \
     "${BIN_DIR}/coranto-landlock-exec-${TARGET_TRIPLE}"
fi

echo "Prepared sidecars for ${TARGET_TRIPLE} (${PROFILE}) in ${BIN_DIR}"
