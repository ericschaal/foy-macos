# This workspace and all its native dependencies are self-contained.
export MACOSX_DEPLOYMENT_TARGET ?= 11.0
export SDKROOT ?= $(shell xcrun --sdk macosx --show-sdk-path)
export CARGO_TARGET_DIR := $(CURDIR)/target
JOBS ?= 4
FXC_SURVEY ?= $(CURDIR)/.build/shader-library/fxc
ifneq ($(wildcard .build/vkd3d-1.19/vkd3d-compiler),)
export VKD3D_COMPILER ?= $(CURDIR)/.build/vkd3d-1.19/vkd3d-compiler
endif

.PHONY: all configure tools cli shaders test test-shaders test-bytecode test-proton test-texture-atomics test-fxc bench-fxc bench-fxc-controls bench-shaders test-native test-gpu test-runtime test-source source
all: tools cli

configure:
	cmake -S . -B target/native -DCMAKE_BUILD_TYPE=Release \
		-DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET="$(MACOSX_DEPLOYMENT_TARGET)" \
		-DCMAKE_OSX_SYSROOT="$(SDKROOT)" -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$(CURDIR)/target/release"

tools: configure
	cmake --build target/native --parallel $(JOBS) --target unity-hlslcc check check-links $(TEST_PROBES)

cli:
	cargo build --release --locked --jobs $(JOBS) -p unity-mac

shaders:
	cargo build --release --locked --jobs $(JOBS) -p shader-library -p hlslcc
	target/release/shader-library

.PHONY: replay-tools test-replay
replay-tools: configure
	cmake --build target/native --parallel $(JOBS) --target unity-hlslcc shader_readback
	cargo build --release --locked --jobs $(JOBS) -p shader-library

test-replay: replay-tools
	cargo test --locked --release -p shader-library --test replay -- --ignored --nocapture

test-shaders: configure
	cmake --build target/native --target shader_readback
	SHADER_READBACK="$(CURDIR)/target/release/shader_readback" \
		cargo test --locked --release -p shader-library gpu::corpus_readback -- --ignored --nocapture

.PHONY: test-player test-pack bench-islands
test-player: PLAYER_TEST = windows_player
test-pack: PLAYER_TEST = packed_player
bench-islands: PLAYER_TEST = islands::timing
bench-islands: tools
test-player test-pack bench-islands: configure
	cmake --build target/native --target shader_readback
	SHADER_READBACK="$(CURDIR)/target/release/shader_readback" \
		cargo test --locked --release -p shader-library gpu::player::$(PLAYER_TEST) -- --ignored --nocapture

test-bytecode: BYTECODE_TEST = conformance
test-proton: BYTECODE_TEST = proton
test-texture-atomics: BYTECODE_TEST = texture_atomics
test-bytecode test-proton test-texture-atomics: configure
	cmake --build target/native --target check shader_readback $(if $(filter test-proton,$@),check-links proton_readback)
	SHADER_READBACK="$(CURDIR)/target/release/shader_readback" \
		cargo test --locked --release -p shader-library gpu::bytecode::$(BYTECODE_TEST) -- --ignored --nocapture

bench-shaders: tools
	cmake --build target/native --target shader_readback
	SHADER_READBACK="$(CURDIR)/target/release/shader_readback" \
		cargo test --locked --release -p shader-library gpu::foveation_timing -- --ignored --nocapture

test-fxc: FXC_TEST = readback
bench-fxc: FXC_TEST = timing
bench-fxc-controls: FXC_TEST = controls
test-fxc bench-fxc bench-fxc-controls: tools
	cmake --build target/native --target shader_readback
	SHADER_READBACK="$(CURDIR)/target/release/shader_readback" FXC_SURVEY="$(abspath $(FXC_SURVEY))" \
		cargo test --locked --release -p shader-library gpu::fxc::$(FXC_TEST) -- --ignored --nocapture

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
	$(MAKE) -C "$$work" test-native; \
	$(MAKE) -C "$$work" replay-tools

source:
	sh export.sh unity-mac .gitignore Cargo.toml Cargo.lock CMakeLists.txt Makefile export.sh \
		crates/core/src/lib.rs crates/cli/src/main.rs crates/unity/src/lib.rs \
		crates/hlslcc/src/lib.rs shaders/src/main.rs shaders/sources.json \
		shaders/PROFILING.md shaders/tests/replay.rs \
		graphics/tests/shader_readback.m graphics/tests/proton_readback.m \
		shaders/fixtures/structured.hlsl shaders/fixtures/flow.hlsl shaders/fixtures/indexed.hlsl \
		shaders/fixtures/shadow.hlsl shaders/fixtures/ratio.hlsl \
		crates/packager/src/lib.rs runtime/2022.3.7f1.json runtime/2022.3.7f1-mono.json \
		graphics/translate.cpp graphics/check.m graphics/links.m graphics/metal_entry.h graphics/metal_source.h \
		graphics/tests/sampler_readback.m graphics/tests/storage_readback.mm \
		vendor/hlslcc/license.txt notices/MetalPort-MIT.txt notices/MetalPort-upstream.md \
		notices/shaderconv-LICENSE.txt
