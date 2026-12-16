# This workspace and all its native dependencies are self-contained.
export MACOSX_DEPLOYMENT_TARGET ?= 11.0
export SDKROOT ?= $(shell xcrun --sdk macosx --show-sdk-path)
export CARGO_TARGET_DIR := $(CURDIR)/target
JOBS ?= 4

.PHONY: all tools cli test test-native test-gpu test-runtime test-source source
all: tools cli

tools:
	cmake -S . -B target/native -DCMAKE_BUILD_TYPE=Release \
		-DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET="$(MACOSX_DEPLOYMENT_TARGET)" \
		-DCMAKE_OSX_SYSROOT="$(SDKROOT)" -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$(CURDIR)/target/release"
	cmake --build target/native --parallel $(JOBS) --target unity-hlslcc check check-links $(TEST_PROBES)

cli:
	cargo build --release --locked --jobs $(JOBS) -p unity-mac

test:
	cargo fmt --all --check
	cargo test --workspace --locked --release --all-features
	cargo clippy --workspace --locked --release --all-targets --all-features -- -D warnings

test-gpu: export UNITY_MAC_TEST_GPU = 1
test-gpu: TEST_PROBES = sampler_readback storage_readback
test-gpu: test-native

test-native: all
	UNITY_MAC_TEST_CLI="$(CURDIR)/target/release/unity-mac" \
		cargo test -p unity-serialized --locked --release --lib tests::native:: -- --ignored

test-runtime:
	cargo test -p unity-packager --locked --release --lib runtime::tests::offline_player -- --ignored

# Use the committed archive in a clean path outside the development tree.
test-source: source
	@set -eu; \
	kit="$$(git rev-parse --show-toplevel)/dist/unity-mac-$$(git rev-parse --short HEAD).tar.gz"; \
	work=$$(mktemp -d "$${TMPDIR:-/tmp}/unity-mac.XXXXXXXX"); \
	trap 'rm -rf -- "$$work"' EXIT; \
	tar -xzf "$$kit" -C "$$work"; \
	$(MAKE) -C "$$work" test; \
	$(MAKE) -C "$$work" test-native

source:
	sh export.sh unity-mac .gitignore Cargo.toml Cargo.lock CMakeLists.txt Makefile export.sh \
		crates/core/src/lib.rs crates/cli/src/main.rs crates/unity/src/lib.rs \
		crates/packager/src/lib.rs runtime/2022.3.7f1.json runtime/2022.3.7f1-mono.json \
		graphics/translate.cpp graphics/check.m graphics/links.m graphics/metal_entry.h graphics/metal_source.h \
		graphics/tests/sampler_readback.m graphics/tests/storage_readback.mm \
		vendor/hlslcc/license.txt notices/MetalPort-MIT.txt notices/MetalPort-upstream.md \
		notices/shaderconv-LICENSE.txt
