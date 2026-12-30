#!/usr/bin/env bash
# usage: VERSION=<version> CARGO_REGISTRY_TOKEN=<token> publish-crates.sh
set -euo pipefail

: "${VERSION:?}"
ROUNDS=6
PAUSE_SECONDS=60
# crates.io trusted publishing: a token is valid for 30 minutes.
TOKEN_SECONDS=1800
started="$(date +%s)"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

index_path() {
  case "${#1}" in
    1) echo "1/$1" ;;
    2) echo "2/$1" ;;
    3) echo "3/${1:0:1}/$1" ;;
    *) echo "${1:0:2}/${1:2:2}/$1" ;;
  esac
}

find_published() {
  published=()
  local name status
  for name in $crates; do
    status="$(curl -sS -o "$work/index" -w '%{http_code}' "https://index.crates.io/$(index_path "$name")")"
    case "$status" in
      200)
        if jq -n -e --arg want "$VERSION" 'any(inputs; .vers == $want)' "$work/index" > /dev/null; then
          published+=(--exclude "$name")
          echo "$name $VERSION is on crates.io; skipped"
        fi
        ;;
      404) ;;
      *)
        echo "::error::the crates.io index answered $status for $name"
        exit 1
        ;;
    esac
  done
  published_count=$((${#published[@]} / 2))
}

crates="$(cargo metadata --locked --no-deps --format-version 1 | jq -r '.packages[] | select(.publish == null) | .name')"
crate_count="$(wc -w <<< "$crates")"
find_published
verify=()
for ((round = 1; ; round++)); do
  if ((published_count == crate_count)); then
    echo "every crate is on crates.io at $VERSION"
    exit 0
  fi
  status=0
  cargo publish --locked --workspace ${verify[@]+"${verify[@]}"} ${published[@]+"${published[@]}"} || status=$?
  if ((status == 0)); then
    exit 0
  fi
  if ((round == ROUNDS)); then
    echo "::error::cargo publish failed in round $round of $ROUNDS"
    exit "$status"
  fi
  if (($(date +%s) - started + PAUSE_SECONDS >= TOKEN_SECONDS)); then
    echo "::error::cargo publish failed in round $round, and the registry token expires before the next one"
    exit "$status"
  fi
  echo "::warning::cargo publish failed in round $round of $ROUNDS; next round in $PAUSE_SECONDS s"
  sleep "$PAUSE_SECONDS"
  count_before=$published_count
  find_published
  if ((published_count > count_before)); then
    # Cargo verifies every selected crate before it uploads the first one.
    verify=(--no-verify)
  fi
done
