# All targets run through the utility runner.  It shows a status line with a
# spinner per task and only prints the output of tasks that fail.
#
# What can run in parallel:
#
# * Tasks in different cargo workspaces (the main one, `benchmark` and the
#   ones in `compile-times`) have their own target directories and run fully
#   in parallel.
# * Tasks in the same workspace share the target directory.  Cargo only
#   locks it while building, so their builds are serialized but running tests
#   (for instance unit tests next to doctests, or the miri tests) overlaps.
# * Benchmarks never run in parallel with anything as that would skew the
#   numbers.
RUN := ./scripts/utility-runner

# Builds use Forge when it is on PATH (the buildlib forge tool installs it),
# and plain cargo otherwise.
CARGO ?= $(if $(shell command -v forge 2>/dev/null),forge,cargo)
comma := ,
empty :=
space := $(empty) $(empty)

# In CI the runner streams the output where cargo's progress bar is noise.
ifeq ($(CI),true)
export CARGO_TERM_PROGRESS_WHEN := never
endif

# Crates tested with miri (with stacked borrows), ordered by how long they
# take, the slowest start first.  CI splits them across jobs.  The parsers
# of deser-json, deser-jsonc, deser-json5 and deser-hj are tested by
# deser-template-json.
MIRI_CRATES ?= deser deser-template-json deser-msgpack deser-cbor deser-core deser-xml deser-json deser-csv deser-transcode deser-debug deser-path deser-location
# Crates also tested with tree borrows (which is twice as slow as stacked
# borrows), a crate can be limited to the tests matching a filter
# (`crate:filter`).  Almost all unsafe code is in the core crate, tested by
# its own tests and the soundness tests of deser, the formats only have
# simple byte copies.
MIRI_TREE_BORROWS_CRATES ?= deser-core deser:test_soundness
# every miri run is single threaded, they all run at once where there are
# enough cores (a run is as slow as the slowest crate)
MIRI_JOBS ?= $(shell getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)
# A run has to stay below three minutes, or it's not run (`make
# miri-slowest` finds the tests to blame).  Tests that are slow in miri and
# do not test unsafe code opt out with
# `#[cfg_attr(miri, ignore = "slow, no unsafe code under test")]`.  Tests
# with unsafe code under test should rather do less work in miri (see the
# uses of `cfg!(miri)`).  `make miri-test-full` also runs the ignored tests.
MIRI_TEST_ARGS ?=

# keep in sync with `rust-version` in Cargo.toml
MSRV := 1.88

# the targets the crates that support `no_std` are built for (targets
# without the standard library).  The 32 bit target checks the sizes of
# the types, the 64 bit one the SIMD code of the speedups.
NO_STD_TARGET := thumbv7em-none-eabihf
NO_STD_TARGET_64 := aarch64-unknown-none
# crates that support `no_std` (their `std` feature is off), the no-std
# example uses the derive
NO_STD_CRATES := laputa-deser laputa-deser-core laputa-deser-cbor laputa-deser-csv laputa-deser-json deser-jsonc deser-json5 deser-hj deser-msgpack deser-php deser-pickle deser-plist laputa-deser-path deser-debug deser-transcode no-std
# the features of deser-core that work without `std`
NO_STD_FEATURES := derive,open-enums,arrayvec,bigdecimal,bstr,bytes,chrono,hashbrown,indexmap,jiff,num-bigint,rust_decimal,smallvec,time,uuid
# the crates with speedups that work without `std`
NO_STD_SPEEDUPS := laputa-deser-cbor laputa-deser-json deser-jsonc deser-json5 deser-hj deser-msgpack
NO_STD_SPEEDUPS_FEATURES := $(subst $(space),$(comma),$(foreach crate,$(NO_STD_SPEEDUPS),$(crate)/speedups))

# standalone workspaces that are not part of the main workspace
EXTRA_WORKSPACES := compile-times/deser-version compile-times/serde-version compile-times/miniserde-version fuzz

# the fuzz targets `make fuzz` runs (all by default) and for how many
# seconds each (see fuzz/README.md).  They run in parallel.
FUZZ_TARGETS ?= cbor csv env hj ini json json5 jsonc msgpack php pickle plist toml urlencoded xml yaml extensions serialize transcode
FUZZ_TIME ?= 60
FUZZ_JOBS ?= $(shell getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)

all: test

test:
	@rustup show active-toolchain >/dev/null 2>&1 || true
	@$(RUN) -j 2 \
		"test" "$(CARGO) test --workspace --all-features --tests" \
		"doctest" "$(CARGO) test --workspace --all-features --doc"

miri-test:
	@$(RUN) "miri:setup" "cargo +nightly miri setup"
	@$(RUN) -j $(MIRI_JOBS) \
		$(foreach entry,$(MIRI_TREE_BORROWS_CRATES), \
			"miri:$(entry):tree-borrows" "cd $(firstword $(subst :, ,$(entry))) && MIRIFLAGS='-Zmiri-strict-provenance -Zmiri-tree-borrows' cargo +nightly miri test --all-features -- $(word 2,$(subst :, ,$(entry))) $(MIRI_TEST_ARGS)") \
		$(foreach crate,$(MIRI_CRATES), \
			"miri:$(crate)" "cd $(crate) && MIRIFLAGS='-Zmiri-strict-provenance' cargo +nightly miri test --all-features -- $(MIRI_TEST_ARGS)")

# lists the tests that take the most time in miri (see the script)
miri-slowest:
	@python3 scripts/miri-slowest $(MIRI_CRATES)

miri-test-full:
	@$(MAKE) --no-print-directory miri-test MIRI_TEST_ARGS=--include-ignored

