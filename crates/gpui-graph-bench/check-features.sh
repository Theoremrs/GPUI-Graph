#!/usr/bin/env bash
# Fails when `test-support` is part of what the benchmarks measure.
set -euo pipefail
cd "$(dirname "$0")"

features="$(cargo tree --locked -e normal,build,dev,features)"
if grep -F 'feature "test-support"' <<<"$features"; then
  echo 'test-support is part of the benchmark build' >&2
  exit 1
fi
echo 'The benchmark build has no test-support'
