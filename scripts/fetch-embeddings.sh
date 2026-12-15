#!/bin/sh
# BAAI/bge-small-en-v1.5 (MIT), ONNX conversion by Xenova.
# The model is optional. The application itself never downloads a model.
set -eu
cd "$(dirname "$0")/.."
dest=apps/desktop/src-tauri/embeddings
mkdir -p "$dest"
base=https://huggingface.co/Xenova/bge-small-en-v1.5/resolve/ea104dacec62c0de699686887e3f920caeb4f3e3
tmp=$(mktemp "$dest/.fetch.XXXXXX")
trap 'rm -f "$tmp"' EXIT
fetch() {
    file="$dest/${1##*/}"
    if [ -f "$file" ] && printf '%s  %s\n' "$2" "$file" | shasum -a 256 -c - >/dev/null 2>&1; then return; fi
    curl --proto '=https' -fsSL --retry 3 "$base/$1" -o "$tmp"
    printf '%s  %s\n' "$2" "$tmp" | shasum -a 256 -c -
    chmod 644 "$tmp"
    mv "$tmp" "$file"
}
fetch tokenizer.json d241a60d5e8f04cc1b2b3e9ef7a4921b27bf526d9f6050ab90f9267a1f9e5c66
fetch onnx/model_quantized.onnx 6c9c6101a956d62dfb5e7190c538226c0c5bb9cb27b651234b6df063ee7dbfe4

cp scripts/embedding-licenses.txt "$dest/NOTICE.txt"
