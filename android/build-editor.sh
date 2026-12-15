#!/bin/sh
set -eu
cd "$(dirname "$0")/editor"
out="$1/editor"
if [ ! -x node_modules/.bin/esbuild ] || [ ! -e node_modules/.sage-lock ] || ! cmp -s package-lock.json node_modules/.sage-lock; then
    npm ci --ignore-scripts --no-audit --no-fund
    cp package-lock.json node_modules/.sage-lock
fi
mkdir -p "$out"
cp src/index.html ../../rust/resources/editor/*.otf "$out/"
./node_modules/.bin/esbuild src/codemirror.js --bundle --format=iife --minify --outfile="$out/editor.js"
