#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
PYTHON="${PYTHON:-$(command -v python3 || true)}"
source scripts/env.sh
test -f target/opt-125m/pytorch_model.bin || cargo test --locked --release opt_http -- --ignored
scripts/build.sh --qa
HF_QA_ROOT="$(mktemp -d "$PWD/target/smoke-XXXXXXXX")"
export HF_QA_ROOT
echo "QA results: $HF_QA_ROOT"
mkdir -p "$HF_QA_ROOT"/{Jobs,source/weights}
cp -c target/opt-125m/pytorch_model.bin "$HF_QA_ROOT/source/weights/"
id=11111111111111111111111111111111
cat > "$HF_QA_ROOT/Jobs/$id.json" <<JSON
{"id":"$id","snapshot":{"repo":"facebook/opt-125m","commit":"27dcfa74d334bc871f3234de431e71c6eeba5dd6","files":[{"path":"pytorch_model.bin","size":250540281,"sha256":"2d74da6615135c58cf3cf9ad4cb11e7c613ff9e55fe658a47ab83b6c8d1174a9"}]},"dir":"$HF_QA_ROOT/source","mode":"http","public":false,"seed":true,"paused":false,"peer":null}
JSON
binary="target/HF Torrent QA.app/Contents/MacOS/HF Torrent"
"$binary"
HF_QA_RESTORE=yes "$binary"
if [[ "${1:-}" == "--interop" ]]; then
    "${PYTHON:-python3}" tests/interop.py
fi
# Preserve screenshots and small metadata, not duplicate copies of the weights.
find "$HF_QA_ROOT" -type f -name pytorch_model.bin -delete
