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
legacy="$HF_QA_ROOT/Downloads/facebook--opt-125m-27dcfa74-11111111"
mkdir -p "$HF_QA_ROOT/Jobs" "$legacy/weights"
cp -c target/opt-125m/pytorch_model.bin "$legacy/weights/"
id=11111111111111111111111111111111
cat > "$HF_QA_ROOT/Jobs/$id.json" <<JSON
{"id":"$id","snapshot":{"repo":"facebook/opt-125m","commit":"27dcfa74d334bc871f3234de431e71c6eeba5dd6","files":[{"path":"pytorch_model.bin","size":250540281,"sha256":"2d74da6615135c58cf3cf9ad4cb11e7c613ff9e55fe658a47ab83b6c8d1174a9"}]},"dir":"$legacy","mode":"http","public":false,"seed":true,"paused":false,"peer":null}
JSON
binary="target/HF Torrent QA.app/Contents/MacOS/HF Torrent"
"$binary" -ApplePersistenceIgnoreState YES
HF_QA_RESTORE=yes "$binary" -ApplePersistenceIgnoreState YES
if [[ "${1:-}" == "--interop" ]]; then
    "${PYTHON:-python3}" tests/interop.py
fi
# Preserve screenshots and small metadata, not duplicate copies of the weights.
find "$HF_QA_ROOT" -type f \( -name pytorch_model.bin -o -path "*/blobs/*" \) -delete
