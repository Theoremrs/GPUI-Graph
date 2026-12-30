#!/usr/bin/env bash
set -euo pipefail

feature_tree="$(cargo tree -p gpui-graph-bench -e normal,build,dev,features)"
if grep -F 'feature "test-support"' <<<"${feature_tree}"; then
  echo 'ERROR: gpui-graph-bench feature graph contains test-support' >&2
  exit 1
fi

echo 'OK: gpui-graph-bench feature graph has zero test-support occurrences'