check:
	@$(RUN) "check" "$(CARGO) check --workspace --all-targets --all-features"
	@$(RUN) "check:no-default-features" "$(CARGO) check -p laputa-deser -p laputa-deser-core -p laputa-deser-json -p deser-jsonc -p deser-json5 -p deser-hj -p laputa-deser-cbor -p deser-msgpack -p laputa-deser-yaml -p laputa-deser-toml -p laputa-deser-ini -p deser-urlencoded -p laputa-deser-csv -p deser-php -p deser-pickle -p deser-plist -p deser-xml --all-targets --no-default-features"

# builds without the standard library for a target that does not have one
check-no-std:
	@$(RUN) "check-no-std:setup" "rustup target add $(NO_STD_TARGET) $(NO_STD_TARGET_64)"
	@$(RUN) \
		"check-no-std" "$(CARGO) build --target $(NO_STD_TARGET) --no-default-features --lib $(foreach crate,$(NO_STD_CRATES),-p $(crate))" \
		"check-no-std:features" "$(CARGO) build --target $(NO_STD_TARGET) --no-default-features --lib -p laputa-deser-core $(foreach crate,$(NO_STD_SPEEDUPS),-p $(crate)) --features laputa-deser-core/$(subst $(comma),$(comma)laputa-deser-core/,$(NO_STD_FEATURES)),$(NO_STD_SPEEDUPS_FEATURES)" \
		"check-no-std:64" "$(CARGO) build --target $(NO_STD_TARGET_64) --no-default-features --lib -p laputa-deser-core $(foreach crate,$(NO_STD_SPEEDUPS),-p $(crate)) --features laputa-deser-core/derive,$(NO_STD_SPEEDUPS_FEATURES)"

# uses its own target directory so it does not invalidate the regular builds
msrv:
	@$(RUN) "msrv" "rustup toolchain install $(MSRV) --profile minimal && CARGO_TARGET_DIR=target/msrv cargo +$(MSRV) test --workspace --all-features"

doc:
	@$(RUN) "doc" "cargo doc --all-features"

# Python helpers linted by ruff (no config file: latest ruff defaults).
RUFF_FILES := deser-template-json/generate.py fuzz/seed-corpus.py scripts/miri-slowest scripts/utility-runner scripts/pickle/generate.py scripts/pickle/cases.py scripts/pickle/check-serializer.py scripts/ini/capture-configparser.py scripts/ini/references/write.py scripts/ini/references/run-configparser.py scripts/ini/references/inputs.py examples/pickle/python/exchange.py examples/pickle/python/todo.py

lint:
	@rustup toolchain install > /dev/null 2>&1
	@$(RUN) -j 5 \
		"ruff" "if command -v uv >/dev/null 2>&1; then uv run --with ruff ruff check $(RUFF_FILES); else ruff check $(RUFF_FILES); fi" \
		"check" "CARGO_BUILD_WARNINGS=deny $(CARGO) check --workspace --all-targets --all-features" \
		"check:benchmark" "cd benchmark && RUSTC_BOOTSTRAP=1 CARGO_BUILD_WARNINGS=deny $(CARGO) check --all-targets --all-features" \
		$(foreach ws,$(EXTRA_WORKSPACES),"check:$(notdir $(ws))" "cd $(ws) && CARGO_BUILD_WARNINGS=deny $(CARGO) check --all-targets")

# regenerates the parsers of deser-json, deser-jsonc, deser-json5 and
# deser-hj from
# deser-template-json
codegen:
	@$(RUN) "codegen" --show-on-output "python3 deser-template-json/generate.py"

# needs cargo-fuzz (`cargo install cargo-fuzz`) and a nightly compiler
fuzz:
	@$(RUN) "fuzz:seed" "python3 fuzz/seed-corpus.py"
	@$(RUN) "fuzz:build" "cd fuzz && cargo +nightly fuzz build"
	@$(RUN) -j $(FUZZ_JOBS) \
		$(foreach target,$(FUZZ_TARGETS), \
			"fuzz:$(target)" "cd fuzz && cargo +nightly fuzz run $(target) -- -max_total_time=$(FUZZ_TIME) -max_len=4096")

bench:
	@$(RUN) "bench" --show-on-output "cd benchmark && RUSTC_BOOTSTRAP=1 cargo bench"

bench-versus:
	@$(RUN) "bench-versus" --show-on-output "cd benchmark && cargo run --release -- versus"

bench-compile-times:
	@$(RUN) "bench-compile-times" --show-on-output "cd compile-times && ./bench.sh"

bench-binary-sizes:
	@$(RUN) "bench-binary-sizes" --show-on-output "cd compile-times && ./bench.sh sizes"

.PHONY: all test miri-test miri-slowest miri-test-full check check-no-std msrv doc lint codegen fuzz bench bench-versus bench-compile-times bench-binary-sizes

LAPUTA_CRATES := -p laputa-deser-derive -p laputa-deser-core -p laputa-deser -p laputa-deser-encoding -p laputa-deser-location -p laputa-deser-path -p laputa-deser-json -p laputa-deser-yaml -p laputa-deser-toml -p laputa-deser-cbor -p laputa-deser-value -p laputa-deser-ini -p laputa-deser-csv

publish: ## Publish the laputa-deser packages XSH uses to the stuff crates registry
	stuff publish cargo $(LAPUTA_CRATES)

publish-dry-run: ## Check the laputa-deser publish without uploading or promoting
	stuff publish cargo $(LAPUTA_CRATES) --dry-run

.PHONY: clean
clean:
	@if test -L ./target || { test -e ./target && ! test -d ./target; }; then \
	  printf '%s\n' 'make clean: ./target must be a local build directory' >&2; exit 1; \
	fi
	rm -rf -- ./target
