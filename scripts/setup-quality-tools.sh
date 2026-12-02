#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Build exact reviewed tools in a new task-owned directory, never a host GOBIN.
set -euo pipefail
if [[ $# != 1 || -z $1 || -e $1 || -L $1 ]]; then
  echo 'Usage: scripts/setup-quality-tools.sh /absolute/new/owned/directory' >&2; exit 2
fi
case "$1" in /*) ;; *) echo 'An absolute directory is required' >&2; exit 2;; esac
export GOWORK=off
required_go=$(<"$(dirname "${BASH_SOURCE[0]}")/validation-go-version")
if [[ $(go env GOVERSION) != "go$required_go" ]]; then
  echo "Go $required_go is required for quality tools" >&2; exit 1
fi
if [[ $(go env GOSUMDB) == off ]]; then
  echo 'Checksum verification must remain enabled' >&2; exit 1
fi
export PATH="$(go env GOROOT)/bin:$PATH"
mkdir "$1"
destination=$(cd "$1" && pwd)
export GOBIN="$destination/bin"
mkdir "$GOBIN"
cd "$destination"

verify_module() {
  local module=$1 version=$2 sum=$3 manifest_sum=$4
  go mod download -json "$module@$version" > module.json
  python3 - "$module" "$version" "$sum" "$manifest_sum" <<'PY'
import json, sys
with open("module.json") as source:
    module = json.load(source)
expected = dict(zip(("Path", "Version", "Sum", "GoModSum"), sys.argv[1:]))
if module.get("Error") or any(module.get(k) != v for k, v in expected.items()):
    sys.exit("Quality tool module identity/checksum mismatch")
print("Verified quality tool source:", module["Path"], module["Version"], module["Sum"])
PY
}

# Staticcheck verified source identity; official tag commit:
# https://github.com/dominikh/go-tools/commit/54455593555daf6bfcf3c480faaada7de3145357
staticcheck_version=v0.8.2
verify_module honnef.co/go/tools "$staticcheck_version" \
  'h1:+jPbCzuYxYrcoOvCecYUFDj+XJQRmzIhJmlbpps21Zk=' \
  'h1:xG1Q4n+mg3bKZrO6RWFA9jFlkqplflmDRHGeuexiLDs='
go install "honnef.co/go/tools/cmd/staticcheck@$staticcheck_version"

# govulncheck verified source identity; official tag commit:
# https://go.googlesource.com/vuln/+/709015412431dd2b5b28a53c06c70bc02d49074c
govulncheck_version=v1.8.0
verify_module golang.org/x/vuln "$govulncheck_version" \
  'h1:clG4qBU6zH5VKjti8n5j8BBuYzoSha392xXMkXS351U=' \
  'h1:Fzm4XK3Hbl1ZvZ7JpNTEWb7CJWOZ7m2LX0GLu4Fsrwo='
go install "golang.org/x/vuln/cmd/govulncheck@$govulncheck_version"
# Emit compiled identity without consulting the network vulnerability database.
go version -m "$GOBIN/staticcheck" "$GOBIN/govulncheck"
