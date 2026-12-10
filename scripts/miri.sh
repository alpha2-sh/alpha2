#!/usr/bin/env bash
#   scripts/miri.sh [FILTER...]
set -euo pipefail
cd "$(dirname "$0")/.."

# Skipped: libm's sqrt uses x86 inline assembly Miri cannot run, and the EQ sweep takes 25+ min.
cargo +nightly miri test -p alpha2-audio-worklet --lib -- "$@" \
  --skip tests::a_reset_starts_the_conversion_again \
  --skip tests::a_source_at_the_instance_rate_or_one_it_cannot_convert_takes_no_conversion \
  --skip tests::audio_at_another_rate_is_converted_as_the_engine_converts_it_whole \
  --skip tests::a_low_eq_band_filters_alike_at_every_context_rate \
  --skip tests::each_node_kind_builds_its_processor \
  --skip tests::the_worklet_master_is_the_engine_master

cargo +nightly miri test -p alpha2-plugin-abi -- "$@"
(cd plugins && cargo +nightly miri test -p alpha2-plugin-sdk --features testing -- "$@")
(cd plugins && cargo +nightly miri test -p alpha2-plugin-fixture-digest -p alpha2-plugin-fixture-scripted -- "$@")
